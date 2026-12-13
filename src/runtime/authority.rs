use super::away::AwayOutcome;
use super::level::{CallFacts, ControlLevel, LevelVerdict};
use super::level_shadow::{judge, record_shadow, MAX_ENFORCED_LEVEL};
use super::TurnContext;
use crate::capability::lease::{is_human_grant_subject, LeaseStore};
use crate::capability::{manifest, ApprovalRequirement};
use crate::model::tool::ToolCall;

/// `command.execute`'s only argument today (`{"command": "..."}`) — the one
/// capability whose invocation a lease can currently be scoped by content,
/// not just by capability name. Returns `None` for every other capability,
/// which makes a lease for them subject/capability/scope-only (no command
/// text to match against).
pub(super) fn command_text_for_lease(call: &ToolCall) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Args {
        command: Option<String>,
    }
    serde_json::from_str::<Args>(&call.arguments_json)
        .ok()
        .and_then(|args| args.command)
}

/// Authority Hardening item #7 (Intent Contract foundation, `ADR-015`).
///
/// A model's (or a dispatched subagent's) own declared intent for a
/// bounded task. **Untrusted by construction**: [`narrow_by_intent`] is
/// the only place this type is consulted, and it can only ever shrink an
/// `Allow` the other four real checks (HALT, registry availability,
/// lease/human-approval, policy) already produced into a
/// `HumanApprovalRequired` — it can never widen a `Deny` or an already-
/// required approval into an `Allow`, and it never grants anything by
/// itself. This mirrors `capability::lease`'s own
/// `try_consume_matching` AND-composition exactly: safety by
/// intersection with what was already permitted, never by trusting a
/// self-reported list on its own.
///
/// `EffectiveExecutionEnvelope = ModelRequested ∩ HumanGranted ∩
/// DelegatedAuthority ∩ PolicyAllowed ∩ RuntimeCapabilityAvailability` —
/// this struct *is* `ModelRequested`, the one term of that formula with
/// no existing primitive before this. The other four are already real,
/// enforced checks earlier in `capability_decision` (lease/human-approval,
/// the delegation chain a lease's ancestors walk, `ApprovalRequirement`,
/// and `descriptor.availability`) — narrowing by intent runs *after* all
/// four already agreed to `Allow`, exactly matching the formula's
/// intersection order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct IntentDeclaration {
    /// Canonical capability names this task declares it will use.
    /// Anything else defaults out-of-envelope — an empty list means "no
    /// capability at all was declared," not "everything is allowed."
    pub declared_capabilities: Vec<String>,
    /// Command-scope entries (same token-prefix matching as a lease's own
    /// `allow` list — reuses `capability::lease`'s exact matcher, not a
    /// second parser). Empty means "not scope-restricted, only
    /// capability-restricted": a declared capability with no scope
    /// entries is in-envelope for any command under that capability.
    pub declared_scope: Vec<String>,
    /// Free text, logged for audit, never itself a justification for
    /// widening anything.
    pub declared_reason: String,
}

/// Applies `context`'s declared intent (if any) to an `Allow` the other
/// checks already produced. A capability not in `declared_capabilities`,
/// or a command not matching any `declared_scope` entry (when the
/// declaration has scope entries for that capability), downgrades the
/// decision to `HumanApprovalRequired` — a pause/renegotiate signal, per
/// `ADR-015`'s own design ("If the model needs something it forgot to
/// declare mid-task, that's a pause/renegotiate, not a silent
/// escalation"), never a silent `Deny` dead-end and never left as
/// `Allow`. Passes every other `AuthorityDecision` variant through
/// unchanged — `Deny`/`HumanApprovalRequired` are already at least as
/// restrictive as anything this function could produce.
fn narrow_by_intent(
    context: &TurnContext,
    capability: &str,
    command_text: Option<&str>,
    decision: AuthorityDecision,
) -> AuthorityDecision {
    let AuthorityDecision::Allow { .. } = &decision else {
        return decision;
    };
    let Some(intent) = &context.intent else {
        return decision;
    };
    if !intent
        .declared_capabilities
        .iter()
        .any(|declared| declared == capability)
    {
        return AuthorityDecision::HumanApprovalRequired {
            authority: AuthorityLayer::YanaControlPlane,
            reason: format!(
                "capability '{capability}' was not declared in this task's intent ({}); requires a new human decision",
                intent.declared_reason
            ),
        };
    }
    if !intent.declared_scope.is_empty() {
        let in_scope = match command_text {
            Some(text) => intent
                .declared_scope
                .iter()
                .any(|entry| crate::capability::lease::command_matches(entry, text)),
            None => false,
        };
        if !in_scope {
            return AuthorityDecision::HumanApprovalRequired {
                authority: AuthorityLayer::YanaControlPlane,
                reason: format!(
                    "command is outside this task's declared intent scope ({}); requires a new human decision",
                    intent.declared_reason
                ),
            };
        }
    }
    decision
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthorityLayer {
    GiamThi,
    YanaControlPlane,
}

impl AuthorityLayer {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::GiamThi => "giam_thi",
            Self::YanaControlPlane => "yana_control_plane",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AuthorityDecision {
    /// `decision_id` correlates this Allow to the `AuthorityDecisionReceipt`
    /// recorded for it (item #3) and, in turn, to the `ExecutionReceipt`
    /// (item #4) an actual capability invocation emits — the
    /// `AuthorityDecision → Invocation → ExecutionReceipt` link in the
    /// causal chain `Turn → Proposal → AuthorityDecision → Invocation →
    /// ExecutionReceipt → Result`. `None` only for `preflight_turn`'s own
    /// turn-level HALT-gate Allow (not a per-capability decision, so
    /// nothing is recorded for it — see that function).
    Allow { decision_id: Option<String> },
    HumanApprovalRequired {
        authority: AuthorityLayer,
        reason: String,
    },
    Deny {
        authority: AuthorityLayer,
        reason: String,
    },
}

/// Records `decision` and returns it. If the receipt cannot be signed and
/// written, an `Allow` becomes a `Deny`: no power is granted without a signed
/// record of it. A `Deny` or approval request grants nothing, so for those a
/// failed write is only warned about.
fn recorded(
    decision_id: &str,
    context: &TurnContext,
    capability: &str,
    decision: AuthorityDecision,
    lease_id: Option<String>,
) -> AuthorityDecision {
    let Err(error) = super::receipt::record(decision_id, context, capability, &decision, lease_id)
    else {
        return decision;
    };
    if !matches!(decision, AuthorityDecision::Allow { .. }) {
        eprintln!("[yana-rt] warning: could not record authority decision receipt: {error:#}");
        return decision;
    }
    // The cause (paths, key state) goes to stderr, not to the model.
    eprintln!("[yana-rt] authority decision receipt could not be recorded: {error:#}");
    AuthorityDecision::Deny {
        authority: AuthorityLayer::YanaControlPlane,
        reason: "denied because the authority decision receipt could not be recorded".to_string(),
    }
}

/// An `Allow` that rests on a lease: narrowed by a declared intent, and
/// recorded with the lease as its evidence only if it is still an `Allow`
/// afterwards.
fn allow_through_lease(
    context: &TurnContext,
    capability: &str,
    command_text: Option<&str>,
    lease_id: String,
) -> AuthorityDecision {
    let decision_id = uuid::Uuid::new_v4().to_string();
    let decision = narrow_by_intent(
        context,
        capability,
        command_text,
        AuthorityDecision::Allow { decision_id: Some(decision_id.clone()) },
    );
    let evidence = matches!(decision, AuthorityDecision::Allow { .. }).then_some(lease_id);
    recorded(&decision_id, context, capability, decision, evidence)
}

/// A call the away mode could not approve: neither run nor refused for good.
/// It is a denial the model can read, written so that it carries on with other
/// work, and the item waits in the queue for the person.
fn parked_decision(context: &TurnContext, capability: &str, reason: &str) -> AuthorityDecision {
    let decision_id = uuid::Uuid::new_v4().to_string();
    let decision = AuthorityDecision::Deny {
        authority: AuthorityLayer::YanaControlPlane,
        reason: format!(
            "parked for the person, who is away ({reason}). It waits in a queue they will see; do not try it again, and carry on with work that does not need it"
        ),
    };
    recorded(&decision_id, context, capability, decision, None)
}

/// The `path` argument of a file write or patch, the one other thing a level
/// needs to know about a call.
fn path_for_level(call: &ToolCall) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Args {
        path: Option<String>,
    }
    serde_json::from_str::<Args>(&call.arguments_json).ok().and_then(|args| args.path)
}

/// Applies the person's control level to a call that would otherwise ask.
/// Enforced only up to `MAX_ENFORCED_LEVEL`; above it the level just writes
/// down what it would have approved. A declared intent still narrows an
/// approval a level gives (the caller applies it afterwards).
fn apply_control_level(
    level: Option<ControlLevel>,
    facts: &CallFacts,
    decision_id: &str,
    decision: AuthorityDecision,
) -> AuthorityDecision {
    let (Some(level), AuthorityDecision::HumanApprovalRequired { .. }) = (level, &decision) else {
        return decision;
    };
    let judged = judge(level, MAX_ENFORCED_LEVEL, facts);
    if judged.enforced == LevelVerdict::Allow {
        return AuthorityDecision::Allow { decision_id: Some(decision_id.to_string()) };
    }
    if judged.shadow_only {
        record_shadow(facts.root, level, facts, decision_id);
    }
    decision
}

pub(crate) trait RuntimeAuthority: Send + Sync {
    fn preflight_turn(&self, context: &TurnContext) -> AuthorityDecision;
    fn authorize_tool(&self, context: &TurnContext, call: &ToolCall) -> AuthorityDecision;
    fn authorize_approved_tool(&self, context: &TurnContext, call: &ToolCall) -> AuthorityDecision;
}

#[derive(Debug, Default)]
pub(crate) struct YanaAuthorityChain;

impl RuntimeAuthority for YanaAuthorityChain {
    fn preflight_turn(&self, context: &TurnContext) -> AuthorityDecision {
        let root = &context.session.repo_root;
        if crate::os::halt_is_active(root) {
            AuthorityDecision::Deny {
                authority: AuthorityLayer::GiamThi,
                reason: format!(
                    "Giám Thị HALT is active or cannot be proven absent under {}",
                    root.display()
                ),
            }
        } else {
            // No decision_id: this is a turn-level gate check, not a
            // per-capability decision, so nothing is recorded for it — see
            // `AuthorityDecision::Allow`'s own doc comment.
            AuthorityDecision::Allow { decision_id: None }
        }
    }

    fn authorize_tool(&self, context: &TurnContext, call: &ToolCall) -> AuthorityDecision {
        self.capability_decision(context, call, false)
    }

    fn authorize_approved_tool(&self, context: &TurnContext, call: &ToolCall) -> AuthorityDecision {
        self.capability_decision(context, call, true)
    }
}

impl YanaAuthorityChain {
    fn capability_decision(
        &self,
        context: &TurnContext,
        call: &ToolCall,
        human_approved: bool,
    ) -> AuthorityDecision {
        if let decision @ AuthorityDecision::Deny { .. } = self.preflight_turn(context) {
            let decision_id = uuid::Uuid::new_v4().to_string();
            return recorded(&decision_id, context, &call.name, decision, None);
        }

        let registry = manifest();
        let Some(descriptor) = registry.get_by_tool_name(&call.name) else {
            let decision_id = uuid::Uuid::new_v4().to_string();
            let decision = AuthorityDecision::Deny {
                authority: AuthorityLayer::YanaControlPlane,
                reason: format!("tool '{}' has no canonical Yana capability", call.name),
            };
            return recorded(&decision_id, context, &call.name, decision, None);
        };
        if !(descriptor.availability)(&context.session) {
            let decision_id = uuid::Uuid::new_v4().to_string();
            let decision = AuthorityDecision::Deny {
                authority: AuthorityLayer::YanaControlPlane,
                reason: format!(
                    "capability '{}' is unavailable in this session",
                    descriptor.name
                ),
            };
            return recorded(&decision_id, context, descriptor.name, decision, None);
        }

        let command_text = command_text_for_lease(call);
        let path = path_for_level(call);
        let facts = CallFacts {
            capability: descriptor.name,
            command: command_text.as_deref(),
            path: path.as_deref(),
            root: &context.session.repo_root,
            sandboxed: crate::capability::COMMANDS_ARE_ISOLATED,
        };

        // Capability Lease (Milestone "Authority Depth", P0): a lease is
        // evidence supplied to authority, never a cached authority
        // decision — `try_consume_matching` re-checks subject, capability,
        // scope, expiry, revocation, and budget against what's on disk
        // right now, every single call. It runs after the HALT check above
        // (via `preflight_turn`, already evaluated at the top of this
        // function) and the availability check above it, so a lease can
        // never bypass either. A matching lease *does* satisfy the
        // human_initiated gate below — that's the actual point of a lease:
        // letting a delegated subagent run within a human-granted,
        // time-boxed, budget-boxed scope without a live human clicking
        // every call.
        if descriptor.approval == ApprovalRequirement::HumanApprovalPerCall {
            if let Some(subject) = context
                .agent_id
                .as_deref()
                .filter(|s| !s.is_empty() && !is_human_grant_subject(s))
            {
                // A person's own turn that names a subject is their app's Auto mode:
                // only a grant kept outside the folder counts, never while they are
                // away or asked to be asked every time. A delegated agent keeps
                // using the project's leases.
                let store = if context.human_initiated {
                    let applies = !human_approved
                        && super::level::app_grant_may_cover(&facts)
                        && super::level_store::read_level(&context.session.repo_root) >= ControlLevel::Remember
                        && !super::away::may_be_on(&context.session.repo_root);
                    applies.then(|| LeaseStore::for_app_grants(&context.session.repo_root).ok()).flatten()
                } else {
                    Some(LeaseStore::for_root(&context.session.repo_root))
                };
                let matched_lease_id = store.and_then(|store| {
                    store
                        .try_consume_matching(
                            subject,
                            descriptor.name,
                            &context.session.repo_root,
                            command_text.as_deref(),
                        )
                        .unwrap_or(None)
                });
                if let Some(lease_id) = matched_lease_id {
                    return allow_through_lease(context, descriptor.name, command_text.as_deref(), lease_id);
                }
            }
        }

        // A person's remembered answer ("for this session" / "always") is a
        // lease too, but one issued to the person's own turn, not to a
        // delegated agent. Same position as the lease check above: after
        // HALT and availability, before the approval gate, and still
        // narrowed by a declared intent. Skipped when `human_approved`: the
        // person has just answered this very call, so it is recorded as
        // their approval, not as the lease their answer created.
        let control_level = (descriptor.approval == ApprovalRequirement::HumanApprovalPerCall
            && context.human_initiated
            && !human_approved)
            .then(|| super::level_store::read_level(&context.session.repo_root));
        // The strictest level asks every time, so it does not honor a remembered answer either.
        // Nor does an unisolated command run on one while the person is away.
        let waits_for_the_person = descriptor.name == "command.execute"
            && !crate::capability::COMMANDS_ARE_ISOLATED
            && super::away::may_be_on(&context.session.repo_root);
        if !waits_for_the_person && control_level.is_some_and(|level| level >= ControlLevel::Remember) {
            if let Some(lease_id) = super::human_grant::matching_human_grant(
                &context.session.repo_root,
                &context.session.session_id,
                descriptor.name,
                command_text.as_deref(),
            ) {
                return allow_through_lease(context, descriptor.name, command_text.as_deref(), lease_id);
            }
        }

        // The away mode: the person left a box (time, a number of actions, a level)
        // for the work to continue in. Inside it the call runs and is recorded;
        // outside it the call is parked for the person, and the agent is told to
        // carry on elsewhere. Only the person's own turn is covered.
        if control_level.is_some() {
            match super::away::judge(&context.session.repo_root, &facts, &context.session.session_id) {
                AwayOutcome::NotAway => {}
                AwayOutcome::Approved { away_id } => {
                    return allow_through_lease(context, descriptor.name, command_text.as_deref(), format!("away:{away_id}"));
                }
                AwayOutcome::Parked { reason } => return parked_decision(context, descriptor.name, &reason),
            }
        }

        if descriptor.approval == ApprovalRequirement::HumanApprovalPerCall
            && !context.human_initiated
        {
            let decision_id = uuid::Uuid::new_v4().to_string();
            let mut reason = format!(
                "non-human-initiated {:?} turn cannot execute capability '{}'",
                context.origin, descriptor.name
            );
            // Say which lease rule refused the call (read-only; never changes the verdict).
            if let Some(subject) = context
                .agent_id
                .as_deref()
                .filter(|s| !s.is_empty() && !is_human_grant_subject(s))
            {
                if let Some(detail) = LeaseStore::for_root(&context.session.repo_root).explain_miss(
                    subject,
                    descriptor.name,
                    &context.session.repo_root,
                    command_text.as_deref(),
                ) {
                    reason.push_str(&format!("; {detail}"));
                }
            }
            let decision = AuthorityDecision::Deny {
                authority: AuthorityLayer::YanaControlPlane,
                reason,
            };
            return recorded(&decision_id, context, descriptor.name, decision, None);
        }

        let decision_id = uuid::Uuid::new_v4().to_string();
        let decision = match descriptor.approval {
            ApprovalRequirement::None => AuthorityDecision::Allow {
                decision_id: Some(decision_id.clone()),
            },
            ApprovalRequirement::HumanApprovalPerCall if human_approved => {
                AuthorityDecision::Allow {
                    decision_id: Some(decision_id.clone()),
                }
            }
            ApprovalRequirement::HumanApprovalPerCall => AuthorityDecision::HumanApprovalRequired {
                authority: AuthorityLayer::YanaControlPlane,
                reason: format!(
                    "capability '{}' requires explicit human approval",
                    descriptor.name
                ),
            },
        };
        let decision = narrow_by_intent(context, descriptor.name, command_text.as_deref(), decision);
        let decision = apply_control_level(control_level, &facts, &decision_id, decision);
        let decision = narrow_by_intent(context, descriptor.name, command_text.as_deref(), decision);
        recorded(&decision_id, context, descriptor.name, decision, None)
    }
}
