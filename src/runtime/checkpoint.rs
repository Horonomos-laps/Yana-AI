//! Head checkpoints for the receipt logs.
//!
//! Cutting entries off the END of a signed, chained log leaves a shorter log that is still
//! valid. To catch that, every append records the new head (`seq` and the SHA-256 of the
//! line) in the per-user state directory, which is outside the checkout. The next append
//! and `authority verify` compare the log with it. One file per log, named after the hash
//! of the log's absolute path.
//!
//! Limits: someone who can write the state directory can roll the checkpoint back along
//! with the log, or delete it (a log with no checkpoint is simply pinned by its next
//! append). For protection against that, keep the head that `authority verify` prints
//! somewhere the user account cannot write.

use crate::evidence::signing;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkpoint {
    pub seq: u64,
    pub hash: String,
}

/// What the last line of a log says about itself.
pub(crate) struct TailInfo<'a> {
    pub seq: Option<u64>,
    pub hash: &'a str,
    pub prev_hash: Option<&'a str>,
    /// The line carries a signature by the current key that verifies. Only a signed record
    /// may lead the checkpoint; an unsigned one could have been appended by anyone.
    pub signature_ok: bool,
}

/// The checkpoint's file name comes from the log's absolute path, folded lexically and
/// never resolved through the file system. A key that depended on whether the log's
/// directory exists or is a symlink changed when that symlink was removed, which hid the
/// pinned log (the old checkpoint was simply never looked up).
fn log_key(log: &Path) -> Result<PathBuf> {
    let absolute = if log.is_absolute() { log.to_path_buf() } else { std::env::current_dir()?.join(log) };
    let mut key = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                key.pop();
            }
            Component::CurDir => {}
            other => key.push(other.as_os_str()),
        }
    }
    Ok(key)
}

pub(crate) fn checkpoint_file(log: &Path) -> Result<PathBuf> {
    let name = signing::sha256_hex(log_key(log)?.to_string_lossy().as_bytes());
    Ok(signing::state_dir()?.join("checkpoints").join(format!("{name}.json")))
}

pub(crate) fn read(log: &Path) -> Result<Option<Checkpoint>> {
    let path = checkpoint_file(log)?;
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("checkpoint {} is unreadable", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read checkpoint {}", path.display())),
    }
}

/// Replaces the checkpoint atomically (temporary file, then rename).
pub(crate) fn write(log: &Path, checkpoint: &Checkpoint) -> Result<()> {
    let path = checkpoint_file(log)?;
    let dir = path.parent().context("checkpoint path has no directory")?;
    signing::ensure_dir(dir.parent().unwrap_or(dir))?;
    signing::ensure_dir(dir)?;
    let temp = dir.join(format!(".tmp.{}.{}", std::process::id(), signing::random_id_hex()?));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temp).with_context(|| format!("cannot create {}", temp.display()))?;
    file.write_all(&serde_json::to_vec(checkpoint)?)?;
    file.sync_all()?;
    fs::rename(&temp, &path).with_context(|| format!("cannot install checkpoint {}", path.display()))?;
    sync_dir(dir)
}

/// Makes the rename itself durable: until the directory entry is synced, a crash can bring
/// back the old checkpoint. Windows cannot open a directory this way; it is skipped there.
fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    match fs::File::open(dir).and_then(|d| d.sync_all()) {
        Ok(()) => {}
        // Some file systems (FUSE, virtiofs, bind mounts) refuse fsync on a directory. The
        // rename already happened, so refusing every append over it would only stop the tool.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported) => {}
        Err(e) => return Err(e).with_context(|| format!("cannot sync checkpoint directory {}", dir.display())),
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Refuses an append when the log no longer matches its checkpoint. A log one signed record
/// ahead is fine: it means a process stopped between appending and updating the checkpoint.
pub(crate) fn check_before_append(checkpoint: Option<&Checkpoint>, tail: Option<&TailInfo<'_>>) -> Result<()> {
    let Some(checkpoint) = checkpoint else {
        return Ok(()); // never checkpointed: this append pins the log
    };
    let truncated = || bail!("the log no longer matches its checkpoint (seq {}): it was truncated, rolled back or edited; refusing to append", checkpoint.seq);
    let Some(tail) = tail else { return truncated() };
    match tail.seq {
        Some(seq) if seq == checkpoint.seq && tail.hash == checkpoint.hash => Ok(()),
        Some(seq) if checkpoint.seq.checked_add(1) == Some(seq) && tail.prev_hash == Some(checkpoint.hash.as_str()) && tail.signature_ok => Ok(()),
        _ => truncated(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp(seq: u64, hash: &str) -> Checkpoint {
        Checkpoint { seq, hash: hash.into() }
    }

    #[test]
    fn append_check_accepts_the_matching_tail_and_a_one_record_lead() {
        let tail = |seq, hash, prev| TailInfo { seq: Some(seq), hash, prev_hash: prev, signature_ok: true };
        assert!(check_before_append(None, None).is_ok(), "no checkpoint pins the log");
        assert!(check_before_append(Some(&cp(4, "h4")), Some(&tail(4, "h4", Some("h3")))).is_ok());
        assert!(check_before_append(Some(&cp(4, "h4")), Some(&tail(5, "h5", Some("h4")))).is_ok());
    }

    #[test]
    fn append_check_refuses_truncation_rollback_and_edits() {
        let tail = |seq, hash, prev| TailInfo { seq: Some(seq), hash, prev_hash: prev, signature_ok: true };
        let c = cp(4, "h4");
        assert!(check_before_append(Some(&c), None).is_err(), "empty or missing log");
        assert!(check_before_append(Some(&c), Some(&tail(3, "h3", Some("h2")))).is_err(), "cut tail");
        assert!(check_before_append(Some(&c), Some(&tail(4, "other", Some("h3")))).is_err(), "edited");
        assert!(check_before_append(Some(&c), Some(&tail(6, "h6", Some("h5")))).is_err(), "gap");
        assert!(check_before_append(Some(&c), Some(&tail(5, "h5", Some("x")))).is_err(), "fork");
        let legacy = TailInfo { seq: None, hash: "l", prev_hash: None, signature_ok: true };
        assert!(check_before_append(Some(&c), Some(&legacy)).is_err());
        let unsigned = TailInfo { seq: Some(5), hash: "h5", prev_hash: Some("h4"), signature_ok: false };
        assert!(check_before_append(Some(&c), Some(&unsigned)).is_err(), "an unsigned lead is not accepted");
    }

    #[test]
    fn checkpoints_round_trip_per_log_and_reject_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.jsonl"), dir.path().join("b.jsonl"));
        assert_eq!(read(&a).unwrap(), None);
        write(&a, &cp(1, "x")).unwrap();
        write(&a, &cp(2, "y")).unwrap();
        assert_eq!(read(&a).unwrap(), Some(cp(2, "y")));
        assert_eq!(read(&b).unwrap(), None, "one checkpoint per log");
        let path = checkpoint_file(&a).unwrap();
        fs::write(&path, br#"{"seq":2,"hash":"y","extra":1}"#).unwrap();
        assert!(read(&a).is_err());
    }
}
