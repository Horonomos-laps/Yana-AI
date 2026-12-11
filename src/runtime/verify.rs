//! `yana-rt authority verify`: are the receipt logs signed, unbroken and consistent?
//!
//! Read-only. Per log it checks, for every line written since signing was added:
//! the Ed25519 signature, that `prev_hash` is the SHA-256 of the previous line as stored,
//! and that `seq` counts up from 0 with no gap. Deleting, reordering or inserting a line,
//! or editing any signed field, therefore shows up as a problem at that point. Then it
//! checks the two logs against each other: every execution must trace to an Allow
//! decision with the same turn, subject and workspace, made before it started.
//!
//! Legacy lines (written before signing; no `sig`) are counted and reported as NOT
//! verified. They may only form a prefix of a log. `--strict` turns any legacy line into
//! a problem.
//!
//! Honest limits:
//! - A valid signature proves the record was signed by the holder of that key and not
//!   changed since. It does not prove the decision was right, and anything that can read
//!   the secret key (same user account) can sign new records.
//! - Cutting off the END of a log leaves a valid, shorter chain. The report prints each
//!   log's head (`seq` and hash); pin it somewhere the writer cannot reach to catch that.
//! - Which key is trusted is the caller's decision: pass `--public-key` with a copy you
//!   obtained out of band. Without it, the local public key file is used, which an attacker
//!   who can rewrite the logs and the key directory could also replace.
//!
//! Exit codes of the CLI: 0 intact, 2 problems found, 1 error. Only 0 means intact.

use super::receipt::{
    execution_receipts_path, receipts_path, AuthorityDecisionReceipt, ChainedRecord, ExecutionReceipt, ReceiptDecision,
    GENESIS_PREV_HASH,
};
use crate::evidence::signing;
use anyhow::{bail, Context, Result};
use ed25519_dalek::VerifyingKey;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const EXIT_INTACT: i32 = 0;
pub(crate) const EXIT_PROBLEMS: i32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Problem {
    pub code: &'static str,
    pub detail: String,
}

/// Last signed record of a log. Pin this outside the writer's reach to detect truncation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Head {
    pub seq: u64,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct VerifyReport {
    pub decisions: usize,
    pub executions: usize,
    pub decisions_signed: usize,
    pub decisions_legacy: usize,
    pub executions_signed: usize,
    pub executions_legacy: usize,
    /// Key IDs the signatures were checked against.
    pub trusted_key_ids: Vec<String>,
    pub decisions_head: Option<Head>,
    pub executions_head: Option<Head>,
    pub problems: Vec<Problem>,
}

impl VerifyReport {
    pub(crate) fn exit_code(&self) -> i32 {
        if self.problems.is_empty() {
            EXIT_INTACT
        } else {
            EXIT_PROBLEMS
        }
    }
}

#[derive(Default)]
pub(crate) struct VerifyOptions {
    /// Trusted public keys. Empty means: use the local key file, if there is one.
    pub public_keys: Vec<VerifyingKey>,
    /// Treat legacy (unsigned) lines as problems.
    pub strict: bool,
}

struct Scan<T> {
    items: Vec<T>,
    signed: usize,
    legacy: usize,
    head: Option<Head>,
}

struct LogCodes {
    unreadable: &'static str,
    label: &'static str,
}

fn push(problems: &mut Vec<Problem>, code: &'static str, detail: String) {
    problems.push(Problem { code, detail });
}

/// Reads a JSONL log strictly and checks its chain: a missing file is empty, but a line that
/// does not parse is reported with its 1-based line number instead of being skipped.
fn scan_log<T: ChainedRecord>(
    path: &Path,
    codes: &LogCodes,
    keys: &HashMap<String, VerifyingKey>,
    problems: &mut Vec<Problem>,
) -> Result<Scan<T>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            bail!("receipt log must be a regular file: {}", path.display())
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Scan { items: Vec::new(), signed: 0, legacy: 0, head: None })
        }
        Err(error) => return Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    }
    let text = fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut scan = Scan { items: Vec::new(), signed: 0, legacy: 0, head: None };
    let mut expected_prev = GENESIS_PREV_HASH.to_string();
    let mut expected_seq: Option<u64> = Some(0);
    let mut seen_signed = false;
    let mut warned_no_key = false;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let line_no = index + 1;
        let line_hash = signing::sha256_hex(line.as_bytes());
        let item = match serde_json::from_str::<T>(line) {
            Ok(item) => item,
            Err(error) => {
                push(problems, codes.unreadable, format!("line {line_no} cannot be read: {error}"));
                // Keep following the chain through the unreadable line; its seq is unknown.
                expected_prev = line_hash;
                expected_seq = None;
                continue;
            }
        };
        let chain = item.chain();
        let Some(sig) = chain.sig else {
            if seen_signed {
                push(
                    problems,
                    "unsigned_after_signed",
                    format!("{} line {line_no} has no signature but follows signed records (inserted or stripped)", codes.label),
                );
            } else if chain.seq.is_some() || chain.prev_hash.is_some() || chain.key_id.is_some() {
                push(problems, "signature_missing", format!("{} line {line_no} has chain fields but no signature", codes.label));
            } else {
                scan.legacy += 1;
            }
            expected_prev = line_hash;
            scan.items.push(item);
            continue;
        };
        seen_signed = true;
        let (Some(seq), Some(prev_hash), Some(key_id)) = (chain.seq, chain.prev_hash, chain.key_id) else {
            push(problems, "signature_missing", format!("{} line {line_no} has a signature but incomplete chain fields", codes.label));
            expected_prev = line_hash;
            expected_seq = None;
            scan.items.push(item);
            continue;
        };
        match keys.get(key_id) {
            Some(public) => {
                if signing::verify_hex(public, &item.signing_bytes(), sig).is_err() {
                    push(
                        problems,
                        "bad_signature",
                        format!("{} line {line_no} (seq {seq}): signature does not match its content", codes.label),
                    );
                }
            }
            None if keys.is_empty() => {
                if !warned_no_key {
                    warned_no_key = true;
                    push(
                        problems,
                        "no_public_key",
                        format!("{} has signed records but no public key is available; pass --public-key <file>", codes.label),
                    );
                }
            }
            None => push(
                problems,
                "unknown_key",
                format!("{} line {line_no} (seq {seq}) was signed by key {key_id}, which is not among the trusted keys", codes.label),
            ),
        }
        let prev_ok = prev_hash == expected_prev;
        let seq_ok = expected_seq.is_none_or(|expected| expected == seq);
        if !prev_ok || !seq_ok {
            let wanted = expected_seq.map_or("unknown".to_string(), |n| n.to_string());
            push(
                problems,
                "chain_broken",
                format!(
                    "{} line {line_no}: seq {seq} (expected {wanted}){}; a record was deleted, reordered, inserted or edited before this point",
                    codes.label,
                    if prev_ok { "" } else { ", prev_hash does not match the previous line" },
                ),
            );
        }
        expected_prev = line_hash.clone();
        expected_seq = Some(seq + 1);
        scan.signed += 1;
        scan.head = Some(Head { seq, hash: line_hash });
        scan.items.push(item);
    }
    Ok(scan)
}

pub(crate) fn verify(root: &Path, options: &VerifyOptions) -> Result<VerifyReport> {
    let mut problems = Vec::new();
    let mut keys: HashMap<String, VerifyingKey> = HashMap::new();
    for key in &options.public_keys {
        keys.insert(signing::key_id(key), *key);
    }
    if keys.is_empty() {
        if let Ok(path) = signing::public_key_path() {
            if path.is_file() {
                let key = signing::read_public_key_file(&path)?;
                keys.insert(signing::key_id(&key), key);
            }
        }
    }
    let mut trusted_key_ids: Vec<String> = keys.keys().cloned().collect();
    trusted_key_ids.sort();

    let decision_scan: Scan<AuthorityDecisionReceipt> = scan_log(
        &receipts_path(root),
        &LogCodes { unreadable: "unreadable_decision_line", label: "decision log" },
        &keys,
        &mut problems,
    )?;
    let execution_scan: Scan<ExecutionReceipt> = scan_log(
        &execution_receipts_path(root),
        &LogCodes { unreadable: "unreadable_execution_line", label: "execution log" },
        &keys,
        &mut problems,
    )?;
    if options.strict {
        for (label, legacy) in [("decision log", decision_scan.legacy), ("execution log", execution_scan.legacy)] {
            if legacy > 0 {
                push(&mut problems, "legacy_unverified", format!("{label} has {legacy} unsigned legacy line(s) and --strict is set"));
            }
        }
    }
    let (decisions, executions) = (&decision_scan.items, &execution_scan.items);

    let mut by_id: HashMap<&str, &AuthorityDecisionReceipt> = HashMap::new();
    for decision in decisions {
        if by_id.insert(decision.decision_id.as_str(), decision).is_some() {
            push(&mut problems, "duplicate_decision_id", format!("decision id {} appears more than once", decision.decision_id));
        }
    }

    for execution in executions {
        let who = format!("execution {}", execution.invocation_id);
        let Some(decision_id) = execution.authority_decision_id.as_deref() else {
            push(&mut problems, "execution_without_decision_link", format!("{who} has no decision link"));
            continue;
        };
        let Some(decision) = by_id.get(decision_id) else {
            push(&mut problems, "execution_decision_missing", format!("{who} points to decision {decision_id}, which is not in the log"));
            continue;
        };
        if decision.decision != ReceiptDecision::Allow {
            push(
                &mut problems,
                "execution_not_allowed",
                format!("{who} ran under decision {decision_id}, which was {:?}, not Allow", decision.decision),
            );
        }
        if decision.turn_id != execution.turn_id || decision.subject != execution.subject || decision.workspace != execution.workspace {
            push(&mut problems, "execution_mismatch", format!("{who} does not match decision {decision_id} on turn, subject or workspace"));
        }
        if execution.started_at < decision.timestamp {
            push(&mut problems, "execution_before_decision", format!("{who} started before decision {decision_id} was made"));
        }
    }

    Ok(VerifyReport {
        decisions: decisions.len(),
        executions: executions.len(),
        decisions_signed: decision_scan.signed,
        decisions_legacy: decision_scan.legacy,
        executions_signed: execution_scan.signed,
        executions_legacy: execution_scan.legacy,
        trusted_key_ids,
        decisions_head: decision_scan.head,
        executions_head: execution_scan.head,
        problems,
    })
}

/// CLI entry. Returns the process exit code; `Err` is an I/O or usage failure.
pub fn cmd_authority_verify(json: bool, public_key_files: &[PathBuf], strict: bool) -> Result<i32> {
    let root = std::env::current_dir().context("cannot resolve project root")?;
    let mut public_keys = Vec::new();
    for path in public_key_files {
        public_keys.push(signing::read_public_key_file(path)?);
    }
    let report = verify(&root, &VerifyOptions { public_keys, strict })?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.problems.is_empty() {
        println!(
            "INTACT: {} decision receipts ({} signed, {} legacy), {} execution receipts ({} signed, {} legacy); every execution traces to an allowing decision.",
            report.decisions, report.decisions_signed, report.decisions_legacy, report.executions, report.executions_signed, report.executions_legacy
        );
        if report.trusted_key_ids.is_empty() {
            println!("  keys: none (no signed records to check)");
        } else {
            println!("  signatures checked against key id(s): {}", report.trusted_key_ids.join(", "));
        }
        let legacy = report.decisions_legacy + report.executions_legacy;
        if legacy > 0 {
            println!("  warning: {legacy} legacy line(s) have no signature and are NOT verified (use --strict to fail on them).");
        }
        for (name, head) in [("decision log", &report.decisions_head), ("execution log", &report.executions_head)] {
            if let Some(head) = head {
                println!("  head of {name}: seq {} hash {} (pin this to detect truncation)", head.seq, head.hash);
            }
        }
        println!("  note: signatures prove origin and integrity, not that a decision was correct; the tail of a log can be cut off undetected.");
    } else {
        println!("PROBLEMS: {} found ({} decisions, {} executions)", report.problems.len(), report.decisions, report.executions);
        for problem in &report.problems {
            println!("  [{}] {}", problem.code, problem.detail);
        }
    }
    Ok(report.exit_code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tool::ToolCall;
    use crate::runtime::receipt::{read_receipts, record_execution};
    use crate::runtime::{AuthorityDecision, RuntimeAuthority, TurnContext, TurnOrigin, YanaAuthorityChain};
    use crate::session_context::SessionContext;
    use chrono::{Duration, Utc};
    use crate::evidence::signing;

    fn context(root: &Path) -> TurnContext {
        let session = SessionContext::new("s", root.to_path_buf(), "p", "m", false);
        let mut context = TurnContext::new(session, TurnOrigin::Cursor, false);
        context.agent_id = Some("agent:cursor".into());
        context
    }

    fn check(root: &Path) -> VerifyReport {
        verify(root, &VerifyOptions::default()).unwrap()
    }

    fn call(tool: &str, command: &str) -> ToolCall {
        ToolCall { id: "c".into(), name: tool.into(), arguments_json: serde_json::json!({ "command": command }).to_string() }
    }

    /// Asks the real chain; returns the id of the decision receipt it recorded.
    fn decide(context: &TurnContext, tool: &str) -> (AuthorityDecision, String) {
        let decision = YanaAuthorityChain.authorize_tool(context, &call(tool, "npm test"));
        let id = read_receipts(&context.session.repo_root).last().unwrap().decision_id.clone();
        (decision, id)
    }

    fn execute(context: &TurnContext, decision_id: Option<String>) {
        let now = Utc::now();
        record_execution(context, decision_id, "read_file", "in", "out", false, now, now).unwrap();
    }

    #[test]
    fn a_project_with_no_receipts_is_intact() {
        let root = tempfile::tempdir().unwrap();
        let report = check(root.path());
        assert_eq!((report.decisions, report.executions), (0, 0));
        assert_eq!(report.exit_code(), EXIT_INTACT);
    }

    #[test]
    fn an_execution_under_an_allowing_decision_is_intact() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let (decision, id) = decide(&context, "read_file");
        assert!(matches!(decision, AuthorityDecision::Allow { .. }));
        execute(&context, Some(id));
        let report = check(root.path());
        assert_eq!((report.decisions, report.executions), (1, 1));
        assert!(report.problems.is_empty(), "{:?}", report.problems);
    }

    #[test]
    fn an_execution_under_a_denied_decision_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let (decision, id) = decide(&context, "run_command");
        assert!(matches!(decision, AuthorityDecision::Deny { .. }));
        execute(&context, Some(id));
        let report = check(root.path());
        assert_eq!(report.exit_code(), EXIT_PROBLEMS);
        assert_eq!(report.problems[0].code, "execution_not_allowed");
    }

    #[test]
    fn an_execution_pointing_at_an_unknown_decision_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        execute(&context(root.path()), Some("no-such-decision".into()));
        let report = check(root.path());
        assert_eq!(report.problems[0].code, "execution_decision_missing");
    }

    #[test]
    fn an_execution_with_no_decision_link_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        execute(&context(root.path()), None);
        let report = check(root.path());
        assert_eq!(report.problems[0].code, "execution_without_decision_link");
    }

    #[test]
    fn deleting_the_decision_line_after_the_fact_is_caught() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let (_, id) = decide(&context, "read_file");
        execute(&context, Some(id));
        fs::write(receipts_path(root.path()), "").unwrap();
        let report = check(root.path());
        assert_eq!(report.exit_code(), EXIT_PROBLEMS);
        assert_eq!(report.problems[0].code, "execution_decision_missing");
    }

    #[test]
    fn a_line_that_cannot_be_read_is_reported_with_its_number() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        decide(&context, "read_file");
        let path = receipts_path(root.path());
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{ this is not json\n");
        fs::write(&path, text).unwrap();
        let report = check(root.path());
        let problem = &report.problems[0];
        assert_eq!(problem.code, "unreadable_decision_line");
        assert!(problem.detail.contains("line 2"), "{}", problem.detail);
        assert_eq!(read_receipts(root.path()).len(), 1, "the lenient reader hides the bad line; verify must not");
    }

    #[test]
    fn a_duplicated_decision_id_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        decide(&context(root.path()), "read_file");
        let path = receipts_path(root.path());
        let line = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{line}{line}")).unwrap();
        let report = check(root.path());
        assert!(report.problems.iter().any(|p| p.code == "duplicate_decision_id"));
        assert!(report.problems.iter().any(|p| p.code == "chain_broken"), "a copied line also breaks the chain");
    }

    #[test]
    fn an_execution_by_a_different_subject_than_the_decision_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        let mut context = context(root.path());
        let (_, id) = decide(&context, "read_file");
        context.agent_id = Some("agent:someone-else".into());
        execute(&context, Some(id));
        let report = check(root.path());
        assert!(report.problems.iter().any(|p| p.code == "execution_mismatch"));
    }

    #[test]
    fn an_execution_that_started_before_its_decision_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let (_, id) = decide(&context, "read_file");
        let early = Utc::now() - Duration::minutes(5);
        record_execution(&context, Some(id), "read_file", "in", "out", false, early, early).unwrap();
        let report = check(root.path());
        assert!(report.problems.iter().any(|p| p.code == "execution_before_decision"));
    }

    #[test]
    fn a_consistent_edit_of_both_logs_is_now_detected() {
        // Turn a Deny into an Allow in the decision log while leaving everything else
        // consistent. Before signing this passed; now the signature no longer matches.
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let (_, id) = decide(&context, "run_command");
        execute(&context, Some(id));
        let path = receipts_path(root.path());
        let edited = fs::read_to_string(&path).unwrap().replace("\"Deny\"", "\"Allow\"");
        fs::write(&path, edited).unwrap();
        let report = check(root.path());
        assert!(report.problems.iter().any(|p| p.code == "bad_signature"), "{:?}", report.problems);
        assert_eq!(report.exit_code(), EXIT_PROBLEMS);
    }

    // ── signing and chain ────────────────────────────────────────────────

    fn decide_n(context: &TurnContext, n: usize) {
        for _ in 0..n {
            decide(context, "read_file");
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path).unwrap().lines().map(String::from).collect()
    }

    fn write_lines(path: &Path, lines: &[String]) {
        fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
    }

    fn codes(report: &VerifyReport) -> Vec<&'static str> {
        report.problems.iter().map(|p| p.code).collect()
    }

    #[test]
    fn signed_records_round_trip_with_a_consecutive_chain() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        decide_n(&context, 3);
        execute(&context, Some(read_receipts(root.path())[0].decision_id.clone()));
        let report = check(root.path());
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!((report.decisions_signed, report.decisions_legacy), (3, 0));
        assert_eq!((report.executions_signed, report.executions_legacy), (1, 0));
        assert_eq!(report.decisions_head.as_ref().unwrap().seq, 2);
        let all = read_receipts(root.path());
        assert_eq!(all[0].seq, Some(0));
        assert_eq!(all[0].prev_hash.as_deref(), Some(GENESIS_PREV_HASH));
        assert_eq!(all[1].seq, Some(1));
        assert_eq!(all[1].prev_hash.as_deref(), Some(signing::sha256_hex(lines(&receipts_path(root.path()))[0].as_bytes()).as_str()));
    }

    #[test]
    fn editing_any_signed_field_is_detected() {
        for (needle, replacement) in [("agent:cursor", "agent:someone"), ("\"capability\":\"", "\"capability\":\"x"), ("allowed", "allowed!")] {
            let root = tempfile::tempdir().unwrap();
            decide(&context(root.path()), "read_file");
            let path = receipts_path(root.path());
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(needle), "fixture does not contain {needle}");
            fs::write(&path, text.replacen(needle, replacement, 1)).unwrap();
            let report = check(root.path());
            assert!(codes(&report).contains(&"bad_signature"), "{needle}: {:?}", report.problems);
        }
    }

    #[test]
    fn a_different_trusted_key_rejects_every_record() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 2);
        let other = ed25519_dalek::SigningKey::from_bytes(&[42u8; 32]).verifying_key();
        let report = verify(root.path(), &VerifyOptions { public_keys: vec![other], strict: false }).unwrap();
        assert_eq!(codes(&report).iter().filter(|c| **c == "unknown_key").count(), 2, "{:?}", report.problems);
        assert_eq!(report.exit_code(), EXIT_PROBLEMS);
    }

    #[test]
    fn the_right_key_given_explicitly_passes() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 2);
        let key = signing::read_public_key_file(&signing::public_key_path().unwrap()).unwrap();
        let report = verify(root.path(), &VerifyOptions { public_keys: vec![key], strict: false }).unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.trusted_key_ids, vec![signing::key_id(&key)]);
    }

    #[test]
    fn deleting_a_middle_record_is_detected() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 4);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        all.remove(1);
        write_lines(&path, &all);
        let report = check(root.path());
        assert_eq!(codes(&report), vec!["chain_broken"], "{:?}", report.problems);
        assert!(report.problems[0].detail.contains("line 2"), "{}", report.problems[0].detail);
    }

    #[test]
    fn deleting_the_first_record_is_detected() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 3);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        all.remove(0);
        write_lines(&path, &all);
        assert!(codes(&check(root.path())).contains(&"chain_broken"));
    }

    #[test]
    fn reordering_records_is_detected() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 4);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        all.swap(1, 2);
        write_lines(&path, &all);
        let report = check(root.path());
        assert!(codes(&report).contains(&"chain_broken"), "{:?}", report.problems);
    }

    #[test]
    fn inserting_a_validly_signed_copy_is_detected() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 3);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        let copy = all[0].clone();
        all.insert(2, copy);
        write_lines(&path, &all);
        assert!(codes(&check(root.path())).contains(&"chain_broken"));
    }

    #[test]
    fn inserting_an_unsigned_line_among_signed_ones_is_detected() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        decide_n(&context, 2);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        let mut forged: AuthorityDecisionReceipt = serde_json::from_str(&all[0]).unwrap();
        forged.seq = None;
        forged.prev_hash = None;
        forged.key_id = None;
        forged.sig = None;
        forged.decision_id = "forged".into();
        all.insert(1, serde_json::to_string(&forged).unwrap());
        write_lines(&path, &all);
        let report = check(root.path());
        assert!(codes(&report).contains(&"unsigned_after_signed"), "{:?}", report.problems);
        assert!(codes(&report).contains(&"chain_broken"), "{:?}", report.problems);
    }

    #[test]
    fn stripping_the_signature_from_a_record_is_detected() {
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 2);
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        let mut record: AuthorityDecisionReceipt = serde_json::from_str(&all[0]).unwrap();
        record.sig = None;
        all[0] = serde_json::to_string(&record).unwrap();
        write_lines(&path, &all);
        let report = check(root.path());
        assert!(codes(&report).contains(&"signature_missing"), "{:?}", report.problems);
    }

    fn legacy_decision(id: &str) -> String {
        let mut record: AuthorityDecisionReceipt = serde_json::from_str(
            &serde_json::json!({
                "decision_id": id, "turn_id": "t", "subject": "human", "capability": "read_file",
                "workspace": "/w", "decision": "Allow", "authority": "yana_control_plane", "reason": "allowed",
                "lease_id": null, "policy_snapshot": null, "timestamp": "2026-01-01T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
        record.seq = None;
        serde_json::to_string(&record).unwrap()
    }

    #[test]
    fn legacy_lines_before_signed_ones_are_counted_not_verified() {
        let root = tempfile::tempdir().unwrap();
        let path = receipts_path(root.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n{}\n", legacy_decision("old-1"), legacy_decision("old-2"))).unwrap();
        decide_n(&context(root.path()), 2);
        let report = check(root.path());
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!((report.decisions, report.decisions_legacy, report.decisions_signed), (4, 2, 2));
        // The first signed record links to the last legacy line, so legacy lines are tamper-evident too.
        let mut all = lines(&path);
        all[1] = all[1].replace("old-2", "old-X");
        write_lines(&path, &all);
        assert!(codes(&check(root.path())).contains(&"chain_broken"));
    }

    #[test]
    fn strict_mode_fails_on_legacy_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = receipts_path(root.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n", legacy_decision("old-1"))).unwrap();
        assert!(check(root.path()).problems.is_empty());
        let report = verify(root.path(), &VerifyOptions { public_keys: vec![], strict: true }).unwrap();
        assert_eq!(codes(&report), vec!["legacy_unverified"]);
    }

    #[test]
    fn a_log_that_was_never_signed_is_all_legacy_and_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let path = receipts_path(root.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{}\n", legacy_decision("old-1"))).unwrap();
        let report = check(root.path());
        assert_eq!((report.decisions_signed, report.decisions_legacy), (0, 1));
        assert_eq!(report.exit_code(), EXIT_INTACT);
    }

    #[test]
    fn truncating_the_tail_is_not_detected_but_the_head_changes() {
        // Documented limit: a shorter valid chain verifies. The reported head is the lever.
        let root = tempfile::tempdir().unwrap();
        decide_n(&context(root.path()), 3);
        let before = check(root.path()).decisions_head.unwrap();
        let path = receipts_path(root.path());
        let mut all = lines(&path);
        all.pop();
        write_lines(&path, &all);
        let after = check(root.path());
        assert!(after.problems.is_empty());
        assert_ne!(after.decisions_head.unwrap(), before);
    }

    #[test]
    fn concurrent_writers_do_not_fork_the_chain() {
        let root = tempfile::tempdir().unwrap();
        let context = std::sync::Arc::new(context(root.path()));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let context = std::sync::Arc::clone(&context);
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    decide(&context, "read_file");
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let report = check(root.path());
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.decisions_signed, 16);
        assert_eq!(report.decisions_head.unwrap().seq, 15);
    }

    #[test]
    fn a_torn_last_line_does_not_swallow_the_next_record() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        decide_n(&context, 1);
        let path = receipts_path(root.path());
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{\"decision_id\":\"torn");
        fs::write(&path, text).unwrap();
        decide_n(&context, 1);
        let report = check(root.path());
        assert_eq!(codes(&report), vec!["unreadable_decision_line"], "{:?}", report.problems);
        assert_eq!(report.decisions_signed, 2);
    }
}
