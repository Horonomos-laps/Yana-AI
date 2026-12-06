# 57-canary-deployment-law

**Status:** REVIEWED (rewritten 2026-12-06, see "What this rule used to say" below. Found in a review of rules untouched for 150+ days: the canary pipeline it describes was never built.)

## Rule

There is no canary rollout for skills, rules or gates. A new file in `core/skills/`, `core/rules/` or `core/gates/` is active for everyone as soon as it is on the branch that is used. What protects against a bad one is checking before it merges, not observing after.

## What actually exists

| Check | Where |
|---|---|
| Trigger tests for every skill | `core/tests/skills/test-skill-triggering.sh`; run it and read the count, do not rely on a number written here |
| Skills lock | `core/scripts/verify-skills-lock.sh` |
| Core lock for rules, gates, hooks, scripts | `core/scripts/verify-core-lock.sh`, `67-core-integrity-lock-law.md` |
| Two independent reviewers before a rule, hook or gate changes | `54-bft-consensus-law.md` |
| Rollback | `git revert`, gated by `git-push-enforcement.md` |

Do not confuse this with the name `YANA_CANARY` used in `core/hooks/canary-token-guard.sh`: that is a string meant for detecting prompt extraction (and that hook is inert, see `59-honeypot-trap-law.md`), not a rollout flag.

## What does not exist

- No `YANA_CANARY_RATE`, no routing of 1% of tasks through a new skill, no observation window, no error-rate or hallucination comparison, no automatic rollback and no promotion step.

## Prohibited

```
- Claiming a skill or rule was "canary tested"
- Merging a core change without the checks in the table above
```

## References

- `54-bft-consensus-law.md`, `67-core-integrity-lock-law.md`, `56-circuit-breaker-law.md`

## What this rule used to say

Before this rewrite: new skills ran for 1% of tasks for at least 15 minutes, with automatic rollback if the error rate rose by more than 2%, a hallucination score above 0.15 or a trust-score drop above 10, then promotion to full rollout. No code sets `YANA_CANARY_RATE`, measures a hallucination score or promotes or rolls back a skill.
