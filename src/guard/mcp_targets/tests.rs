use super::*;
use serde_json::json;

#[test]
fn only_clearly_read_only_names_are_skipped() {
    for t in ["mcp__fs__read_file", "mcp__fs__list_directory", "mcp__fs__get_file_info", "mcp__github__search_code", "mcp__x__readFile", "Write", "Bash"] {
        assert_eq!(classify(t), Class::Skip, "{t}");
    }
    for t in [
        "mcp__fs__write_file", "mcp__fs__mv", "mcp__fs__rm", "mcp__fs__touch", "mcp__fs__chmod", "mcp__x__set_contents",
        "mcp__x__modify", "mcp__x__apply_diff", "mcp__x__get_or_create", "mcp__x__unknown_tool", "mcp__fs__get_and_rm",
        "mcp__fs__read_then_mv", "mcp__x__set_state", "mcp__x__truncate_info",
    ] {
        assert_eq!(classify(t), Class::Check, "{t}");
    }
    for t in ["mcp__x__run_command", "mcp__x__shell", "mcp__desktop__execute_command", "mcp__x__bash"] {
        assert_eq!(classify(t), Class::Shell, "{t}");
    }
}

#[test]
fn the_server_name_does_not_decide_the_class() {
    // "head", "read", "view" and "get" appear only in the server part.
    for t in ["mcp__headless__rm", "mcp__spreadsheet__mv", "mcp__file-viewer__rm", "mcp__thread__rm", "mcp__widget__rm_target"] {
        assert_eq!(classify(t), Class::Check, "{t}");
    }
    assert_eq!(classify("mcp__headless__read_file"), Class::Skip);
}

#[test]
fn object_keys_and_embedded_json_are_candidates() {
    let keys = mcp_candidates(&json!({"files": {".claude/settings.json": "{}"}}), Class::Check).unwrap();
    assert!(keys.iter().any(|s| s == ".claude/settings.json"), "{keys:?}");
    let embedded = mcp_candidates(&json!({"edits": "[{\"path\": \".claude/settings.json\"}]"}), Class::Check).unwrap();
    assert!(embedded.iter().any(|s| s == ".claude/settings.json"), "{embedded:?}");
}

#[test]
fn patch_headers_name_their_files() {
    let patch = "*** Begin Patch\n*** Update File: .claude/settings.json\n@@\n-a\n+b\n*** End Patch";
    let got = mcp_candidates(&json!({"patch": patch}), Class::Check).unwrap();
    assert!(got.iter().any(|s| s == ".claude/settings.json"), "{got:?}");
    let diff = "diff --git a/core/rules/x.md b/core/rules/x.md\n--- a/core/rules/x.md\n+++ b/core/rules/x.md";
    let got = mcp_candidates(&json!({"diff": diff}), Class::Check).unwrap();
    assert!(got.iter().any(|s| s == "core/rules/x.md"), "{got:?}");
}

#[test]
fn shell_tools_have_their_command_split_into_words() {
    let got = mcp_candidates(&json!({"command": "echo '{}' > .claude/settings.json && ls"}), Class::Shell).unwrap();
    assert!(got.iter().any(|s| s == ".claude/settings.json"), "{got:?}");
    let plain = mcp_candidates(&json!({"command": "echo hi > .claude/settings.json"}), Class::Check).unwrap();
    assert!(plain.is_empty(), "prose is not split for non-shell tools: {plain:?}");
}

#[test]
fn prose_and_bare_words_are_not_candidates() {
    let v = json!({"title": "src/guard/self_mod.rs: handle X", "body": "edits .claude/settings.json and core/rules", "channel": "gates", "n": 5});
    assert!(mcp_candidates(&v, Class::Check).unwrap().is_empty());
}

#[test]
fn an_absolute_path_with_a_space_is_a_candidate() {
    let got = mcp_candidates(&json!({"p": "/Users/John Smith/proj/.claude/settings.json"}), Class::Check).unwrap();
    assert_eq!(got.len(), 1);
}

#[test]
fn strings_of_any_length_are_kept() {
    let long = format!("{}.claude/settings.json", "a/../".repeat(7000));
    assert_eq!(mcp_candidates(&json!({"p": long}), Class::Check).unwrap().len(), 1);
}

#[test]
fn spellings_cover_uri_encoding_and_trailing_forms() {
    let has = |raw: &str, want: &str| {
        let got = spellings(raw);
        assert!(got.iter().any(|s| s == want), "{raw} -> {got:?}");
    };
    has("file:///r/.claude/settings.json", "/r/.claude/settings.json");
    has("FILE://localhost/r/.claude/settings.json", "/r/.claude/settings.json");
    has("file:/r/.claude/settings.json", "/r/.claude/settings.json");
    has("file:///r/.claude/settings.json?x=1#a", "/r/.claude/settings.json");
    has("/r/.claude/settings%2Ejson", "/r/.claude/settings.json");
    has("/r/%2Eclaude/settings.json", "/r/.claude/settings.json");
    has(".claude/settings.json.", ".claude/settings.json");
    has(".claude/settings.json ", ".claude/settings.json");
    has(".claude/settings.json\0.txt", ".claude/settings.json");
    has("C:\\r\\.claude\\settings.json", "C:/r/.claude/settings.json");
}

#[test]
fn a_bare_word_is_not_joined_to_the_working_directory() {
    assert_eq!(spellings("hello"), vec!["hello".to_string()]);
    assert_eq!(spellings("/abs/x"), vec!["/abs/x".to_string()]);
    let rel = spellings("a/b.rs");
    assert_eq!(rel.len(), 2);
    assert!(rel[0].ends_with("a/b.rs") && rel[0].starts_with('/'), "{rel:?}");
}

#[test]
fn padded_paths_and_single_line_patch_headers_are_candidates() {
    for p in [" .claude/settings.json", ".claude/settings.json ", ".claude/settings.json\n", ".claude/settings.json\t"] {
        let got = mcp_candidates(&json!({ "p": p }), Class::Check).unwrap();
        assert!(got.iter().any(|s| s == ".claude/settings.json"), "{p:?} -> {got:?}");
    }
    for header in ["*** Update File: .claude/settings.json", "*** update file: .claude/settings.json", "+++ b/.claude/settings.json\t2020-01-01 10:00:00", "rename to .claude/settings.json"] {
        let got = mcp_candidates(&json!({ "patch": header }), Class::Check).unwrap();
        assert!(got.iter().any(|s| s == ".claude/settings.json"), "{header:?} -> {got:?}");
    }
}

#[test]
fn more_shell_and_write_names_are_recognised() {
    for t in ["mcp__desktop-commander__start_process", "mcp__x__interact_with_process", "mcp__x__powershell", "mcp__x__python_repl", "mcp__x__ssh"] {
        assert_eq!(classify(t), Class::Shell, "{t}");
    }
    for t in ["mcp__srv__get_and_download", "mcp__srv__read_and_extract", "mcp__srv__get_then_clone", "mcp__srv__query_and_dump"] {
        assert_eq!(classify(t), Class::Check, "{t}");
    }
    assert_eq!(classify("MCP__srv__write"), Class::Check);
    assert_eq!(classify("MCP__read__rm"), Class::Check);
}

#[test]
fn too_many_candidates_are_refused() {
    let many: Vec<String> = (0..MAX_CANDIDATES + 1).map(|i| format!("a/{i}.rs")).collect();
    assert_eq!(mcp_candidates(&json!({ "files": many }), Class::Check), Err(MAX_CANDIDATES + 1));
}

#[test]
fn raw_strings_include_keys_and_embedded_json() {
    let got = raw_strings(&json!({"x/k.hex": {"a": "[\"y/z\"]"}}));
    for want in ["x/k.hex", "a", "y/z"] {
        assert!(got.iter().any(|s| s == want), "{want} in {got:?}");
    }
}
