//! Where protected names and credential places really lead. The rules match
//! where a file is, not the name used to reach it.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Folder names that something outside the confinement obeys.
pub(super) const PROTECTED_NAMES: &[&str] =
    &[".claude", ".codex", ".cursor", ".yana-ai", ".vscode", ".husky", ".mcp.json"];

/// What in a git directory changes how git behaves.
const GIT_SETTINGS: &[&str] = &["hooks", "config", "config.worktree", "commondir", "info", "modules", "worktrees"];

/// Folders too large to search that editors and agents do not take settings from.
const SKIPPED: &[&str] = &[".git", "node_modules", "target"];

/// Bounds on the searches, so a huge folder cannot stall every command.
const MAX_LINK_DEPTH: usize = 4;
const MAX_LINK_ENTRIES: usize = 512;
const MAX_SEARCHED_ENTRIES: usize = 100_000;

fn is_protected(name: &std::ffi::OsStr) -> bool {
    PROTECTED_NAMES.iter().any(|protected| name.eq_ignore_ascii_case(protected))
}

/// Where a link that leads nowhere yet would end up.
fn destination(link: &Path) -> Option<PathBuf> {
    let target = fs::read_link(link).ok()?;
    let mut whole = if target.is_absolute() { PathBuf::new() } else { link.parent()?.to_path_buf() };
    for part in target.components() {
        match part {
            Component::ParentDir => {
                whole.pop();
            }
            Component::CurDir => {}
            other => whole.push(other),
        }
    }
    // Resolve the part that exists, then put the missing names back.
    let existing = whole.ancestors().find(|part| part.exists())?;
    let missing = whole.strip_prefix(existing).ok()?;
    Some(existing.canonicalize().ok()?.join(missing))
}

fn follow(path: &Path, found: &mut Vec<PathBuf>, depth: usize, budget: &mut usize) {
    let Ok(metadata) = fs::symlink_metadata(path) else { return };
    let real = path.canonicalize().ok().or_else(|| destination(path));
    if let Some(real) = real {
        if real != path && !found.contains(&real) {
            found.push(real);
        }
    }
    if depth == 0 || !metadata.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        follow(&entry.path(), found, depth - 1, budget);
    }
}

/// `paths`, followed by wherever they and the links inside them lead.
pub(super) fn with_targets(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut targets = Vec::new();
    for path in &paths {
        let mut budget = MAX_LINK_ENTRIES;
        follow(path, &mut targets, MAX_LINK_DEPTH, &mut budget);
    }
    let mut all = paths;
    all.extend(targets);
    all
}

/// Protected entries at any depth under `root`, up to a bound.
pub(super) fn protected_entries(root: &Path, mut budget: usize) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut waiting = vec![root.to_path_buf()];
    while let Some(folder) = waiting.pop() {
        let Ok(entries) = fs::read_dir(folder) else { continue };
        for entry in entries.flatten() {
            // A partial search would leave some linked setting writable, and a
            // command could cause one by creating files.
            if budget == 0 {
                anyhow::bail!("the folder is too large to search for every linked setting");
            }
            budget -= 1;
            let name = entry.file_name();
            if is_protected(&name) {
                found.push(entry.path());
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !SKIPPED.iter().any(|skip| name == *skip) {
                waiting.push(entry.path());
            }
        }
    }
    Ok(found)
}

/// Every path under `root` that must stay read-only because of where a protected
/// name is or leads.
pub(super) fn read_only_paths(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut named = protected_entries(root, MAX_SEARCHED_ENTRIES)?;
    // A git directory that is a link keeps its settings under another name.
    let dot_git = root.join(".git");
    let linked = fs::symlink_metadata(&dot_git).is_ok_and(|metadata| metadata.file_type().is_symlink());
    let mut git_directories = vec![dot_git.clone()];
    if linked {
        git_directories.extend(dot_git.canonicalize().ok().or_else(|| destination(&dot_git)));
    }
    for directory in &git_directories {
        named.extend(GIT_SETTINGS.iter().map(|setting| directory.join(setting)));
    }
    named.retain(|path| path.symlink_metadata().is_ok() || (linked && !path.starts_with(&dot_git)));
    Ok(with_targets(named))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_missing_place_still_has_a_destination() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        std::os::unix::fs::symlink("a/../missing/here", root.join("link")).unwrap();
        assert_eq!(destination(&root.join("link")), Some(root.join("missing/here")));
    }

    #[test]
    fn an_empty_folder_has_nothing_to_protect() {
        let folder = tempfile::tempdir().unwrap();
        assert!(read_only_paths(folder.path()).unwrap().is_empty());
    }
}
