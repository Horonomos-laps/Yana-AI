use super::*;
#[cfg(target_os = "macos")]
use std::fs;

#[test]
fn nothing_chosen_means_off() {
    let root = tempfile::tempdir().unwrap();
    assert!(!is_enabled(root.path()));
}

#[cfg(target_os = "macos")]
#[test]
fn a_record_that_cannot_be_understood_means_on() {
    let root = tempfile::tempdir().unwrap();
    let path = store::record_path(root.path()).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for broken in ["", "not json", "{\"enabled\":false}", &"x".repeat(65_536)] {
        fs::write(&path, broken).unwrap();
        assert!(is_enabled(root.path()), "{:.20}", broken);
    }
}

#[test]
fn who_changed_it_must_be_a_plain_name() {
    let root = tempfile::tempdir().unwrap();
    for bad in ["", "  ", "a\nb", "a\0b"] {
        assert!(set_enabled(root.path(), false, bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_folder_under_a_protected_name_cannot_be_confined() {
    for folder in ["/w/.claude/worktrees/p", "/w/.GIT/p", "/w/.vscode"] {
        assert!(plan::sits_under_a_protected_name(Path::new(folder)), "{folder}");
    }
    assert!(!plan::sits_under_a_protected_name(Path::new("/w/claude/git/p")));
}

#[cfg(target_os = "macos")]
pub(super) mod live {
    use super::*;
    use std::fs;
    use crate::capability::execute_command;
    use plan::plan_for;

    pub(in super::super) struct Fixture {
        _base: tempfile::TempDir,
        pub(in super::super) root: PathBuf,
        home: PathBuf,
        outside: PathBuf,
        pub(in super::super) temporary: PathBuf,
    }

    /// A project, a home with a key in it, and a place that is neither.
    pub(in super::super) fn fixture() -> Fixture {
        let base = tempfile::tempdir().unwrap();
        let at = |name: &str| {
            let path = base.path().canonicalize().unwrap().join(name);
            fs::create_dir_all(&path).unwrap();
            path
        };
        let (root, home, outside, temporary) = (at("project"), at("home"), at("outside"), at("tmp"));
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/id_ed25519"), "not-a-real-key").unwrap();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();
        Fixture { _base: base, root, home, outside, temporary }
    }

    pub(in super::super) fn run(fx: &Fixture, script: &str) -> bool {
        let argv = ["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
        let plan = plan_for(&fx.root, &fx.home, &fx.temporary).unwrap();
        let wrapped = wrap(&plan, &argv).unwrap();
        Command::new(&wrapped[0]).args(&wrapped[1..]).current_dir(&fx.root).output().unwrap().status.success()
    }

    #[test]
    fn the_project_and_the_temporary_directory_stay_writable() {
        let fx = fixture();
        assert!(run(&fx, "echo x > made && cat made > /dev/null"));
        assert!(run(&fx, &format!("echo x > '{}/t'", fx.temporary.display())));
    }

    #[test]
    fn writing_outside_the_project_is_refused() {
        let fx = fixture();
        assert!(!run(&fx, &format!("echo x > '{}/escaped'", fx.outside.display())));
        assert!(!fx.outside.join("escaped").exists());
        assert!(!run(&fx, &format!("ln -s '{}' out && echo x > out/linked", fx.outside.display())));
        assert!(!fx.outside.join("linked").exists());
    }

    #[test]
    fn a_credential_cannot_be_read_even_through_a_link() {
        let fx = fixture();
        let key = fx.home.join(".ssh/id_ed25519");
        assert!(!run(&fx, &format!("cat '{}'", key.display())));
        assert!(!run(&fx, &format!("ln -s '{}' k && cat k", key.display())));
    }

    #[test]
    fn renaming_the_project_or_its_parent_is_refused() {
        let fx = fixture();
        let moved = fx.temporary.join("moved");
        assert!(!run(&fx, &format!("mv '{}' '{}'", fx.root.display(), moved.display())));
        assert!(fx.root.is_dir());
        let parent = fx.root.parent().unwrap();
        let aside = parent.with_extension("aside");
        assert!(!run(&fx, &format!("mv '{}' '{}'", parent.display(), aside.display())));
        assert!(parent.is_dir());
    }

    #[test]
    fn git_cannot_be_redirected_and_nested_repositories_cannot_be_made() {
        let fx = fixture();
        for entry in ["commondir", "config.worktree", "info", "modules", "worktrees", "CONFIG", "Hooks/x"] {
            assert!(!run(&fx, &format!("mkdir -p .git/{entry} || echo x > .git/{entry}")), "{entry}");
        }
        assert!(!run(&fx, "mkdir -p sub/.git"));
        assert!(!run(&fx, "mkdir -p sub/.GIT"));
        for planted in ["sub/.claude", "a/b/.codex", ".Cursor", ".vscode", ".husky"] {
            assert!(!run(&fx, &format!("mkdir -p {planted}")), "{planted}");
        }
        assert!(!run(&fx, "echo x > .mcp.json"));
        assert!(run(&fx, "mkdir -p src/git .github && echo x > .gitignore && echo x > src/claude.rs"));
    }

    #[test]
    fn a_protected_entry_that_is_a_link_cannot_be_written_through_its_target() {
        let fx = fixture();
        fs::create_dir_all(fx.root.join("cfg")).unwrap();
        std::os::unix::fs::symlink("cfg", fx.root.join(".claude")).unwrap();
        assert!(!run(&fx, "echo x > cfg/settings.json"));
        assert!(!run(&fx, "mv cfg other"));
    }

    #[test]
    fn a_link_inside_a_credential_folder_does_not_leave_its_target_readable() {
        let fx = fixture();
        let target = fx.outside.join("real-key");
        fs::write(&target, "secret").unwrap();
        std::os::unix::fs::symlink(&target, fx.home.join(".ssh/linked")).unwrap();
        assert!(!run(&fx, &format!("cat '{}'", target.display())));
    }

    #[test]
    fn the_terminal_and_other_processes_are_out_of_reach() {
        let fx = fixture();
        let plan = plan_for(&fx.root, &fx.home, &fx.temporary).unwrap();
        assert!(!plan.write_allowed_paths.contains(&PathBuf::from("/dev/tty")));
        assert!(!run(&fx, &format!("kill -0 {}", std::process::id())));
        assert!(run(&fx, "sleep 5 & kill $!"));
        assert!(!run(&fx, "defaults write dev.yana.isolation-probe k v"));
    }

    #[test]
    fn a_folder_inside_a_confined_one_is_confined_too() {
        let project = tempfile::tempdir().unwrap();
        let sub = project.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        set_enabled(project.path(), true, "human:test").unwrap();
        assert!(is_enabled(&sub.canonicalize().unwrap()));
        let made = execute_command(&sub, &["mkdir".into(), ".claude".into()]).unwrap();
        assert_ne!(made.exit_code, Some(0));
    }

    #[test]
    fn a_confined_command_gets_a_temporary_directory_of_its_own_and_no_secrets() {
        let project = tempfile::tempdir().unwrap();
        set_enabled(project.path(), true, "human:test").unwrap();
        std::env::set_var("YANA_PROBE_API_KEY", "not-a-real-key");
        let outcome = execute_command(project.path(), &["env".into()]).unwrap();
        assert!(!outcome.stdout.contains("YANA_PROBE_API_KEY"));
        assert!(outcome.stdout.contains("yana-isolated-"));
        let shared = std::env::temp_dir().join(format!("yana-shared-{}", std::process::id()));
        let touch = execute_command(project.path(), &["touch".into(), shared.display().to_string()]).unwrap();
        assert_ne!(touch.exit_code, Some(0));
    }

    #[test]
    fn a_hard_link_does_not_open_what_is_outside() {
        let fx = fixture();
        let key = fx.home.join(".ssh/id_ed25519");
        let other = fx.outside.join("file");
        fs::write(&other, "original").unwrap();
        assert!(!run(&fx, &format!("ln '{}' k && cat k", key.display())));
        let _ = run(&fx, &format!("ln '{}' h && echo changed > h", other.display()));
        assert_eq!(fs::read_to_string(&other).unwrap(), "original");
    }

    #[test]
    fn what_runs_later_outside_cannot_be_planted() {
        let fx = fixture();
        assert!(!run(&fx, "echo x > .git/hooks/pre-commit"));
        assert!(!run(&fx, "mv .git aside"));
        assert!(!run(&fx, "mkdir .claude"));
        assert!(!fx.root.join(".git/hooks/pre-commit").exists());
    }

    #[test]
    fn the_network_is_refused() {
        let fx = fixture();
        // A listener on this machine, so the test needs no outside network.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connect = format!("/usr/bin/nc -z -w 2 127.0.0.1 {port}");
        assert!(Command::new("/bin/sh").args(["-c", &connect]).status().unwrap().success());
        assert!(!run(&fx, &connect));
    }

    #[test]
    fn a_program_name_that_looks_like_an_option_is_refused() {
        let fx = fixture();
        let plan = plan_for(&fx.root, &fx.home, &fx.temporary).unwrap();
        assert!(wrap(&plan, &["-n".to_string()]).is_err());
        assert!(wrap(&plan, &[]).is_err());
    }

    #[test]
    fn an_approved_command_is_confined_only_once_the_person_turns_it_on() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let argv = |name: &str| vec!["mkdir".to_string(), name.to_string()];
        assert_eq!(execute_command(root, &argv(".codex")).unwrap().exit_code, Some(0));

        set_enabled(root, true, "human:test").unwrap();
        assert_ne!(execute_command(root, &argv(".claude")).unwrap().exit_code, Some(0));
        assert_eq!(execute_command(root, &argv("ordinary")).unwrap().exit_code, Some(0));
        assert!(!root.join(".claude").exists());

        set_enabled(root, false, "human:test").unwrap();
        assert_eq!(execute_command(root, &argv(".claude")).unwrap().exit_code, Some(0));
    }

    #[test]
    fn the_home_folder_cannot_be_turned_on() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(project_home(&home.canonicalize().unwrap()).is_err());
        assert!(project_home(Path::new("/")).is_err());
    }
}
