//! Authority Decision Receipt (Authority Hardening, item #3).
//!
//! A Capability Lease (or any other authority decision) must not become an
//! "invisible" grant of power. Every capability-scoped decision
//! `YanaAuthorityChain::capability_decision` makes — allow, deny, or
//! human-approval-required — is recorded here with enough evidence to
//! reconstruct *why* that specific invocation was permitted or refused,
//! not just that it was.
//!
//! This is deliberately a new, narrow module rather than an extension of
//! an existing one: `capability::evidence::ToolEvidence` records
//! per-tool-RESULT file-touch metadata (what a tool changed), and
//! `crate::evidence` is a Truth-Gate HMAC receipt keyed to defeat a model
//! *fabricating* a "done" claim — neither already records an
//! authority-decision trace, and stretching either to also mean this would
//! blur two already-distinct, working mechanisms. See
//! `docs/adr/` (Authority Hardening workstream) for the fuller comparison.
//!
//! Persistence follows `cost.rs`'s exact append-only JSONL pattern
//! (`.yana-ai/authority-receipts.jsonl`, `O_APPEND` + `O_NOFOLLOW` + capped
//! line size) rather than `lease.rs`'s read-modify-write-under-lock
//! pattern: a receipt is only ever appended, never mutated in place, so
//! there is no lost-update race to close and no `flock-v1` critical
//! section is needed — the same reasoning `cost.rs`'s own
//! `concurrent_appends_preserve_every_json_line` test already proves for
//! this exact append pattern under real thread concurrency.
//!
//! Recording fails closed: an `Allow` whose receipt cannot be signed and
//! written is turned into a `Deny` by `authority::recorded`, and a tool
//! whose execution receipt cannot be written stops the turn with
//! `TurnError::ReceiptFailed`. A grant of power with no signed record is
//! the "invisible grant" this log exists to prevent. A failed write for a
//! `Deny` or an approval request is only warned about: it grants nothing.
//!
//! Known, honestly-documented limitation: `policy_snapshot` is always
//! `None` today. No policy-versioning or policy-hash primitive exists yet
//! anywhere in this codebase (confirmed by grep — `policy_hash`,
//! `policy_version`, `PolicySnapshot` all return zero hits outside this
//! comment) for `capability_decision` to snapshot. The field is kept in
//! the schema now so a future policy-versioning primitive only needs to
//! populate it, not add a new receipt field and migrate every existing
//! receipt reader.
//!
//! Signing and chaining (v2). Every record written now carries `seq`, `prev_hash`,
//! `key_id` and `sig`. `sig` is an Ed25519 signature over the record's canonical bytes
//! (`signing_bytes`, independent of JSON formatting) and `prev_hash` is the SHA-256 of the
//! previous line exactly as stored, so deleting, reordering or inserting a line breaks the
//! chain at that point. Each log is its own chain. Lines written before this existed have
//! no `sig`; they are "legacy": readable, never reported as verified. The appender holds an
//! exclusive lock on the log while it reads the previous line and writes the next one, so
//! concurrent writers cannot fork the chain. If no signing key is available the record is
//! NOT written (an unsigned line in the middle of a chain would look the same as tampering);
//! a warning goes to stderr. Cutting off the END of a log cannot be detected from the log
//! alone; `authority verify` prints the head (`seq` and hash) so it can be pinned somewhere
//! the writer cannot reach. See `docs/RECEIPT-SIGNING.md`.

use super::checkpoint;
use crate::evidence::signing::{self, Canonical, Signer};
use crate::runtime::authority::{AuthorityDecision, AuthorityLayer};
use crate::runtime::TurnContext;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_RECEIPT_ENTRY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) enum ReceiptDecision {
    Allow,
    Deny,
    HumanApprovalRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthorityDecisionReceipt {
    pub decision_id: String,
    /// Correlates every capability decision made within one logical turn
    /// — including delegated subagent calls, which inherit their parent's
    /// `turn_id` (see `TurnContext::for_subagent`) rather than minting a
    /// fresh one, so a receipt reader can reconstruct the full causal
    /// chain for one human-initiated turn even across delegation.
    pub turn_id: String,
    /// `context.agent_id` for a delegated/subagent call, or `"human"` for
    /// a directly human-driven turn — never empty.
    pub subject: String,
    pub capability: String,
    pub workspace: PathBuf,
    pub decision: ReceiptDecision,
    /// Which authority layer produced this decision — `"giam_thi"` (HALT)
    /// or `"yana_control_plane"` (registry/lease/approval logic). Mirrors
    /// `AuthorityLayer::label()`.
    pub authority: String,
    pub reason: String,
    /// The specific lease that is the evidence behind an `Allow`, if this
    /// decision was satisfied by a Capability Lease rather than a
    /// no-approval-required capability or a live human click.
    pub lease_id: Option<String>,
    /// Always `None` today — see the module doc's "Known limitation".
    pub policy_snapshot: Option<String>,
    pub timestamp: DateTime<Utc>,
    /// Chain and signature fields (v2). `None` on legacy lines written before signing existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

// ── signed, chained append (v2) ─────────────────────────────────────────

/// `prev_hash` of the first record in a log that has no earlier line.
pub(crate) const GENESIS_PREV_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const DECISION_DOMAIN: &str = "YANA-AUTHORITY-DECISION v2";
const EXECUTION_DOMAIN: &str = "YANA-AUTHORITY-EXECUTION v2";
/// Longest line the tail reader will look for (entries are capped at 64 KiB).
const TAIL_WINDOW_BYTES: u64 = 2 * MAX_RECEIPT_ENTRY_BYTES as u64;

/// What the appender and the verifier both need from a record type.
pub(crate) trait ChainedRecord: Serialize + serde::de::DeserializeOwned {
    fn chain(&self) -> ChainFields<'_>;
    fn set_chain(&mut self, seq: u64, prev_hash: String, key_id: String);
    fn set_sig(&mut self, sig: String);
    /// Canonical bytes covered by the signature. Requires `seq`, `prev_hash` and `key_id`.
    fn signing_bytes(&self) -> Vec<u8>;
}

pub(crate) struct ChainFields<'a> {
    pub seq: Option<u64>,
    pub prev_hash: Option<&'a str>,
    pub key_id: Option<&'a str>,
    pub sig: Option<&'a str>,
}

fn time_text(time: &DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn chain_part(canonical: Canonical, seq: Option<u64>, prev_hash: Option<&str>, key_id: Option<&str>) -> Canonical {
    canonical
        .optional("seq", seq.map(|n| n.to_string()).as_deref())
        .optional("prev_hash", prev_hash)
        .optional("key_id", key_id)
}

impl ReceiptDecision {
    fn as_str(&self) -> &'static str {
        match self {
            ReceiptDecision::Allow => "Allow",
            ReceiptDecision::Deny => "Deny",
            ReceiptDecision::HumanApprovalRequired => "HumanApprovalRequired",
        }
    }
}

impl ExecutionOutcome {
    fn as_str(&self) -> &'static str {
        match self {
            ExecutionOutcome::Started => "Started",
            ExecutionOutcome::Success => "Success",
            ExecutionOutcome::Error => "Error",
        }
    }
}

impl ChainedRecord for AuthorityDecisionReceipt {
    fn chain(&self) -> ChainFields<'_> {
        ChainFields { seq: self.seq, prev_hash: self.prev_hash.as_deref(), key_id: self.key_id.as_deref(), sig: self.sig.as_deref() }
    }
    fn set_chain(&mut self, seq: u64, prev_hash: String, key_id: String) {
        self.seq = Some(seq);
        self.prev_hash = Some(prev_hash);
        self.key_id = Some(key_id);
    }
    fn set_sig(&mut self, sig: String) {
        self.sig = Some(sig);
    }
    fn signing_bytes(&self) -> Vec<u8> {
        let canonical = Canonical::new(DECISION_DOMAIN)
            .text("decision_id", &self.decision_id)
            .text("turn_id", &self.turn_id)
            .text("subject", &self.subject)
            .text("capability", &self.capability)
            .text("workspace", &self.workspace.to_string_lossy())
            .text("decision", self.decision.as_str())
            .text("authority", &self.authority)
            .text("reason", &self.reason)
            .optional("lease_id", self.lease_id.as_deref())
            .optional("policy_snapshot", self.policy_snapshot.as_deref())
            .text("timestamp", &time_text(&self.timestamp));
        chain_part(canonical, self.seq, self.prev_hash.as_deref(), self.key_id.as_deref()).finish()
    }
}

impl ChainedRecord for ExecutionReceipt {
    fn chain(&self) -> ChainFields<'_> {
        ChainFields { seq: self.seq, prev_hash: self.prev_hash.as_deref(), key_id: self.key_id.as_deref(), sig: self.sig.as_deref() }
    }
    fn set_chain(&mut self, seq: u64, prev_hash: String, key_id: String) {
        self.seq = Some(seq);
        self.prev_hash = Some(prev_hash);
        self.key_id = Some(key_id);
    }
    fn set_sig(&mut self, sig: String) {
        self.sig = Some(sig);
    }
    fn signing_bytes(&self) -> Vec<u8> {
        let canonical = Canonical::new(EXECUTION_DOMAIN)
            .text("invocation_id", &self.invocation_id)
            .optional("authority_decision_id", self.authority_decision_id.as_deref())
            .text("turn_id", &self.turn_id)
            .text("subject", &self.subject)
            .text("capability_id", &self.capability_id)
            .text("workspace", &self.workspace.to_string_lossy())
            .text("input_hash", &self.input_hash)
            .optional("output_hash", self.output_hash.as_deref())
            .text("started_at", &time_text(&self.started_at))
            .text("completed_at", &time_text(&self.completed_at))
            .text("outcome", self.outcome.as_str());
        chain_part(canonical, self.seq, self.prev_hash.as_deref(), self.key_id.as_deref()).finish()
    }
}

/// The last non-empty line of the log and whether the file ends with a line feed.
struct Tail {
    last_line: Vec<u8>,
    ends_with_lf: bool,
}

fn read_tail(file: &mut fs::File) -> Result<Option<Tail>> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(None);
    }
    let start = len.saturating_sub(TAIL_WINDOW_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut window = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut window)?;
    let ends_with_lf = window.last() == Some(&b'\n');
    let mut end = window.len();
    // The verifier skips blank lines, so the tail is the last line that is not blank.
    loop {
        while end > 0 && window[end - 1] == b'\n' {
            end -= 1;
        }
        // `str::lines`, which the verifier uses, drops a CR before the LF; hash the same bytes.
        if end > 0 && window[end - 1] == b'\r' {
            end -= 1;
        }
        if end == 0 {
            return Ok(None);
        }
        let begin = window[..end].iter().rposition(|b| *b == b'\n').map(|i| i + 1);
        let line = &window[begin.unwrap_or(0)..end];
        if !is_blank_line(line) {
            return match begin {
                Some(_) => Ok(Some(Tail { last_line: line.to_vec(), ends_with_lf })),
                // No line feed in the whole window: either a single short line (window starts at 0)
                // or a line longer than any we write.
                None if start == 0 => Ok(Some(Tail { last_line: line.to_vec(), ends_with_lf })),
                None => bail!("the last line of the log is longer than any record this version writes"),
            };
        }
        match begin {
            Some(b) => end = b,
            None if start == 0 => return Ok(None),
            None => bail!("the last line of the log is longer than any record this version writes"),
        }
    }
}

#[derive(Deserialize)]
struct SeqOnly {
    seq: Option<u64>,
}

/// Domain tag of the digest that binds every legacy line to the first signed record.
const LEGACY_PREFIX_DOMAIN: &str = "YANA-LEGACY-PREFIX v2";

/// `prev_hash` of the first signed record after `line_hashes` (the SHA-256 of each legacy
/// line, in order). Binds the whole legacy prefix, not only its last line. With no legacy
/// lines it is the genesis value.
pub(crate) fn legacy_prefix_digest(line_hashes: &[String]) -> String {
    if line_hashes.is_empty() {
        return GENESIS_PREV_HASH.to_string();
    }
    signing::sha256_hex(format!("{LEGACY_PREFIX_DOMAIN}\n{}", line_hashes.join("\n")).as_bytes())
}

fn legacy_digest_of_file(file: &mut fs::File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut text = Vec::new();
    file.read_to_end(&mut text).context("cannot read the log to bind its legacy lines")?;
    let hashes: Vec<String> = text
        .split(|b| *b == b'\n')
        .filter(|line| !is_blank_line(line))
        // The verifier reads lines with `str::lines`, which drops a CR before the LF.
        .map(|line| signing::sha256_hex(line.strip_suffix(b"\r").unwrap_or(line)))
        .collect();
    Ok(legacy_prefix_digest(&hashes))
}

/// A line the verifier skips: `str::trim` empties it (any Unicode whitespace, and a CR).
fn is_blank_line(line: &[u8]) -> bool {
    String::from_utf8_lossy(line).trim().is_empty()
}

/// The last line of the log that parses and carries a `seq`, or `None`.
fn last_signed_line(file: &mut fs::File) -> Result<Option<Vec<u8>>> {
    file.seek(SeekFrom::Start(0))?;
    let mut text = Vec::new();
    file.read_to_end(&mut text).context("cannot read the log to find its last record")?;
    Ok(text
        .split(|b| *b == b'\n')
        .rfind(|line| serde_json::from_slice::<TailFields>(line).is_ok_and(|f| f.seq.is_some()))
        .map(<[u8]>::to_vec))
}

#[derive(Deserialize)]
struct TailFields {
    seq: Option<u64>,
    prev_hash: Option<String>,
}

/// Highest `seq` found by reading the whole log; only used when the last line is unreadable.
fn scan_for_last_seq(file: &mut fs::File) -> Result<Option<u64>> {
    file.seek(SeekFrom::Start(0))?;
    let mut text = String::new();
    file.read_to_string(&mut text).context("cannot read the log to recover its sequence number")?;
    Ok(text.lines().filter_map(|line| serde_json::from_str::<SeqOnly>(line).ok()).filter_map(|s| s.seq).next_back())
}

/// The sequence number after `seq`. A log that reached `u64::MAX` is refused, not wrapped.
fn next_seq(seq: u64) -> Result<u64> {
    seq.checked_add(1).context("the log's sequence number cannot go higher")
}

/// Position of the next record: `(seq, prev_hash)`.
fn next_position(file: &mut fs::File, tail: &Option<Tail>) -> Result<(u64, String)> {
    let Some(tail) = tail else {
        return Ok((0, GENESIS_PREV_HASH.to_string()));
    };
    let mut prev_hash = signing::sha256_hex(&tail.last_line);
    let seq = match serde_json::from_slice::<SeqOnly>(&tail.last_line) {
        Ok(SeqOnly { seq: Some(seq) }) => next_seq(seq)?,
        Ok(SeqOnly { seq: None }) => {
            // Legacy last line: the signed chain starts here and binds the whole legacy prefix.
            prev_hash = legacy_digest_of_file(file)?;
            0
        }
        Err(_) => scan_for_last_seq(file)?.map(next_seq).transpose()?.unwrap_or(0),
    };
    Ok((seq, prev_hash))
}

/// Does `line` parse as a `T` and carry a signature by `signer`'s key that verifies?
fn tail_is_signed_by<T: ChainedRecord>(line: &[u8], signer: &Signer) -> bool {
    let Ok(record) = serde_json::from_slice::<T>(line) else { return false };
    let fields = record.chain();
    match (fields.sig, fields.key_id) {
        (Some(sig), Some(key_id)) if key_id == signer.key_id() => {
            signing::verify_hex(&signer.public_key(), &record.signing_bytes(), sig).is_ok()
        }
        _ => false,
    }
}

/// Signs `record`, links it to the previous line and appends it, all under an exclusive
/// lock. Opens the file with `O_APPEND`, `O_NOFOLLOW` and mode 0600 as the old appenders did.
pub(crate) fn append_signed<T: ChainedRecord>(path: &Path, label: &str, mut record: T) -> Result<()> {
    let signer: Signer = signing::load_or_create_signer()
        .with_context(|| format!("cannot sign the {label}; it was not recorded"))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {label} directory {}", parent.display()))?;
    }
    let mut options = fs::OpenOptions::new();
    options.create(true).read(true).append(true);
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let mut file = options
        .open(path)
        .with_context(|| format!("cannot open {label} log {}", path.display()))?;
    if !file.metadata()?.is_file() {
        bail!("{label} log must be a regular file: {}", path.display());
    }
    file.lock().with_context(|| format!("cannot lock {label} log {}", path.display()))?;

    let tail = read_tail(&mut file)?;
    // The checkpoint is compared with the last line that can be read: a torn last line from a
    // crash must not lock the log for good.
    let readable_tail: Option<Vec<u8>> = match &tail {
        Some(t) if serde_json::from_slice::<TailFields>(&t.last_line).is_ok() => Some(t.last_line.clone()),
        Some(_) => last_signed_line(&mut file)?,
        None => None,
    };
    let tail_hash = readable_tail.as_ref().map(|line| signing::sha256_hex(line));
    let tail_fields = readable_tail.as_ref().and_then(|line| serde_json::from_slice::<TailFields>(line).ok());
    let tail_info = tail_hash.as_deref().map(|hash| checkpoint::TailInfo {
        seq: tail_fields.as_ref().and_then(|f| f.seq),
        hash,
        prev_hash: tail_fields.as_ref().and_then(|f| f.prev_hash.as_deref()),
        signature_ok: readable_tail.as_ref().is_some_and(|line| tail_is_signed_by::<T>(line, &signer)),
    });
    checkpoint::check_before_append(checkpoint::read(path)?.as_ref(), tail_info.as_ref())
        .with_context(|| format!("{label} not recorded"))?;
    let (seq, prev_hash) = next_position(&mut file, &tail)?;
    record.set_chain(seq, prev_hash, signer.key_id().to_string());
    let sig = signer.sign_hex(&record.signing_bytes());
    record.set_sig(sig);

    let mut line = Vec::new();
    // A torn last line (no line feed) must not run into ours.
    if tail.as_ref().is_some_and(|t| !t.ends_with_lf) {
        line.push(b'\n');
    }
    line.extend_from_slice(&serde_json::to_vec(&record).with_context(|| format!("cannot serialize {label}"))?);
    line.push(b'\n');
    if line.len() > MAX_RECEIPT_ENTRY_BYTES {
        bail!("{label} exceeds {MAX_RECEIPT_ENTRY_BYTES} byte limit");
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(&line)
        .with_context(|| format!("cannot append {label} log {}", path.display()))?;
    // `sync_all`, not `flush`: a record that is reported as written must survive a crash.
    file.sync_all().with_context(|| format!("cannot sync {label} log {}", path.display()))?;
    // The record is on disk. If the checkpoint cannot follow, report it: the log is then one
    // record ahead, which the next append accepts, and the caller treats this as not recorded.
    let appended = &line[usize::from(line.first() == Some(&b'\n'))..line.len() - 1];
    checkpoint::write(path, &checkpoint::Checkpoint { seq, hash: signing::sha256_hex(appended) })
        .with_context(|| format!("{label} written but its checkpoint could not be saved"))
}

pub(super) fn receipts_path(root: &Path) -> PathBuf {
    root.join(".yana-ai").join("authority-receipts.jsonl")
}

/// Reads every receipt ever appended for `root`, oldest first. Malformed
/// lines are skipped rather than failing the whole read — this is a
/// diagnostic/audit trail, not an authority source, so a single corrupted
/// line must not hide every receipt around it. (Contrast `lease.rs`'s
/// `read_leases`, which is intentionally a hard error on corruption
/// because leases *are* authority evidence.)
pub(crate) fn read_receipts(root: &Path) -> Vec<AuthorityDecisionReceipt> {
    let path = receipts_path(root);
    let Ok(text) = fs::read_to_string(&path) else {
        return vec![];
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn decision_shape(decision: &AuthorityDecision) -> (ReceiptDecision, AuthorityLayer, String) {
    match decision {
        AuthorityDecision::Allow { .. } => (
            ReceiptDecision::Allow,
            AuthorityLayer::YanaControlPlane,
            "allowed".to_string(),
        ),
        AuthorityDecision::Deny { authority, reason } => {
            (ReceiptDecision::Deny, *authority, reason.clone())
        }
        AuthorityDecision::HumanApprovalRequired { authority, reason } => (
            ReceiptDecision::HumanApprovalRequired,
            *authority,
            reason.clone(),
        ),
    }
}

/// Builds and appends the receipt for one capability decision. A write
/// failure is returned; see the module doc for what callers do with it.
///
/// `decision_id` is generated by the caller (`capability_decision`), not
/// here — an `Allow` needs to carry the *same* id both in its own return
/// value (`AuthorityDecision::Allow { decision_id }`, so a later
/// `ExecutionReceipt` can reference it, item #4) and in this receipt, so
/// the id has to exist before this function is even called, not be
/// generated as a side effect of recording.
pub(crate) fn record(
    decision_id: &str,
    context: &TurnContext,
    capability: &str,
    decision: &AuthorityDecision,
    lease_id: Option<String>,
) -> Result<()> {
    let (receipt_decision, authority, reason) = decision_shape(decision);
    let subject = context
        .agent_id
        .clone()
        .unwrap_or_else(|| "human".to_string());
    let receipt = AuthorityDecisionReceipt {
        decision_id: decision_id.to_string(),
        turn_id: context.turn_id.clone(),
        subject,
        capability: capability.to_string(),
        workspace: context.session.repo_root.clone(),
        decision: receipt_decision,
        authority: authority.label().to_string(),
        reason,
        lease_id,
        policy_snapshot: None,
        timestamp: Utc::now(),
        seq: None,
        prev_hash: None,
        key_id: None,
        sig: None,
    };
    append_signed(&receipts_path(&context.session.repo_root), "authority decision receipt", receipt)
}

/// `yana-rt authority receipts` — a receipt log a human never reads is the
/// exact "invisible grant of power" item #3 exists to prevent, so this is
/// wired up now rather than left as an internal-only read function.
/// Mirrors `capability::lease::cmd_lease_list`'s json/plain-text split.
pub fn cmd_authority_receipts(last: Option<usize>, json: bool) -> Result<()> {
    let root = std::env::current_dir().context("cannot resolve project root")?;
    let mut receipts = read_receipts(&root);
    if let Some(last) = last {
        let skip = receipts.len().saturating_sub(last);
        receipts.drain(..skip);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&receipts)?);
        return Ok(());
    }
    if receipts.is_empty() {
        println!("No authority decision receipts recorded yet.");
        return Ok(());
    }
    for receipt in &receipts {
        let decision_label = match receipt.decision {
            ReceiptDecision::Allow => "ALLOW",
            ReceiptDecision::Deny => "DENY",
            ReceiptDecision::HumanApprovalRequired => "APPROVAL_REQUIRED",
        };
        println!(
            "[{}] {decision_label:<18} subject={} capability={} authority={} turn={}",
            receipt.timestamp, receipt.subject, receipt.capability, receipt.authority, receipt.turn_id
        );
        println!("  reason: {}", receipt.reason);
        if let Some(lease_id) = &receipt.lease_id {
            println!("  lease:  {lease_id}");
        }
    }
    Ok(())
}

/// `yana-rt authority executions` — the reader side of item #4's
/// `ExecutionReceipt`, same "must not become invisible" reasoning as
/// `cmd_authority_receipts` above.
pub fn cmd_authority_executions(last: Option<usize>, json: bool) -> Result<()> {
    let root = std::env::current_dir().context("cannot resolve project root")?;
    let mut receipts = read_execution_receipts(&root);
    if let Some(last) = last {
        let skip = receipts.len().saturating_sub(last);
        receipts.drain(..skip);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&receipts)?);
        return Ok(());
    }
    if receipts.is_empty() {
        println!("No execution receipts recorded yet.");
        return Ok(());
    }
    for receipt in &receipts {
        let outcome_label = match receipt.outcome {
            ExecutionOutcome::Started => "STARTED",
            ExecutionOutcome::Success => "SUCCESS",
            ExecutionOutcome::Error => "ERROR",
        };
        let duration_ms = (receipt.completed_at - receipt.started_at).num_milliseconds();
        println!(
            "[{}] {outcome_label:<8} subject={} capability={} turn={} decision={} ({duration_ms}ms)",
            receipt.started_at,
            receipt.subject,
            receipt.capability_id,
            receipt.turn_id,
            receipt.authority_decision_id.as_deref().unwrap_or("-"),
        );
    }
    Ok(())
}

// ── ExecutionReceipt (Authority Hardening item #4) ──────────────────────
//
// Closes the causal chain item #3 started: `Turn → Capability Proposal →
// AuthorityDecision → Capability Invocation → ExecutionReceipt →
// Observation/Result → Final Model Conclusion`. This is deliberately just
// the primitive — a schema plus one recording call site
// (`execute_approved_tool` in controller.rs) — not a graph, not a
// visualization, not a query layer. Per the milestone doc's own P3
// phasing: once every capability emits a correct receipt, a future
// Causal Evidence Graph is mostly query/visualization work over
// `authority_decision_id`/`turn_id` correlations that already exist in
// this data, not new data modeling. Building that graph now, before real
// receipts are flowing, is the exact anti-pattern the milestone doc
// warns against ("a large new subsystem before the data feeding it is
// trustworthy") — so it isn't built here.

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) enum ExecutionOutcome {
    /// Written, signed and durable BEFORE the tool runs. A log that ends in a
    /// `Started` with no completion means the tool may have run unrecorded.
    Started,
    Success,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExecutionReceipt {
    pub invocation_id: String,
    /// Links back to the `AuthorityDecisionReceipt` that permitted this
    /// invocation (item #3). `None` only if a `ToolExecutor` impl somehow
    /// runs without going through `authorize_approved_tool` first — should
    /// not happen via `execute_approved_tool`, the one call site that
    /// records this receipt, but kept `Option` rather than assumed
    /// infallible since this is evidence, not a load-bearing invariant
    /// check (that check lives in `capability_decision` itself).
    pub authority_decision_id: Option<String>,
    pub turn_id: String,
    pub subject: String,
    /// The tool name as the provider proposed it (`call.name`) — the
    /// identifier actually available at this call site. Distinct from the
    /// canonical capability descriptor name `AuthorityDecisionReceipt`
    /// records, which `capability_decision` resolves one layer above this.
    pub capability_id: String,
    pub workspace: PathBuf,
    pub input_hash: String,
    /// `None` when the result output is empty (nothing meaningful to
    /// hash), not an error case.
    pub output_hash: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub outcome: ExecutionOutcome,
    /// Chain and signature fields (v2). `None` on legacy lines written before signing existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

pub(super) fn execution_receipts_path(root: &Path) -> PathBuf {
    root.join(".yana-ai").join("execution-receipts.jsonl")
}

fn sha256_hex(bytes: &[u8]) -> String {
    signing::sha256_hex(bytes)
}

pub(crate) fn read_execution_receipts(root: &Path) -> Vec<ExecutionReceipt> {
    let path = execution_receipts_path(root);
    let Ok(text) = fs::read_to_string(&path) else {
        return vec![];
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// What the completion record needs to remember from the `Started` record.
pub(crate) struct ExecutionTicket {
    pub invocation_id: String,
    pub started_at: DateTime<Utc>,
    authority_decision_id: Option<String>,
    capability_id: String,
    input_hash: String,
}

fn execution_receipt(
    context: &TurnContext,
    ticket: &ExecutionTicket,
    output_hash: Option<String>,
    outcome: ExecutionOutcome,
    completed_at: DateTime<Utc>,
) -> ExecutionReceipt {
    ExecutionReceipt {
        invocation_id: ticket.invocation_id.clone(),
        authority_decision_id: ticket.authority_decision_id.clone(),
        turn_id: context.turn_id.clone(),
        subject: context.agent_id.clone().unwrap_or_else(|| "human".to_string()),
        capability_id: ticket.capability_id.clone(),
        workspace: context.session.repo_root.clone(),
        input_hash: ticket.input_hash.clone(),
        output_hash,
        started_at: ticket.started_at,
        completed_at,
        outcome,
        seq: None,
        prev_hash: None,
        key_id: None,
        sig: None,
    }
}

/// Writes the signed `Started` record. Call it BEFORE the tool runs and do not run the
/// tool if it fails: the log must never show a run that has no earlier record.
pub(crate) fn record_execution_started(
    context: &TurnContext,
    authority_decision_id: Option<String>,
    capability_id: &str,
    input: &str,
) -> Result<ExecutionTicket> {
    let started_at = Utc::now();
    let ticket = ExecutionTicket {
        invocation_id: Uuid::new_v4().to_string(),
        started_at,
        authority_decision_id,
        capability_id: capability_id.to_string(),
        input_hash: sha256_hex(input.as_bytes()),
    };
    let receipt = execution_receipt(context, &ticket, None, ExecutionOutcome::Started, started_at);
    append_signed(&execution_receipts_path(&context.session.repo_root), "execution start record", receipt)?;
    Ok(ticket)
}

/// Writes the completion record for an invocation that has a `Started` record. A write
/// failure is returned, not logged away: callers stop the turn.
pub(crate) fn record_execution(
    context: &TurnContext,
    ticket: &ExecutionTicket,
    output: &str,
    is_error: bool,
    completed_at: DateTime<Utc>,
) -> Result<()> {
    let output_hash = (!output.is_empty()).then(|| sha256_hex(output.as_bytes()));
    let outcome = if is_error { ExecutionOutcome::Error } else { ExecutionOutcome::Success };
    let receipt = execution_receipt(context, ticket, output_hash, outcome, completed_at);
    append_signed(&execution_receipts_path(&context.session.repo_root), "execution receipt", receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{TurnContext, TurnOrigin};
    use crate::session_context::SessionContext;
    use std::path::PathBuf;

    fn temp_root() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("yana-receipt-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn context(root: &Path) -> TurnContext {
        let session = SessionContext::new(
            "test-session".to_string(),
            root.to_path_buf(),
            "test-provider".to_string(),
            "test-model".to_string(),
            false,
        );
        TurnContext::new(session, TurnOrigin::Terminal, true)
    }

    /// Test helper mirroring how `capability_decision` actually constructs
    /// an Allow: mint the id once, use it both as the decision's own
    /// payload and as `record`'s `decision_id` argument.
    fn allow_decision() -> (String, AuthorityDecision) {
        let decision_id = Uuid::new_v4().to_string();
        (
            decision_id.clone(),
            AuthorityDecision::Allow {
                decision_id: Some(decision_id),
            },
        )
    }

    #[test]
    fn allow_deny_and_approval_required_all_round_trip() {
        let root = temp_root();
        let ctx = context(&root);

        let (id, allow) = allow_decision();
        record(&id, &ctx, "command.execute", &allow, None).unwrap();
        record(
            &Uuid::new_v4().to_string(),
            &ctx,
            "command.execute",
            &AuthorityDecision::Deny {
                authority: AuthorityLayer::GiamThi,
                reason: "HALT active".into(),
            },
            None,
        ).unwrap();
        record(
            &Uuid::new_v4().to_string(),
            &ctx,
            "command.execute",
            &AuthorityDecision::HumanApprovalRequired {
                authority: AuthorityLayer::YanaControlPlane,
                reason: "needs a click".into(),
            },
            None,
        ).unwrap();

        let receipts = read_receipts(&root);
        assert_eq!(receipts.len(), 3);
        assert_eq!(receipts[0].decision, ReceiptDecision::Allow);
        assert_eq!(receipts[0].decision_id, id);
        assert_eq!(receipts[1].decision, ReceiptDecision::Deny);
        assert_eq!(receipts[1].authority, "giam_thi");
        assert_eq!(receipts[2].decision, ReceiptDecision::HumanApprovalRequired);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn allow_via_lease_records_the_lease_id() {
        let root = temp_root();
        let ctx = context(&root);
        let (id, allow) = allow_decision();
        record(&id, &ctx, "command.execute", &allow, Some("abc12345".to_string())).unwrap();
        let receipts = read_receipts(&root);
        assert_eq!(receipts[0].lease_id.as_deref(), Some("abc12345"));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn subject_defaults_to_human_when_no_agent_id_is_set() {
        let root = temp_root();
        let ctx = context(&root);
        assert!(ctx.agent_id.is_none());
        let (id, allow) = allow_decision();
        record(&id, &ctx, "command.execute", &allow, None).unwrap();
        let receipts = read_receipts(&root);
        assert_eq!(receipts[0].subject, "human");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn subagent_receipt_carries_the_agent_id_and_inherits_parent_turn_id() {
        let root = temp_root();
        let parent = context(&root);
        let child = parent.for_subagent("agent:test-fixer");
        assert_eq!(child.turn_id, parent.turn_id, "delegation must not mint a fresh turn_id");

        let (id, allow) = allow_decision();
        record(&id, &child, "command.execute", &allow, None).unwrap();
        let receipts = read_receipts(&root);
        assert_eq!(receipts[0].subject, "agent:test-fixer");
        assert_eq!(receipts[0].turn_id, parent.turn_id);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn missing_receipt_log_reads_as_empty_not_an_error() {
        let root = temp_root();
        assert!(read_receipts(&root).is_empty());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_malformed_line_is_skipped_not_fatal_to_the_rest_of_the_log() {
        let root = temp_root();
        let ctx = context(&root);
        let (id1, allow1) = allow_decision();
        record(&id1, &ctx, "command.execute", &allow1, None).unwrap();
        // Hand-corrupt a second line into the log.
        use std::io::Write as _;
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(receipts_path(&root))
            .unwrap();
        writeln!(file, "not valid json").unwrap();
        let (id2, allow2) = allow_decision();
        record(&id2, &ctx, "command.execute", &allow2, None).unwrap();

        let receipts = read_receipts(&root);
        assert_eq!(receipts.len(), 2, "the malformed line must be skipped, not fatal");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn concurrent_records_lose_none_of_them() {
        let root = std::sync::Arc::new(temp_root());
        let ctx = std::sync::Arc::new(context(&root));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let root = std::sync::Arc::clone(&root);
                let ctx = std::sync::Arc::clone(&ctx);
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    let (id, allow) = allow_decision();
                    record(&id, &ctx, "command.execute", &allow, None).unwrap();
                    let _ = &root;
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let receipts = read_receipts(&root);
        assert_eq!(receipts.len(), 16, "append-only writes must not lose any concurrent receipt");
        fs::remove_dir_all(root.as_path()).ok();
    }
}
