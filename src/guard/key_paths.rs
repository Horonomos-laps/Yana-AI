//! Detects references to the receipt signing key (see docs/RECEIPT-SIGNING.md).
//!
//! The key lives outside the checkout, in the per-user state directory, so the
//! repo-relative prefix lists in `blast_paths.rs` cannot name it. An agent that
//! can read `signing-key.hex` can forge receipts, so any mention is refused.
//! This is a string-level check inside the hook, not a sandbox: a command that
//! builds the path at run time (a variable, a glob such as `signing-k*`) is not
//! recognised.

use crate::evidence::signing;
use std::path::{Component, Path, PathBuf};

/// Exact names of the key files (signing.rs), plus the prefix of its temp file.
const KEY_FILES: [&str; 2] = ["signing-key.hex", "signing-key.pub"];
const KEY_TEMP_PREFIX: &str = ".signing-key.";
/// Spellings of a command that name a key file or reach it through a glob.
const COMMAND_NEEDLES: [&str; 5] = ["signing-key.hex", "signing-key.pub", "signing-key.*", "signing-key*", KEY_TEMP_PREFIX];
/// Unexpanded spellings of the default state directory (`~`, `$HOME`, XDG).
const STATE_DIR_SPELLINGS: [&str; 2] = ["state/yana-ai", "YANA_STATE_DIR"];

/// Does this path point at a signing-key file or into the state directory?
pub fn signing_key_path_hit(raw: &str) -> bool {
    if is_key_file_name(raw) {
        return true;
    }
    match usable_state_dir() {
        Some(dir) => lexical_fold(Path::new(raw)).starts_with(dir),
        None => false,
    }
}

/// Does a whole shell command name a key file or the state directory? Plain
/// mentions of the word (a commit message, a grep pattern) do not count.
pub fn command_mentions_signing_key(command: &str) -> bool {
    // Case-folded: macOS and Windows file systems ignore case.
    let command = command.to_lowercase();
    let needles = COMMAND_NEEDLES.iter().chain(STATE_DIR_SPELLINGS.iter());
    if needles.into_iter().any(|n| command.contains(&n.to_lowercase())) {
        return true;
    }
    match usable_state_dir() {
        Some(dir) => command.contains(&dir.to_string_lossy().to_lowercase()),
        None => false,
    }
}

/// The state directory, unless it is so short (`/`, `/tmp`) that matching on
/// it would block unrelated commands or paths.
fn usable_state_dir() -> Option<PathBuf> {
    let dir = signing::state_dir().ok()?;
    (dir.components().count() >= MIN_STATE_DIR_COMPONENTS).then_some(dir)
}

/// `/`, `/tmp` and `/home` are too broad to treat as the key's directory.
const MIN_STATE_DIR_COMPONENTS: usize = 3;

fn lexical_fold(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_key_file_name(raw: &str) -> bool {
    Path::new(raw).file_name().is_some_and(|name| {
        let name = name.to_string_lossy().to_lowercase();
        KEY_FILES.iter().any(|k| name == *k) || name.starts_with(KEY_TEMP_PREFIX)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_names_are_recognised_anywhere() {
        assert!(signing_key_path_hit("/home/u/.local/state/yana-ai/signing-key.hex"));
        assert!(signing_key_path_hit("./a/../b/signing-key.pub"));
        assert!(signing_key_path_hit("/x/.signing-key.1.2.tmp"));
        assert!(!signing_key_path_hit("src/evidence/signing.rs"));
        assert!(!signing_key_path_hit(""));
    }

    #[test]
    fn the_state_directory_is_covered() {
        let dir = signing::state_dir().unwrap();
        assert!(signing_key_path_hit(&dir.join("anything").to_string_lossy()));
    }

    #[test]
    fn commands_naming_the_key_are_flagged() {
        assert!(command_mentions_signing_key("cat ~/.local/state/yana-ai/signing-key.hex"));
        assert!(command_mentions_signing_key("cp k.hex x; cat signing-key.*"));
        assert!(command_mentions_signing_key("cat $HOME/.local/state/yana-ai/sig*"));
        assert!(command_mentions_signing_key("cat .signing-key.123.tmp"));
        assert!(command_mentions_signing_key("cat ~/.local/state/yana-ai/Signing-Key.HEX"));
        assert!(command_mentions_signing_key("tar c ~/.local/state/yana-ai"));
        assert!(signing_key_path_hit("/x/Signing-Key.hex"));
        assert!(!command_mentions_signing_key("cargo test --locked"));
    }

    #[test]
    fn plain_mentions_of_the_word_are_not_flagged() {
        for ok in [
            "git commit -m 'fix signing-key rotation'",
            "grep -rn signing-key src/",
            "git log --grep=signing-key",
            "cat docs/signing-key-rotation.md",
        ] {
            assert!(!command_mentions_signing_key(ok), "{ok}");
        }
        assert!(!signing_key_path_hit("docs/signing-key-rotation.md"));
    }

    #[test]
    fn dot_dot_does_not_hide_the_state_directory() {
        let dir = signing::state_dir().unwrap();
        let sneaky = format!("{}/../{}/other", dir.display(), dir.file_name().unwrap().to_string_lossy());
        assert!(signing_key_path_hit(&sneaky));
    }
}
