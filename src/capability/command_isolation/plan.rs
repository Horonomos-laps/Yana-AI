//! What a confined command may reach.

use super::links::{read_only_paths, with_targets};
use crate::os::platform::contract::IsolationPlan;
use std::path::{Path, PathBuf};

/// Places in the person's home that commonly hold credentials or private
/// records. Not every program keeps its secrets in one of these.
const SECRET_PLACES: &[&str] = &[
    ".ssh", ".aws", ".kube", ".gnupg", ".docker", ".azure", ".netrc", ".npmrc", ".pypirc", ".pgpass",
    ".git-credentials", ".config/gh", ".config/gcloud", ".cargo/credentials", ".cargo/credentials.toml",
    ".yana", ".yana-ai", ".claude.json", ".claude/.credentials.json", ".codex/auth.json", ".vault-token",
    ".m2/settings.xml", ".gem/credentials", ".terraform.d", ".bash_history", ".zsh_history",
    "Library/Keychains", "Library/Cookies", "Library/Application Support/Google",
    "Library/Application Support/Firefox",
];

/// Names that something outside the confinement later runs or obeys. They stay
/// read-only at any depth, in either letter case (the usual macOS disk ignores it).
const PROTECTED_PATTERNS: &[&str] = &[
    // No repository can be made or moved, and none can have its behaviour changed.
    "/[.][gG][iI][tT]$",
    "/[.][gG][iI][tT]/([hH][oO][oO][kK][sS]|[cC][oO][nN][fF][iI][gG]|[cC][oO][mM][mM][oO][nN][dD][iI][rR]|[iI][nN][fF][oO]|[mM][oO][dD][uU][lL][eE][sS]|[wW][oO][rR][kK][tT][rR][eE][eE][sS])([./]|$)",
    "/[.]([cC][lL][aA][uU][dD][eE]|[cC][oO][dD][eE][xX]|[cC][uU][rR][sS][oO][rR]|[yY][aA][nN][aA]-[aA][iI]|[vV][sS][cC][oO][dD][eE]|[hH][uU][sS][kK][yY]|[mM][cC][pP][.][jJ][sS][oO][nN])(/|$)",
];

/// Names a project folder cannot sit under: the patterns would make all of it read-only.
const PROTECTED_PARENTS: &[&str] = &[".git", ".claude", ".codex", ".cursor", ".yana-ai", ".vscode", ".husky"];

/// Devices ordinary programs write to. Terminals are deliberately not among them.
const WRITABLE_DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/dtracehelper", "/dev/fd"];

pub(super) fn sits_under_a_protected_name(root: &Path) -> bool {
    root.components()
        .any(|part| PROTECTED_PARENTS.iter().any(|name| part.as_os_str().eq_ignore_ascii_case(name)))
}

/// The plan for a command in `root`, with `temporary` as its only scratch space.
/// `root`, `home` and `temporary` are canonical.
pub(super) fn plan_for(root: &Path, home: &Path, temporary: &Path) -> anyhow::Result<IsolationPlan> {
    let mut write_allowed_paths = vec![root.to_path_buf(), temporary.to_path_buf()];
    write_allowed_paths.extend(WRITABLE_DEVICES.iter().map(PathBuf::from));
    // The person's own records, including this setting, whatever else is writable.
    let mut own = vec![home.join(".yana-ai")];
    let mut secrets: Vec<PathBuf> = SECRET_PLACES.iter().map(|place| home.join(place)).collect();
    if let Some(store) = std::env::var_os("YANA_TRUST_DIR").filter(|value| !value.is_empty()) {
        secrets.push(PathBuf::from(&store));
        own.push(PathBuf::from(store));
    }
    let mut write_denied_paths = with_targets(own);
    write_denied_paths.extend(read_only_paths(root)?);
    let read_denied_paths = with_targets(secrets);
    // Moving a folder above a protected place would step around the rules that
    // name it, so none of those folders can be moved.
    let mut write_denied_entries: Vec<PathBuf> = root.ancestors().map(Path::to_path_buf).collect();
    for path in write_denied_paths.iter().chain(&read_denied_paths) {
        write_denied_entries.extend(path.ancestors().skip(1).filter(|above| above.starts_with(root)).map(Path::to_path_buf));
    }
    write_denied_entries.sort();
    write_denied_entries.dedup();
    // Both writable places: what is built or edited in the temporary directory
    // can be moved into the folder.
    let write_denied_patterns = [root, temporary]
        .iter()
        .flat_map(|folder| PROTECTED_PATTERNS.iter().map(|pattern| (folder.to_path_buf(), *pattern)))
        .collect();
    Ok(IsolationPlan {
        deny_network: true,
        write_allowed_paths,
        write_denied_paths,
        write_denied_entries,
        write_denied_patterns,
        read_denied_paths,
        deny_system_reach: true,
    })
}
