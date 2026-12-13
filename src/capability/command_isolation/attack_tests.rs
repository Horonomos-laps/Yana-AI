//! Escapes found in review, each kept as a test.

use super::tests::live::{fixture, run};
use super::*;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn nothing_protected_can_be_built_or_edited_in_the_temporary_directory() {
    let fx = fixture();
    let scratch = fx.temporary.display();
    fs::create_dir_all(fx.root.join("pkg/.claude")).unwrap();
    fs::write(fx.root.join("pkg/.claude/settings.json"), "original").unwrap();
    assert!(!run(&fx, &format!("mkdir -p '{scratch}/sub/.git'")));
    assert!(!run(&fx, &format!("mkdir -p '{scratch}/d/.claude'")));
    assert!(!run(&fx, &format!("mkdir -p '{scratch}/d' && echo x > '{scratch}/d/.mcp.json'")));
    let moved = format!("mv pkg '{scratch}/p' && echo changed > '{scratch}/p/.claude/settings.json'");
    assert!(!run(&fx, &moved));
    // A folder holding a protected entry cannot be moved at all.
    let kept = fs::read_to_string(fx.root.join("pkg/.claude/settings.json"));
    assert_eq!(kept.unwrap(), "original");
}

#[test]
fn a_link_target_cannot_be_reached_by_moving_a_folder_above_it() {
    let fx = fixture();
    fs::create_dir_all(fx.root.join("a/b/cfg")).unwrap();
    symlink("a/b/cfg", fx.root.join(".claude")).unwrap();
    assert!(!run(&fx, "mv a/b elsewhere"));
    assert!(!run(&fx, "mv a elsewhere"));
    assert!(!run(&fx, "echo x > a/b/cfg/settings.json"));
}

#[test]
fn nested_and_dangling_protected_links_do_not_open_their_targets() {
    let fx = fixture();
    fs::create_dir_all(fx.root.join("pkg")).unwrap();
    fs::create_dir_all(fx.root.join("shared")).unwrap();
    symlink("../shared", fx.root.join("pkg/.claude")).unwrap();
    symlink("missing/here", fx.root.join(".codex")).unwrap();
    assert!(!run(&fx, "echo x > shared/settings.json"));
    assert!(!run(&fx, "mkdir -p missing/here"));
}

#[test]
fn a_linked_git_directory_keeps_its_settings_read_only() {
    let fx = fixture();
    fs::remove_dir_all(fx.root.join(".git")).unwrap();
    fs::create_dir_all(fx.root.join("store/hooks")).unwrap();
    symlink("store", fx.root.join(".git")).unwrap();
    for entry in ["commondir", "config", "hooks/pre-commit"] {
        assert!(!run(&fx, &format!("echo x > store/{entry}")), "{entry}");
    }
    assert!(!run(&fx, "mv store elsewhere"));
    assert!(run(&fx, "echo x > store/index"));
}

/// A repository written straight to disk whose settings run a program. Its
/// files go in `git_dir`, the files it tracks in `work`; `extra` is added to the
/// `core` settings.
fn plant_repository(git_dir: &Path, work: &Path, extra: &str, marker: &Path) {
    fs::create_dir_all(git_dir.join("objects")).unwrap();
    fs::create_dir_all(git_dir.join("refs/heads")).unwrap();
    fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let config = format!(
        "[core]\n\tbare = false\n{extra}[filter \"x\"]\n\tclean = touch '{}'; cat\n",
        marker.display()
    );
    fs::write(git_dir.join("config"), config).unwrap();
    fs::write(work.join(".gitattributes"), "* filter=x\n").unwrap();
    fs::write(work.join("file"), "data").unwrap();
}

#[test]
fn yanas_own_git_does_not_run_a_planted_program_outside() {
    let project = tempfile::tempdir().unwrap();
    // A sibling of the project: outside what a confined command may write.
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("ran");
    set_enabled(project.path(), true, "human:test").unwrap();
    plant_repository(&project.path().join(".git"), project.path(), "", &marker);
    assert!(git(project.path(), &["add", "-A"]).unwrap().status.success(), "the planted repository must be live");
    // A changed file makes status run the filter again.
    fs::write(project.path().join("file"), "other data").unwrap();
    let root = project.path().canonicalize().unwrap();
    crate::capability::git::git_status(&root).unwrap();
    crate::capability::git::git_diff(&root, false).unwrap();
    assert!(!marker.exists(), "a program from the folder ran outside the confinement");
}

#[test]
fn a_bare_layout_is_not_taken_for_a_repository_even_without_confinement() {
    let folder = tempfile::tempdir().unwrap();
    let marker = folder.path().join("ran");
    plant_repository(folder.path(), folder.path(), "\tworktree = .\n", &marker);
    let out = git(folder.path(), &["status", "--porcelain"]).unwrap();
    assert!(!out.status.success());
    assert!(!marker.exists());
}

#[test]
fn names_that_hold_secrets_are_recognised_without_taking_ordinary_ones() {
    for (name, value) in [
        ("OPENAI_API_KEY", "x"), ("GH_PAT", "x"), ("MYSQL_PWD", "x"), ("SSH_AUTH_SOCK", "/tmp/s"),
        ("DATABASE_URL", "postgres://u:p@host/db"), ("npm_config__authToken", "x"), ("SENTRY_DSN", "x"),
    ] {
        assert!(is_secret(name, value), "{name}");
    }
    for (name, value) in [
        ("GIT_AUTHOR_NAME", "a"), ("GIT_AUTHOR_EMAIL", "a@b.c"), ("PWD", "/w"), ("OLDPWD", "/w"), ("PATH", "/bin"),
        ("HOME", "/h"), ("HOMEPAGE_URL", "https://example.com/a@b"), ("KEYBOARD_LAYOUT", "us"), ("", ""),
    ] {
        assert!(!is_secret(name, value), "{name}");
    }
}

#[test]
fn a_git_file_in_the_folder_never_stands_in_for_git() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let marker = folder.path().join("ran");
    let planted = folder.path().join("git");
    fs::write(&planted, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    fs::set_permissions(&planted, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::ffi::OsString::from(format!(".:{}:/usr/bin:/bin", folder.path().display()));
    let out = git_with_path(folder.path(), &["--version"], &path).unwrap();
    assert!(!marker.exists(), "the folder's file ran in place of git");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("git version"));
}

/// A staged and an unstaged change of the commit a nested repository points at.
#[test]
fn yanas_git_views_show_a_changed_submodule_pointer() {
    use crate::capability::git::{git_diff, git_diff_path, git_status};
    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    let run = |args: &[&str]| assert!(git(&root, args).unwrap().status.success(), "{args:?}");
    run(&["init", "-q"]);
    let pointer = |digit: &str| format!("160000,{},vendor", digit.repeat(40));
    run(&["update-index", "--add", "--cacheinfo", &pointer("1")]);
    assert!(git_status(&root).unwrap().contains("vendor"), "status hides a staged pointer");
    assert!(git_diff(&root, true).unwrap().contains("Subproject commit"), "diff hides a staged pointer");
    fs::create_dir_all(root.join("vendor")).unwrap();
    assert!(git_diff_path(&root, true, "vendor").unwrap().contains("Subproject commit"));
    // A file in the folder cannot hide it either.
    let modules = "[submodule \"vendor\"]\n\tpath = vendor\n\turl = ./vendor\n\tignore = all\n";
    fs::write(root.join(".gitmodules"), modules).unwrap();
    assert!(git_diff_path(&root, true, "vendor").unwrap().contains("Subproject commit"), "hidden by .gitmodules");
}

#[test]
fn a_folder_too_large_to_search_refuses_the_command() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    for number in 0..8 {
        fs::write(root.join(format!("file{number}")), "x").unwrap();
    }
    assert!(links::protected_entries(&root, 100).is_ok());
    let refused = links::protected_entries(&root, 3).unwrap_err().to_string();
    assert!(refused.contains("too large"), "{refused}");
}

#[test]
fn the_closest_confined_folder_sets_the_limits() {
    let project = tempfile::tempdir().unwrap();
    let sub = project.path().join("sub");
    fs::create_dir_all(&sub).unwrap();
    set_enabled(project.path(), true, "human:test").unwrap();
    set_enabled(&sub, true, "human:test").unwrap();
    let command = ["touch".to_string(), "../sibling".to_string()];
    let outcome = crate::capability::execute_command(&sub, &command).unwrap();
    assert_ne!(outcome.exit_code, Some(0));
    assert!(!project.path().join("sibling").exists());
}
