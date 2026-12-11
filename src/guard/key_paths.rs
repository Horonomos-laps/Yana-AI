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
/// Relative paths, `~`, `$HOME`, `$XDG_STATE_HOME` and Windows separators are
/// resolved first; the comparison ignores case. Symlinks are not followed.
pub fn signing_key_path_hit(raw: &str) -> bool {
    let raw = raw.replace('\\', "/");
    let expanded = expand_env(&raw);
    if is_key_file_name(&raw) || names_state_dir(&raw) || names_state_dir(&expanded.to_string_lossy()) {
        return true;
    }
    let dirs = state_dir_spellings();
    if dirs.is_empty() {
        return false;
    }
    let Some(resolved) = resolve(&raw) else { return true }; // cannot resolve the cwd: refuse
    with_link_target(&resolved).iter().any(|cand| dirs.iter().any(|dir| lowered(cand).starts_with(lowered(dir))))
}

/// `path` as written, plus the same path with every symlink in its existing
/// part followed. A path that goes through a link to the state directory is
/// then caught whichever side of the link the directory was spelled on.
fn with_link_target(path: &Path) -> Vec<PathBuf> {
    let mut all = vec![path.to_path_buf()];
    if let Ok(real) = signing::resolve_existing_prefix(path) {
        if !all.contains(&real) {
            all.push(real);
        }
    }
    all
}

fn lowered(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

/// Expand a leading `~`, `$HOME` or `$XDG_STATE_HOME` the way a shell would.
fn expand_env(raw: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let xdg = std::env::var("XDG_STATE_HOME").unwrap_or_else(|_| format!("{home}/.local/state"));
    for (prefix, value) in [("~", &home), ("${HOME}", &home), ("$HOME", &home), ("${XDG_STATE_HOME}", &xdg), ("$XDG_STATE_HOME", &xdg)] {
        if let Some(rest) = raw.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with('/') {
                return PathBuf::from(format!("{value}{rest}"));
            }
        }
    }
    PathBuf::from(raw)
}

/// Does the string spell the default state directory (`state/yana-ai`) as a
/// whole path segment, or name `YANA_STATE_DIR`? `docs/state/yana-ai-notes.md`
/// does not count.
fn names_state_dir(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    if lower.contains(&STATE_DIR_SPELLINGS[1].to_lowercase()) {
        return true;
    }
    let spelling = STATE_DIR_SPELLINGS[0];
    lower.match_indices(spelling).any(|(i, m)| {
        let before = lower[..i].chars().next_back();
        let after = lower[i + m.len()..].chars().next();
        before.is_none_or(|c| c == '/') && after.is_none_or(|c| c == '/')
    })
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
    state_dir_spellings().iter().any(|dir| command.contains(&dir.to_string_lossy().to_lowercase()))
}

/// Does free text name a key file, literally or through a glob? Unlike
/// `command_mentions_signing_key` this ignores the state directory, so prose
/// that merely mentions it passes.
pub fn command_names_key_file(text: &str) -> bool {
    let text = text.to_lowercase();
    COMMAND_NEEDLES.iter().any(|n| text.contains(&n.to_lowercase()))
}

/// Does a recursive search that starts at `raw` (empty means the current
/// directory) cover the state directory? Grep from a parent directory reads the
/// key without naming it.
pub fn search_root_reaches_key(raw: &str) -> bool {
    let dirs = state_dir_spellings();
    if dirs.is_empty() {
        return false;
    }
    let Some(start) = resolve(raw) else { return true }; // cannot resolve the cwd: refuse
    with_link_target(&start).iter().any(|cand| dirs.iter().any(|dir| lowered(dir).starts_with(lowered(cand))))
}

/// `raw` as an absolute, lexically folded path: Windows separators, `~`, `$HOME`
/// and `$XDG_STATE_HOME` expanded, relative to the current directory. Empty
/// means the current directory. `None` when the current directory is unknown.
fn resolve(raw: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    Some(lexical_fold(&cwd.join(expand_env(&raw.replace('\\', "/")))))
}

/// Receipt logs kept inside the checkout. Agent write tools and shell redirects
/// must not edit them; the checkpoint files sit in the state directory, which
/// `signing_key_path_hit` already covers.
const RECEIPT_LOGS: [&str; 3] = [
    ".yana-ai/authority-receipts.jsonl",
    ".yana-ai/execution-receipts.jsonl",
    ".yana-ai/os/service-spawn-receipts.jsonl",
];

pub fn receipt_log_paths() -> impl Iterator<Item = String> {
    RECEIPT_LOGS.iter().map(|p| (*p).to_string())
}

/// The wiring that makes the guards run. Removing it silently turns them off.
/// `core/scripts` and `core/config` are not listed: agents edit them daily and
/// core-lock detects changes. Writes to `core/hooks`, `core/rules` and
/// `core/gates` are refused by the write-protected list instead.
pub fn live_wiring_paths() -> impl Iterator<Item = String> {
    LIVE_WIRING.iter().map(|p| (*p).to_string())
}

/// `settings.local.json` is read after `settings.json` and can carry `env` and
/// `disableAllHooks`, so it is as dangerous to edit as the main file.
const LIVE_WIRING: [&str; 5] =
    [".claude/settings.json", ".claude/settings.local.json", ".claude/hooks", ".codex/hooks", ".codex/hooks.json"];

/// The state directory, unless it is so short (`/`, `/tmp`) that matching on
/// it would block unrelated commands or paths.
fn usable_state_dir() -> Option<PathBuf> {
    let dir = signing::state_dir().ok()?;
    (dir.components().count() >= MIN_STATE_DIR_COMPONENTS).then_some(dir)
}

/// Every spelling of the state directory an agent could use: the resolved path
/// (symlinks followed) and, when `YANA_STATE_DIR` is a symlink, the override as
/// the user wrote it. Both reach the same checkpoint files.
fn state_dir_spellings() -> Vec<PathBuf> {
    let Some(resolved) = usable_state_dir() else { return Vec::new() };
    let raw = std::env::var(signing::STATE_DIR_ENV).ok();
    with_override_spelling(resolved, raw.as_deref())
}

/// `resolved` plus the override as written, when that is a different path.
fn with_override_spelling(resolved: PathBuf, raw_override: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = with_link_target(&resolved);
    let spelled = raw_override.filter(|v| !v.is_empty()).and_then(resolve);
    if let Some(abs) = spelled {
        if abs.components().count() >= MIN_STATE_DIR_COMPONENTS {
            for spelling in with_link_target(&abs) {
                if !dirs.contains(&spelling) {
                    dirs.push(spelling);
                }
            }
        }
    }
    dirs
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
    use std::fs;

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
    fn a_search_from_above_the_state_directory_reaches_it() {
        let dir = signing::state_dir().unwrap();
        assert!(search_root_reaches_key(&dir.to_string_lossy()));
        assert!(search_root_reaches_key(&dir.parent().unwrap().to_string_lossy()));
        assert!(search_root_reaches_key("/"));
        assert!(!search_root_reaches_key("src"));
        assert!(!search_root_reaches_key(""), "the checkout is not above the state directory");
    }

    #[test]
    fn receipt_logs_are_listed_as_repo_relative_paths() {
        let logs: Vec<String> = receipt_log_paths().collect();
        assert!(logs.contains(&".yana-ai/authority-receipts.jsonl".to_string()));
        assert!(logs.contains(&".yana-ai/execution-receipts.jsonl".to_string()));
        assert!(logs.iter().all(|p| !p.starts_with('/')));
    }

    #[test]
    fn dot_dot_does_not_hide_the_state_directory() {
        let dir = signing::state_dir().unwrap();
        let sneaky = format!("{}/../{}/other", dir.display(), dir.file_name().unwrap().to_string_lossy());
        assert!(signing_key_path_hit(&sneaky));
    }

    #[test]
    fn relative_tilde_and_env_spellings_of_the_state_directory_are_covered() {
        let dir = signing::state_dir().unwrap();
        let home = std::env::var("HOME").unwrap_or_default();
        let rel = dir.to_string_lossy().trim_start_matches('/').to_string();
        for raw in [
            "~/.local/state/yana-ai/checkpoints/a.json".to_string(),
            "$HOME/.local/state/yana-ai/checkpoints/a.json".to_string(),
            "${HOME}/.local/state/yana-ai/checkpoints/a.json".to_string(),
            "$XDG_STATE_HOME/yana-ai/checkpoints/a.json".to_string(),
            format!("{}/../{}/checkpoints/a.json", "../".repeat(40).trim_end_matches('/'), rel),
            dir.join("Checkpoints").to_string_lossy().to_uppercase(),
            "x/state/yana-ai".to_string(),
            "C:\\Users\\u\\state\\yana-ai\\signing-key.hex".to_string(),
        ] {
            assert!(signing_key_path_hit(&raw), "{raw} (HOME={home})");
        }
        for ok in ["docs/state/yana-ai-notes.md", "src/state/yana-aid", "state/other/yana-ai.md"] {
            assert!(!signing_key_path_hit(ok), "{ok}");
        }
    }

    #[test]
    fn a_symlinked_state_dir_override_is_covered_under_both_spellings() {
        let dirs = with_override_spelling(PathBuf::from("/data/real/yana"), Some("/home/u/link/yana"));
        assert_eq!(dirs, vec![PathBuf::from("/data/real/yana"), PathBuf::from("/home/u/link/yana")]);
        let same = with_override_spelling(PathBuf::from("/data/real/yana"), Some("/data/real/yana"));
        assert_eq!(same.len(), 1, "no duplicate when the override is not a link");
        assert_eq!(with_override_spelling(PathBuf::from("/data/real/yana"), None).len(), 1);
        assert_eq!(with_override_spelling(PathBuf::from("/data/real/yana"), Some("/")).len(), 1, "too broad to match on");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_symlink_to_the_state_dir_is_followed() {
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real").join("state");
        fs::create_dir_all(&real).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(base.path().join("real"), &link).unwrap();
        let via_link = link.join("state").join("checkpoints").join("a.json");
        let canonical = fs::canonicalize(&real).unwrap();
        let spellings = with_override_spelling(canonical.clone(), None);
        let followed = with_link_target(&via_link);
        assert!(followed.iter().any(|c| spellings.iter().any(|d| c.starts_with(d))), "{followed:?} vs {spellings:?}");
        // And the other way: the directory spelled through the link, the path spelled directly.
        let spelled = with_override_spelling(link.join("state"), None);
        let direct = canonical.join("checkpoints");
        assert!(with_link_target(&direct).iter().any(|c| spelled.iter().any(|d| c.starts_with(d))), "{spelled:?}");
    }

    #[test]
    fn a_search_root_is_resolved_like_a_path() {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        assert_eq!(resolve("~"), Some(home.clone()));
        assert_eq!(resolve("$HOME/.local"), Some(home.join(".local")));
        assert_eq!(resolve("${HOME}"), Some(home.clone()));
        assert_eq!(resolve("~\\.local"), Some(home.join(".local")));
        assert_eq!(resolve(""), std::env::current_dir().ok());
    }
}
