//! evidence — provenance for the Truth Gate.
//!
//! The hole this closes
//! --------------------
//! Truth Gate says: no "done / tests passed" without evidence. But it trusts
//! the *shape* of the text — an agent can type a block that looks like
//! `git diff` output and the gate believes it. Evidence was never tied to a
//! command that actually ran.
//!
//! The fix: the runtime (not the model) executes the command and signs a receipt
//! about it with an Ed25519 key kept in the per-user state directory. The receipt
//! is appended to the output as one line (v2):
//!
//!     YANA-EVIDENCE v2 ed25519 <key_id> <exit> <output_sha256> <argv_sha256> <time> <id> <sig>
//!
//! Anyone holding the PUBLIC key can run `evidence verify --public-key <file>`
//! and learn that the receipt was signed by that key and that the output, exit
//! status and argv hash were not changed afterwards. Nobody needs the secret.
//!
//! Version 1 receipts (`YANA-EVIDENCE v1 ...`, HMAC with a shared secret) are
//! legacy. They cannot be checked with a public key, so `evidence verify` reports
//! them as "legacy, not verified" instead of guessing.
//!
//! Honest scope: proves "this output, exit code and argv hash were signed by the
//! holder of this key at the stated time". Does NOT prove the command did what its
//! name implies, that the clock was right, or that the key was not used by someone
//! else on the same account who could read it. See `docs/RECEIPT-SIGNING.md`.

pub mod git_measure;
pub mod signing;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use clap::Subcommand;
use signing::{canonical_argv, sha256_hex, Canonical, ALGORITHM};
use std::path::PathBuf;
use std::process::Command;

const TAG_V1: &str = "YANA-EVIDENCE v1";
const TAG_V2: &str = "YANA-EVIDENCE v2";
const VERSION_FIELD: &str = "2";

/// Exit codes of `evidence verify`. Only 0 means authentic.
pub const EXIT_AUTHENTIC: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_INVALID: i32 = 2;
pub const EXIT_LEGACY: i32 = 3;

#[derive(Subcommand)]
pub enum EvidenceAction {
    /// Run a shell command and append a signed receipt to its output.
    /// Use this instead of letting the agent narrate command results.
    Run {
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Verify the trailing receipt of a command output with a PUBLIC key.
    /// Reads the output plus its receipt line from --receipt, or from stdin.
    /// Exit 0 = authentic, 2 = forged / altered / unsigned / wrong key,
    /// 3 = legacy v1 receipt (not verified), 1 = could not run the check.
    Verify {
        /// File holding the public key: 64 lowercase hex characters and one LF.
        #[arg(long)]
        public_key: PathBuf,
        /// File holding the command output followed by its receipt line.
        #[arg(long)]
        receipt: Option<PathBuf>,
    },
    /// Print this machine's public signing key (64 hex + LF) to stdout, creating the
    /// key on first use. The key ID goes to stderr. Give the stdout text to whoever
    /// should be able to verify your receipts.
    PublicKey,
}

pub fn dispatch(action: EvidenceAction) {
    let result = match action {
        EvidenceAction::Run { command } => cmd_run(&command),
        EvidenceAction::Verify { public_key, receipt } => cmd_verify(&public_key, receipt.as_deref()),
        EvidenceAction::PublicKey => cmd_public_key(),
    };
    let code = result.unwrap_or_else(|error| {
        eprintln!("evidence: {error:#}");
        EXIT_ERROR
    });
    std::process::exit(code);
}

/// The fields of a v2 receipt. Built either by the signer or by the parser.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReceiptFields {
    key_id: String,
    exit: i32,
    output_sha256: String,
    argv_sha256: String,
    time: String,
    id: String,
}

impl ReceiptFields {
    /// The exact bytes that are signed.
    fn signing_bytes(&self) -> Vec<u8> {
        Canonical::new(TAG_V2)
            .text("version", VERSION_FIELD)
            .text("algorithm", ALGORITHM)
            .text("key_id", &self.key_id)
            .text("exit", &self.exit.to_string())
            .text("output_sha256", &self.output_sha256)
            .text("argv_sha256", &self.argv_sha256)
            .text("time", &self.time)
            .text("id", &self.id)
            .finish()
    }

    /// Every field is a single token: no LF, no space, not empty.
    fn check_tokens(&self) -> Result<()> {
        let exit = self.exit.to_string();
        for (name, value) in [
            ("key_id", self.key_id.as_str()),
            ("exit", exit.as_str()),
            ("output_sha256", self.output_sha256.as_str()),
            ("argv_sha256", self.argv_sha256.as_str()),
            ("time", self.time.as_str()),
            ("id", self.id.as_str()),
        ] {
            if value.is_empty() || value.bytes().any(|b| b == b'\n' || b == b'\r' || b == b' ' || b == b'\t') {
                bail!("receipt field {name} must be one token without whitespace");
            }
        }
        Ok(())
    }

    /// Field-level syntax: hex digests of the right length, an RFC 3339 UTC time, a 128-bit id.
    fn check_shapes(&self) -> Result<()> {
        for (name, value) in [("key_id", &self.key_id), ("output_sha256", &self.output_sha256), ("argv_sha256", &self.argv_sha256)] {
            signing::from_hex(value, 32).with_context(|| format!("receipt field {name} is not a SHA-256 hex digest"))?;
        }
        signing::from_hex(&self.id, 16).context("receipt field id is not 128 bits of lowercase hex")?;
        let parsed = DateTime::parse_from_rfc3339(&self.time).context("receipt time is not RFC 3339")?;
        if !self.time.ends_with('Z') || parsed.offset().local_minus_utc() != 0 {
            bail!("receipt time must be UTC and end in Z");
        }
        Ok(())
    }
}

fn make_receipt(signer: &signing::Signer, exit: i32, output: &str, argv: &[String], now: DateTime<Utc>, id: String) -> Result<String> {
    let fields = ReceiptFields {
        key_id: signer.key_id().to_string(),
        exit,
        output_sha256: sha256_hex(output.as_bytes()),
        argv_sha256: sha256_hex(&canonical_argv(argv)),
        time: now.to_rfc3339_opts(SecondsFormat::Secs, true),
        id,
    };
    fields.check_tokens()?;
    let sig = signer.sign_hex(&fields.signing_bytes());
    Ok(format!(
        "{TAG_V2} {ALGORITHM} {} {} {} {} {} {} {sig}",
        fields.key_id, fields.exit, fields.output_sha256, fields.argv_sha256, fields.time, fields.id
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Authentic { exit: i32, key_id: String, time: String, id: String },
    Legacy,
    Invalid(String),
}

fn verify_receipt(public: &ed25519_dalek::VerifyingKey, body: &str, receipt: &str) -> Verdict {
    if receipt.starts_with(TAG_V1) {
        return Verdict::Legacy;
    }
    let invalid = |why: &str| Verdict::Invalid(why.to_string());
    let tokens: Vec<&str> = receipt.split(' ').collect();
    // YANA-EVIDENCE v2 ed25519 key_id exit output argv time id sig: ten tokens, single spaces.
    if tokens.len() != 10 || format!("{} {}", tokens[0], tokens[1]) != TAG_V2 {
        return invalid("malformed receipt");
    }
    if tokens[2] != ALGORITHM {
        return invalid("unsupported algorithm");
    }
    let Ok(exit) = tokens[4].parse::<i32>() else {
        return invalid("invalid exit code");
    };
    if exit.to_string() != tokens[4] {
        return invalid("invalid exit code");
    }
    let fields = ReceiptFields {
        key_id: tokens[3].to_string(),
        exit,
        output_sha256: tokens[5].to_string(),
        argv_sha256: tokens[6].to_string(),
        time: tokens[7].to_string(),
        id: tokens[8].to_string(),
    };
    if let Err(error) = fields.check_tokens().and_then(|()| fields.check_shapes()) {
        return Verdict::Invalid(format!("{error:#}"));
    }
    if fields.key_id != signing::key_id(public) {
        return invalid("receipt was signed by a different key than the one given");
    }
    if fields.output_sha256 != sha256_hex(body.as_bytes()) {
        return invalid("output altered: hash mismatch");
    }
    if signing::verify_hex(public, &fields.signing_bytes(), tokens[9]).is_err() {
        return invalid("signature invalid: not produced by the holder of this key");
    }
    Verdict::Authentic { exit, key_id: fields.key_id, time: fields.time, id: fields.id }
}

/// Runs exactly the argv that gets signed, with no shell in between, so argument
/// boundaries survive and `;`, `$()` and globs are not interpreted. Shell syntax
/// needs an explicit `sh -c '...'`. Returns the exit code and stdout then stderr.
fn run_argv(command: &[String]) -> (i32, String) {
    let Some((program, args)) = command.split_first() else {
        return (-1, "evidence run: no command given\n".to_string());
    };
    match Command::new(program).args(args).output() {
        Ok(out) => {
            let mut body = String::from_utf8_lossy(&out.stdout).into_owned();
            body.push_str(&String::from_utf8_lossy(&out.stderr));
            (out.status.code().unwrap_or(-1), body)
        }
        Err(e) => (-1, format!("evidence run: spawn failed: {e}\n")),
    }
}

fn cmd_run(command: &[String]) -> Result<i32> {
    // Refuse before running anything if we cannot sign: never emit an unsigned receipt.
    let signer = signing::load_or_create_signer().context("cannot load or create the signing key; refusing to emit an unsigned receipt")?;
    let (exit, body) = run_argv(command);
    print!("{body}");
    let body = if body.ends_with('\n') {
        body
    } else {
        println!();
        format!("{body}\n")
    };
    println!("{}", make_receipt(&signer, exit, &body, command, Utc::now(), signing::random_id_hex()?)?);
    Ok(exit)
}

fn cmd_verify(public_key: &std::path::Path, receipt_file: Option<&std::path::Path>) -> Result<i32> {
    use std::io::Read;
    let public = signing::read_public_key_file(public_key)?;
    let mut input = String::new();
    match receipt_file {
        Some(path) => input = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?,
        None => {
            std::io::stdin().read_to_string(&mut input).context("could not read stdin")?;
        }
    }
    let trimmed = input.trim_end_matches('\n');
    let Some(nl) = trimmed.rfind('\n') else {
        eprintln!("evidence verify: FAIL: no body + receipt found");
        return Ok(EXIT_INVALID);
    };
    let (body_part, receipt_line) = trimmed.split_at(nl);
    let receipt_line = receipt_line.trim_start_matches('\n');
    if !receipt_line.starts_with("YANA-EVIDENCE ") {
        eprintln!("evidence verify: FAIL: last line is not a YANA-EVIDENCE receipt");
        return Ok(EXIT_INVALID);
    }
    let body = format!("{body_part}\n");
    match verify_receipt(&public, &body, receipt_line) {
        Verdict::Authentic { exit, key_id, time, id } => {
            println!("evidence verify: OK: signed by key {key_id}, exit={exit}, time={time}, id={id}");
            println!("  note: this proves origin and integrity, not that the command did what its name implies.");
            Ok(EXIT_AUTHENTIC)
        }
        Verdict::Legacy => {
            eprintln!("evidence verify: LEGACY: v1 receipt (shared-secret HMAC) cannot be verified with a public key; not verified");
            Ok(EXIT_LEGACY)
        }
        Verdict::Invalid(why) => {
            eprintln!("evidence verify: FAIL: {why}");
            Ok(EXIT_INVALID)
        }
    }
}

fn cmd_public_key() -> Result<i32> {
    // Creates the key pair on first use, then reports from the public file only,
    // so nothing printed here is derived from the secret key.
    signing::load_or_create_signer()?;
    let public = signing::read_public_key_file(&signing::public_key_path()?)?;
    print!("{}", signing::public_key_text(&public));
    eprintln!("key id: {}", signing::key_id(&public));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use signing::Signer;

    fn signer() -> Signer {
        // Fixed test key: RFC 8032 test 1 secret.
        let secret: [u8; 32] = signing::from_hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", 32)
            .unwrap()
            .try_into()
            .unwrap();
        signing_test_signer(secret)
    }

    fn signing_test_signer(secret: [u8; 32]) -> Signer {
        // `Signer::from_secret` is private to the module; go through the key store instead.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("signing-key.hex");
        std::fs::write(&path, format!("{}\n", signing::to_hex(&secret))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        signing::load_signer_from(dir.path()).unwrap()
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn fixed_time() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-11T10:20:30Z").unwrap().with_timezone(&Utc)
    }

    const ID: &str = "00112233445566778899aabbccddeeff";

    fn receipt(body: &str, exit: i32) -> String {
        make_receipt(&signer(), exit, body, &argv(&["cargo", "test"]), fixed_time(), ID.to_string()).unwrap()
    }

    #[test]
    fn genuine_round_trips() {
        let body = "3 passed, 0 failed\n";
        let line = receipt(body, 0);
        match verify_receipt(&signer().public_key(), body, &line) {
            Verdict::Authentic { exit, key_id, time, id } => {
                assert_eq!(exit, 0);
                assert_eq!(key_id, signer().key_id());
                assert_eq!(time, "2026-12-11T10:20:30Z");
                assert_eq!(id, ID);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn receipt_line_layout_is_pinned() {
        let line = receipt("ok\n", 7);
        let tokens: Vec<&str> = line.split(' ').collect();
        assert_eq!(tokens.len(), 10);
        assert_eq!(&tokens[..3], ["YANA-EVIDENCE", "v2", "ed25519"]);
        assert_eq!(tokens[4], "7");
        assert_eq!(tokens[7], "2026-12-11T10:20:30Z");
        assert_eq!(tokens[8], ID);
        assert_eq!(tokens[9].len(), 128);
    }

    #[test]
    fn signing_bytes_are_pinned() {
        let fields = ReceiptFields {
            key_id: "k".into(),
            exit: 1,
            output_sha256: "o".into(),
            argv_sha256: "a".into(),
            time: "t".into(),
            id: "i".into(),
        };
        let expected = "YANA-EVIDENCE v2\nversion:1:2\nalgorithm:7:ed25519\nkey_id:1:k\nexit:1:1\noutput_sha256:1:o\nargv_sha256:1:a\ntime:1:t\nid:1:i\n";
        assert_eq!(fields.signing_bytes(), expected.as_bytes());
    }

    #[test]
    fn forged_body_fails() {
        let line = receipt("1 passed, 2 failed\n", 1);
        let verdict = verify_receipt(&signer().public_key(), "3 passed, 0 failed\n", &line);
        assert_eq!(verdict, Verdict::Invalid("output altered: hash mismatch".into()));
    }

    #[test]
    fn wrong_key_fails() {
        let line = receipt("ok\n", 0);
        let other = signing_test_signer([9u8; 32]);
        match verify_receipt(&other.public_key(), "ok\n", &line) {
            Verdict::Invalid(why) => assert!(why.contains("different key"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_forged_receipt_that_claims_the_right_key_id_fails_the_signature() {
        let real = signer();
        let attacker = signing_test_signer([5u8; 32]);
        let body = "ok\n";
        // Attacker builds a receipt that names the real key but signs with its own key.
        let fields = ReceiptFields {
            key_id: real.key_id().to_string(),
            exit: 0,
            output_sha256: sha256_hex(body.as_bytes()),
            argv_sha256: sha256_hex(&canonical_argv(&argv(&["x"]))),
            time: "2026-12-11T10:20:30Z".into(),
            id: ID.into(),
        };
        let sig = attacker.sign_hex(&fields.signing_bytes());
        let line = format!(
            "{TAG_V2} ed25519 {} 0 {} {} {} {} {sig}",
            fields.key_id, fields.output_sha256, fields.argv_sha256, fields.time, fields.id
        );
        match verify_receipt(&real.public_key(), body, &line) {
            Verdict::Invalid(why) => assert!(why.contains("signature invalid"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn swapped_exit_code_fails() {
        let body = "FAIL: 2 tests failed\n";
        let line = receipt(body, 1);
        let mut tokens: Vec<String> = line.split(' ').map(String::from).collect();
        tokens[4] = "0".into();
        let forged = tokens.join(" ");
        assert!(matches!(verify_receipt(&signer().public_key(), body, &forged), Verdict::Invalid(_)));
    }

    #[test]
    fn every_signed_field_is_covered_by_the_signature() {
        let body = "ok\n";
        let line = receipt(body, 0);
        let public = signer().public_key();
        let flip = |text: &str| -> String {
            let mut chars: Vec<char> = text.chars().collect();
            let last = chars.len() - 1;
            chars[last] = if chars[last] == '0' { '1' } else { '0' };
            chars.into_iter().collect()
        };
        // argv hash, time, id: change each, keep the shape valid.
        for index in [6usize, 7, 8] {
            let mut tokens: Vec<String> = line.split(' ').map(String::from).collect();
            tokens[index] = flip(&tokens[index]);
            let verdict = verify_receipt(&public, body, &tokens.join(" "));
            match verdict {
                Verdict::Invalid(why) => assert!(why.contains("signature invalid") || why.contains("RFC 3339"), "field {index}: {why}"),
                other => panic!("field {index}: {other:?}"),
            }
        }
    }

    #[test]
    fn argv_hash_distinguishes_spaces_from_separate_args() {
        let a = make_receipt(&signer(), 0, "x\n", &argv(&["a b"]), fixed_time(), ID.into()).unwrap();
        let b = make_receipt(&signer(), 0, "x\n", &argv(&["a", "b"]), fixed_time(), ID.into()).unwrap();
        assert_ne!(a.split(' ').nth(6), b.split(' ').nth(6));
    }

    #[test]
    fn fields_with_whitespace_are_rejected_on_both_sides() {
        let mut fields = ReceiptFields {
            key_id: "k".into(),
            exit: 0,
            output_sha256: "o".into(),
            argv_sha256: "a".into(),
            time: "t".into(),
            id: "i".into(),
        };
        assert!(fields.check_tokens().is_ok());
        for bad in ["a b", "a\nb", "a\tb", "a\rb", ""] {
            fields.id = bad.into();
            assert!(fields.check_tokens().is_err(), "accepted {bad:?}");
        }
        // And the signer refuses to emit one.
        assert!(make_receipt(&signer(), 0, "x\n", &argv(&["x"]), fixed_time(), "bad id".into()).is_err());
    }

    #[test]
    fn a_receipt_with_extra_tokens_or_trailing_space_is_malformed() {
        let line = receipt("ok\n", 0);
        for bad in [format!("{line} extra"), format!("{line} "), line.replacen(' ', "  ", 1)] {
            assert!(matches!(verify_receipt(&signer().public_key(), "ok\n", &bad), Verdict::Invalid(_)), "a malformed receipt was accepted");
        }
    }

    #[test]
    fn run_executes_the_signed_argv_without_a_shell() {
        let (exit, body) = run_argv(&argv(&["echo", "a b;echo hacked", "$HOME"]));
        assert_eq!(exit, 0);
        assert_eq!(body, "a b;echo hacked $HOME\n");
        assert_eq!(run_argv(&argv(&["sh", "-c", "echo $((1+1))"])), (0, "2\n".to_string()));
        assert_eq!(run_argv(&[]).0, -1);
        assert_eq!(run_argv(&argv(&["yana-no-such-program"])).0, -1);
    }

    #[test]
    fn a_v1_receipt_is_legacy_not_verified() {
        let v1 = "YANA-EVIDENCE v1 0 aabbccdd eeff0011";
        assert_eq!(verify_receipt(&signer().public_key(), "ok\n", v1), Verdict::Legacy);
    }

    #[test]
    fn non_utc_or_malformed_time_is_refused() {
        let body = "ok\n";
        let line = receipt(body, 0);
        let mut tokens: Vec<String> = line.split(' ').map(String::from).collect();
        tokens[7] = "2026-12-11T10:20:30+07:00".into();
        assert!(matches!(verify_receipt(&signer().public_key(), body, &tokens.join(" ")), Verdict::Invalid(_)));
        tokens[7] = "yesterday".into();
        assert!(matches!(verify_receipt(&signer().public_key(), body, &tokens.join(" ")), Verdict::Invalid(_)));
    }

    #[test]
    fn verify_command_reads_a_receipt_file_and_reports_exit_codes() {
        let dir = tempfile::tempdir().unwrap();
        let public_path = dir.path().join("k.pub");
        std::fs::write(&public_path, signing::public_key_text(&signer().public_key())).unwrap();
        let body = "hello\n";
        let file = dir.path().join("r.txt");

        std::fs::write(&file, format!("{body}{}\n", receipt(body, 0))).unwrap();
        assert_eq!(cmd_verify(&public_path, Some(&file)).unwrap(), EXIT_AUTHENTIC);

        std::fs::write(&file, format!("HELLO\n{}\n", receipt(body, 0))).unwrap();
        assert_eq!(cmd_verify(&public_path, Some(&file)).unwrap(), EXIT_INVALID);

        std::fs::write(&file, format!("{body}YANA-EVIDENCE v1 0 aa bb\n")).unwrap();
        assert_eq!(cmd_verify(&public_path, Some(&file)).unwrap(), EXIT_LEGACY);

        std::fs::write(&file, "no receipt here\nat all\n").unwrap();
        assert_eq!(cmd_verify(&public_path, Some(&file)).unwrap(), EXIT_INVALID);

        let bad_key = dir.path().join("bad.pub");
        std::fs::write(&bad_key, "nothex\n").unwrap();
        assert!(cmd_verify(&bad_key, Some(&file)).is_err());
    }
}
