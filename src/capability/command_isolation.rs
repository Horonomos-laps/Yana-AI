//! Optional isolation of the commands the agent runs, chosen per folder by the
//! person. Off unless they turn it on, and it covers the folders below. Once on,
//! a command either runs confined or does not run at all.
//!
//! What the confinement does on macOS: no network; writes only in the folder and
//! a temporary directory made for that one command; names that something outside
//! later runs (git hooks and settings, editor and agent configuration) stay
//! read-only in both; common credential places are unreadable; no terminal, and
//! no signalling processes outside; secret-looking environment variables removed.
//!
//! What it is not: a complete barrier. It is a list of denials on top of "allow".
//! Project files a command writes (source, build scripts) may later be run by
//! something that is not confined, including your own git or editor reading a
//! repository layout that has no `.git` name. Credentials kept anywhere else stay
//! readable. For that reason it does not set `COMMANDS_ARE_ISOLATED`: nothing
//! runs unattended because of it.
//!
//! `command::run` and the git calls made through `git` below (reads, and the
//! person's stage, unstage and commit) go through here. MCP and language servers,
//! plugins, `os governor` scripts, `doctor`'s tool version checks and checkpoint
//! git (which has its own hardening) do not. `git` also applies with isolation
//! off: it no longer treats a bare layout as a repository, and on macOS and Linux
//! it never takes git, or a hook's PATH entry, from inside the folder.
//!
//! Known gaps:
//! - Protection follows one direct link. A chain of links, or a `.git` file
//!   pointing at a directory inside the folder, leaves the far end writable.
//! - Inside a protected folder or a credential folder, links are followed only to
//!   a fixed depth and count.
//! - Linked settings under `.git`, `node_modules` or `target` are not searched
//!   for, so a link already there leaves its target writable.
//! - Secret environment variables are guessed from their name and shape.
//! - A different `HOME` reads as isolation off.
//! - Some system services (for example `secd`, `nsurlsessiond`, `cfprefsd`) can
//!   still be looked up.
//! - A confined command that is not found exits with status 71, and Ctrl-C does
//!   not reach it.
//! - Tools that write to `/tmp`, create repositories, or need the network fail; so
//!   does moving a folder that holds a protected entry.
//! - A folder with more than 100,000 entries outside `.git`, `node_modules` and
//!   `target` cannot run confined commands.

use super::error::CapabilityError;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[cfg(all(test, target_os = "macos"))]
mod attack_tests;
mod cli;
mod links;
mod plan;
mod store;
pub(crate) use cli::*;

/// A name holding one of these anywhere marks a secret.
const SECRET_PARTS: &[&str] = &["TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL", "APIKEY"];

/// These mark one only as a whole word of the name, so `AUTHOR` and `KEYBOARD` stay.
const SECRET_WORDS: &[&str] = &["KEY", "KEYS", "PAT", "AUTH", "DSN"];

/// Whether an environment variable looks like it carries a secret. A guess by
/// name and shape: a secret under an ordinary name is not recognised.
fn is_secret(name: &str, value: &str) -> bool {
    let upper = name.to_uppercase();
    let mut words = upper.split('_');
    // `MYSQL_PWD` is a password; `PWD` and `OLDPWD` are the working folder.
    let password_word = upper.contains('_') && upper.split('_').any(|word| word == "PWD");
    let url_with_password = value
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@') && authority.contains(':'));
    SECRET_PARTS.iter().any(|part| upper.contains(part))
        || words.any(|word| SECRET_WORDS.contains(&word))
        || password_word
        || url_with_password
}

/// Git for Yana's own reads of a folder. Its settings cannot name a file
/// watcher to start, a bare layout is not taken for a repository, and in a
/// confined folder it runs confined, so whatever the folder makes git run stays
/// inside.
pub(crate) fn git(folder: &Path, args: &[&str]) -> std::io::Result<Output> {
    git_with_path(folder, args, &std::env::var_os("PATH").unwrap_or_default())
}

/// The git to run and the PATH it inherits, neither taken from inside `folder`:
/// a file there named `git`, reached through a relative PATH entry, must not run.
fn trusted_git(folder: &Path, path: &std::ffi::OsStr) -> std::io::Result<(String, std::ffi::OsString)> {
    #[cfg(unix)]
    {
        super::command::outside_the_folder("git", folder, path).map_err(|error| std::io::Error::other(error.to_string()))
    }
    // Windows looks a bare name up in PATH, never in the child's folder.
    #[cfg(not(unix))]
    {
        let _ = folder;
        Ok(("git".to_string(), path.to_os_string()))
    }
}

fn git_with_path(folder: &Path, args: &[&str], path: &std::ffi::OsStr) -> std::io::Result<Output> {
    let folder = folder.canonicalize()?;
    let (program, path) = trusted_git(&folder, path)?;
    let mut argv = vec![program];
    argv.extend(["-c", "core.fsmonitor=false", "-c", "safe.bareRepository=explicit"].map(String::from));
    argv.extend(args.iter().map(|arg| arg.to_string()));
    let prepared = prepare(&folder, argv).map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut command = Command::new(&prepared.argv[0]);
    command.args(&prepared.argv[1..]).current_dir(&folder).stdin(std::process::Stdio::null()).env("PATH", path);
    prepared.apply(&mut command);
    command.output()
}

/// A directory made for one confined command and removed after it.
#[derive(Debug)]
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let base = std::env::temp_dir().canonicalize().context("cannot resolve the temporary directory")?;
        let path = base.join(format!("yana-isolated-{}", uuid::Uuid::new_v4()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path).with_context(|| format!("cannot create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("[isolation] could not remove {}: {error}", self.0.display());
        }
    }
}

/// What to run, and the changes a confined command needs. Keep it until the
/// command has finished.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub argv: Vec<String>,
    scratch: Option<Scratch>,
}

impl Prepared {
    pub(crate) fn apply(&self, command: &mut Command) {
        let Some(scratch) = &self.scratch else { return };
        command.env("TMPDIR", &scratch.0);
        for (name, value) in std::env::vars_os() {
            if is_secret(&name.to_string_lossy(), &value.to_string_lossy()) {
                command.env_remove(&name);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setsid` is async-signal-safe and touches no memory. A new
            // session has no controlling terminal for the command to type into.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
    }
}

fn refused(error: anyhow::Error) -> CapabilityError {
    CapabilityError::SpawnFailed {
        detail: format!("isolation applies to this folder and the command was not run: {error:#}"),
    }
}

/// The folder whose confinement covers `root`, if any. Only macOS can turn it
/// on, so elsewhere nothing is looked up.
fn covering_folder(root: &Path) -> Result<Option<PathBuf>> {
    if cfg!(target_os = "macos") {
        store::confined_folder(root)
    } else {
        Ok(None)
    }
}

/// Whether commands in `root` (canonical) run confined. Unknown counts as yes.
pub(crate) fn is_enabled(root: &Path) -> bool {
    !matches!(covering_folder(root), Ok(None))
}

/// `argv` as it should be run in `root` (canonical): unchanged, or confined.
pub(crate) fn prepare(root: &Path, argv: Vec<String>) -> Result<Prepared, CapabilityError> {
    let Some(folder) = covering_folder(root).map_err(refused)? else {
        return Ok(Prepared { argv, scratch: None });
    };
    let home = project_home(&folder).map_err(refused)?;
    let scratch = Scratch::new().map_err(refused)?;
    let plan = plan::plan_for(&folder, &home, &scratch.0).map_err(refused)?;
    let argv = wrap(&plan, &argv).map_err(refused)?;
    Ok(Prepared { argv, scratch: Some(scratch) })
}

/// Records the person's choice for `root`, outside the folder.
pub(crate) fn set_enabled(root: &Path, enabled: bool, set_by: &str) -> Result<()> {
    let set_by = set_by.trim();
    if set_by.is_empty() || set_by.chars().any(char::is_control) {
        bail!("who changed isolation must be a plain, non-empty name");
    }
    let root = root.canonicalize().context("cannot resolve the folder")?;
    if enabled {
        backend_check()?;
        project_home(&root)?;
    }
    store::write_record(&root, enabled, set_by)
}

/// The person's home, after refusing a folder that confinement cannot work for.
fn project_home(root: &Path) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let home = Path::new(&home).canonicalize().context("cannot resolve HOME")?;
    if root.parent().is_none() || home.starts_with(root) {
        bail!("isolation needs a project folder, not the home folder or one that contains it");
    }
    if plan::sits_under_a_protected_name(root) {
        bail!("this folder sits under a name isolation keeps read-only, such as .claude or .git");
    }
    Ok(home)
}

#[cfg(target_os = "macos")]
fn backend_check() -> Result<()> {
    use crate::os::platform::contract::IsolationBackend;
    if !crate::os::platform::macos::isolation::Backend.is_available().is_supported() {
        bail!("/usr/bin/sandbox-exec is missing, so commands cannot be confined");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn backend_check() -> Result<()> {
    bail!("this system has no isolation backend yet; only macOS does")
}

#[cfg(target_os = "macos")]
fn wrap(plan: &crate::os::platform::contract::IsolationPlan, argv: &[String]) -> Result<Vec<String>> {
    use crate::os::platform::contract::IsolationBackend;
    backend_check()?;
    // A leading dash would be read as an option of sandbox-exec itself.
    if argv.first().is_none_or(|program| program.starts_with('-')) {
        bail!("the program name is empty or starts with '-'");
    }
    crate::os::platform::macos::isolation::Backend.wrap(plan, argv)
}

#[cfg(not(target_os = "macos"))]
fn wrap(_plan: &crate::os::platform::contract::IsolationPlan, _argv: &[String]) -> Result<Vec<String>> {
    bail!("this system has no isolation backend yet; only macOS does")
}

#[cfg(test)]
mod tests;
