//! The person's choice, kept at one fixed place in their home so that no
//! profile or trust-store override can make a confined folder look unconfined.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The record is a few dozen bytes; anything larger is not one.
const MAX_RECORD_BYTES: u64 = 4096;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IsolationRecord {
    enabled: bool,
    set_by: String,
}

fn store_dir() -> Result<PathBuf> {
    #[cfg(test)]
    {
        Ok(crate::capability::config_trust::empty_store_in_test().join("isolation"))
    }
    #[cfg(not(test))]
    {
        let home = std::env::var_os("HOME").filter(|value| !value.is_empty()).context("HOME is not set")?;
        Ok(PathBuf::from(home).join(".yana-ai").join("isolation"))
    }
}

/// `folder` is canonical.
pub(super) fn record_path(folder: &Path) -> Result<PathBuf> {
    let name: String = Sha256::digest(folder.to_string_lossy().as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(store_dir()?.join(format!("{name}.json")))
}

fn read_record(path: &Path) -> Result<Option<IsolationRecord>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    };
    if !metadata.is_file() {
        bail!("the isolation record must be a regular file: {}", path.display());
    }
    let mut text = String::new();
    fs::File::open(path)?.take(MAX_RECORD_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_RECORD_BYTES {
        bail!("the isolation record is too large: {}", path.display());
    }
    serde_json::from_str(&text).map(Some).with_context(|| format!("invalid record {}", path.display()))
}

/// The closest folder, `root` itself or one above it, that the person confined:
/// the narrowest limits that apply. An error means the answer is unknown, and the
/// caller must not run the command.
pub(super) fn confined_folder(root: &Path) -> Result<Option<PathBuf>> {
    for folder in root.ancestors() {
        if read_record(&record_path(folder)?)?.is_some_and(|record| record.enabled) {
            return Ok(Some(folder.to_path_buf()));
        }
    }
    Ok(None)
}

pub(super) fn write_record(folder: &Path, enabled: bool, set_by: &str) -> Result<()> {
    let path = record_path(folder)?;
    let parent = path.parent().context("the isolation record has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    let record = IsolationRecord { enabled, set_by: set_by.to_string() };
    let temporary = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&temporary, serde_json::to_vec_pretty(&record)?)?;
    fs::rename(&temporary, &path).with_context(|| format!("cannot replace {}", path.display()))
}
