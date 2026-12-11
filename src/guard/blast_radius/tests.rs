use super::*;

fn targets(cmd: &str) -> Vec<String> {
    let toks = shell_words::split(cmd).unwrap();
    extract_write_targets(&toks, cmd)
}

#[test]
fn detects_find_delete_that_regex_guard_misses() {
    // The whole point: no `rm -rf` here, but it's a mass delete.
    assert_eq!(targets("find . -delete"), vec!["."]);
    assert_eq!(targets("find ./build -exec rm {} +"), vec!["./build"]);
}

#[test]
fn detects_redirection_truncate() {
    assert_eq!(targets("echo x > important.db"), vec!["important.db"]);
    assert_eq!(targets("cat a >> log.txt"), vec!["log.txt"]);
}

#[test]
fn ignores_read_only_commands() {
    assert!(targets("grep -r foo .").is_empty());
    assert!(targets("cat ./big.log").is_empty());
    assert!(targets("ls -la /etc").is_empty());
}

#[test]
fn rm_collects_every_path_operand() {
    assert_eq!(targets("rm a b c"), vec!["a", "b", "c"]);
    assert_eq!(targets("rm -rf build"), vec!["build"]); // flags dropped
}

#[test]
fn receipt_logs_are_protected_from_bulk_writes() {
    let prefixes = protected_prefixes();
    for log in crate::guard::key_paths::receipt_log_paths() {
        assert!(prefixes.contains(&log), "{log} is not write-protected");
    }
}

#[test]
fn the_live_hook_wiring_is_protected_from_bulk_writes() {
    let prefixes = protected_prefixes();
    assert!(crate::guard::key_paths::live_wiring_paths().count() >= 4);
    for path in crate::guard::key_paths::live_wiring_paths() {
        assert!(prefixes.contains(&path), "{path} is not write-protected");
    }
}
