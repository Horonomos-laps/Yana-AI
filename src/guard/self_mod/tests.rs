use super::*;

fn make_payload(tool: &str, path: &str) -> String {
    serde_json::json!({
        "tool_name": tool,
        "tool_input": { "path": path }
    })
    .to_string()
}

fn run(payload: &str) -> i32 {
    // The real decision, minus stdin and printing.
    if evaluate(payload).is_ok() { 0 } else { 2 }
}

#[test]
fn receipt_logs_in_the_checkout_cannot_be_written() {
    for path in [".yana-ai/authority-receipts.jsonl", ".yana-ai/execution-receipts.jsonl", ".yana-ai/os/service-spawn-receipts.jsonl"] {
        assert_eq!(run(&make_payload("Write", path)), 2, "{path}");
        assert_eq!(run(&make_payload("Edit", path)), 2, "{path}");
    }
    assert_eq!(run(&make_payload("Write", ".yana-ai/notes.md")), 0);
    assert_eq!(run(&make_payload("Read", ".yana-ai/authority-receipts.jsonl")), 0, "reading the log stays allowed");
}

#[test]
fn notebook_edit_is_checked_through_notebook_path() {
    let payload = serde_json::json!({ "tool_name": "NotebookEdit", "tool_input": { "notebook_path": "core/rules/x.ipynb" } }).to_string();
    assert_eq!(run(&payload), 2);
}

#[test]
fn a_payload_that_is_not_a_json_object_is_refused() {
    for bad in ["", "garbage", "[]", "null", "42"] {
        assert!(parse_payload(bad).is_none(), "{bad:?}");
    }
    assert!(parse_payload("{}").is_some());
    assert!(parse_payload(r#"{"tool_name":"Read","tool_input":{"file_path":"a"}}"#).is_some());
}

#[test]
fn blocks_rule_edit() {
    assert_eq!(run(&make_payload("Write", "core/rules/00-meta.md")), 2);
}

#[test]
fn blocks_gate_edit() {
    assert_eq!(run(&make_payload("str_replace_editor", "gates/truth_gate.md")), 2);
}

#[test]
fn blocks_hook_registry_edit() {
    assert_eq!(
        run(&make_payload("Edit", ".claude-plugin/hooks/hooks.json")),
        2
    );
}

#[test]
fn blocks_guard_source_edit() {
    assert_eq!(
        run(&make_payload("write_file", "src/guard/blast_radius.rs")),
        2
    );
}

#[test]
fn allows_normal_source_file() {
    assert_eq!(run(&make_payload("Write", "src/main.rs")), 0);
}

#[test]
fn allows_docs_edit() {
    assert_eq!(run(&make_payload("Edit", "docs/README.md")), 0);
}

#[test]
fn read_tool_always_passes() {
    assert_eq!(run(&make_payload("Read", "core/rules/00-meta.md")), 0);
}

#[test]
fn blocks_absolute_path_to_rules() {
    let _env = super::super::blast_paths::env_test_guard();
    std::env::set_var("YANA_REPO_ROOT", "/workspaces/Yana-AI");
    let result = run(&make_payload(
        "Write",
        "/workspaces/Yana-AI/core/rules/00-meta.md",
    ));
    std::env::remove_var("YANA_REPO_ROOT");
    assert_eq!(result, 2);
}

#[test]
fn the_live_hook_wiring_cannot_be_written_but_core_and_scripts_can_be_edited() {
    for path in [".claude/settings.json", ".claude/hooks/guard-self-mod.sh", ".codex/hooks/guard-self-mod.sh", ".codex/hooks.json"] {
        assert_eq!(run(&make_payload("Write", path)), 2, "{path}");
        assert_eq!(run(&make_payload("Edit", path)), 2, "{path}");
    }
    assert_eq!(run(&make_payload("Read", ".claude/settings.json")), 0, "reading the wiring stays allowed");
    for path in ["core/scripts/update-core-lock.sh", "core/config/core-lock.json"] {
        assert_eq!(run(&make_payload("Write", path)), 0, "{path} is not part of the live wiring");
    }
}

#[test]
fn a_stray_field_of_the_wrong_type_does_not_switch_the_key_check_off() {
    let key = "/home/u/.local/state/yana-ai/signing-key.hex";
    for payload in [
        serde_json::json!({"tool_name":"mcp__x__read","tool_input":{"path":["a"],"src":key}}),
        serde_json::json!({"tool_name":"mcp__x__read","tool_input":{"path":5,"src":key}}),
        serde_json::json!({"tool_name":"Read","tool_input":{"file_path":key,"path":1}}),
        serde_json::json!({"tool_name":"Write","tool_input":{"file_path":"core/rules/x.md","path":{"a":1}}}),
        serde_json::json!({"tool_name":"Write","tool_input":{"path":["core/rules/x.md"]}}),
        serde_json::json!({"tool_name":["Read"],"tool_input":{"file_path":key}}),
        serde_json::json!({"tool_name":"Read","tool_input":"signing-key.hex"}),
        serde_json::json!({"tool_input":{"file_path":key}}),
    ] {
        assert_eq!(run(&payload.to_string()), 2, "{payload}");
    }
}

#[test]
fn protected_paths_match_regardless_of_case() {
    for path in [".yana-ai/Authority-Receipts.jsonl", ".Claude/Settings.json", "CORE/Rules/x.md"] {
        assert_eq!(run(&make_payload("Write", path)), 2, "{path}");
    }
}

#[test]
fn an_unrelated_tool_with_a_structured_path_argument_is_not_refused() {
    assert_eq!(run(&serde_json::json!({"tool_name":"mcp__x__tool","tool_input":{"path":5}}).to_string()), 0);
    assert_eq!(run(&serde_json::json!({"tool_name":"mcp__x__tool","tool_input":{"path":{"a":1},"n":"src/a.rs"}}).to_string()), 0);
}

#[test]
fn mcp_file_servers_cannot_write_the_safety_surface() {
    let cases = [
        ("mcp__filesystem__write_file", serde_json::json!({ "path": ".claude/settings.json", "content": "{}" })),
        ("mcp__fs__edit_file", serde_json::json!({ "path": "core/rules/00-meta-rule-enforcer.md", "edits": [] })),
        ("mcp__filesystem__move_file", serde_json::json!({ "source": "/tmp/x", "destination": ".claude/settings.json" })),
        ("mcp__x__apply_patch", serde_json::json!({ "files": [{ "target": ".codex/hooks/guard-self-mod.sh" }] })),
    ];
    for (tool, input) in cases {
        let payload = serde_json::json!({ "tool_name": tool, "tool_input": input }).to_string();
        assert_eq!(run(&payload), 2, "{tool}");
    }
    for (tool, input) in [
        ("mcp__filesystem__write_file", serde_json::json!({ "path": "src/main.rs", "content": "fn main() {}" })),
        ("mcp__filesystem__read_file", serde_json::json!({ "path": ".claude/settings.json" })),
        ("mcp__github__create_pull_request", serde_json::json!({ "body": "edits .claude/settings.json and core/rules" })),
    ] {
        let payload = serde_json::json!({ "tool_name": tool, "tool_input": input }).to_string();
        assert_eq!(run(&payload), 0, "{tool}");
    }
}

#[test]
fn the_local_settings_file_is_live_wiring_too() {
    assert_eq!(run(&make_payload("Write", ".claude/settings.local.json")), 2);
}

#[test]
fn a_wrong_typed_path_field_alone_is_refused_for_file_tools() {
    for payload in [
        serde_json::json!({ "tool_name": "Write", "tool_input": { "file_path": 5 } }),
        serde_json::json!({ "tool_name": "Read", "tool_input": { "path": 5 } }),
        serde_json::json!({ "tool_name": "Edit", "tool_input": { "file_path": { "a": 1 } } }),
    ] {
        assert_eq!(run(&payload.to_string()), 2, "{payload}");
    }
}

fn mcp(tool: &str, input: serde_json::Value) -> i32 {
    run(&serde_json::json!({ "tool_name": tool, "tool_input": input }).to_string())
}

#[test]
fn an_mcp_path_with_a_space_in_the_project_root_is_still_checked() {
    let _env = super::super::blast_paths::env_test_guard();
    std::env::set_var("YANA_REPO_ROOT", "/Users/John Smith/proj");
    let spaced = mcp("mcp__filesystem__write_file", serde_json::json!({ "path": "/Users/John Smith/proj/.claude/settings.json" }));
    let fine = mcp("mcp__filesystem__write_file", serde_json::json!({ "path": "/Users/John Smith/proj/src/main.rs" }));
    std::env::remove_var("YANA_REPO_ROOT");
    assert_eq!(spaced, 2);
    assert_eq!(fine, 0);
}

#[test]
fn a_very_long_dotdot_path_and_a_file_uri_are_still_checked() {
    let _env = super::super::blast_paths::env_test_guard();
    let long = format!("{}.claude/settings.json", "a/../".repeat(300));
    assert_eq!(mcp("mcp__filesystem__write_file", serde_json::json!({ "path": long })), 2);
    std::env::set_var("YANA_REPO_ROOT", "/work/repo");
    let uri = mcp("mcp__filesystem__write_file", serde_json::json!({ "uri": "file:///work/repo/.claude/settings.json" }));
    let back = mcp("mcp__filesystem__write_file", serde_json::json!({ "path": "\\work\\repo\\.claude\\settings.local.json" }));
    std::env::remove_var("YANA_REPO_ROOT");
    assert_eq!(uri, 2);
    assert_eq!(back, 2, "backslash separators are read as slashes");
}

#[test]
fn mcp_tools_without_a_write_word_in_the_name_are_still_checked() {
    for tool in ["mcp__fs__mv", "mcp__fs__rm", "mcp__fs__touch", "mcp__fs__chmod", "mcp__fs__set_contents", "mcp__x__modify"] {
        assert_eq!(mcp(tool, serde_json::json!({ "path": ".claude/settings.json" })), 2, "{tool}");
    }
    assert_eq!(mcp("mcp__fs__get_file_info", serde_json::json!({ "path": ".claude/settings.json" })), 0, "read-only names stay allowed");
}

#[test]
fn a_relative_target_is_also_read_against_the_hook_cwd() {
    let cwd = std::env::current_dir().unwrap();
    let forms = spellings("hooks/guard-self-mod.sh");
    assert!(forms.iter().any(|s| *s == cwd.join("hooks/guard-self-mod.sh").to_string_lossy()), "{forms:?}");
    let _env = super::super::blast_paths::env_test_guard();
    let parent = cwd.parent().unwrap();
    std::env::set_var("YANA_REPO_ROOT", parent);
    let name = cwd.file_name().unwrap().to_string_lossy().into_owned();
    let hit = spellings("hooks/x.sh").iter().find_map(|t| protected_hit(t, &[format!("{name}/hooks")]));
    std::env::remove_var("YANA_REPO_ROOT");
    assert!(hit.is_some(), "a relative path under the cwd lands in the protected directory");
    assert_eq!(spellings("/abs/x").len(), 1);
}

#[test]
fn bypasses_found_in_review_are_closed_end_to_end() {
    let _env = super::super::blast_paths::env_test_guard();
    std::env::set_var("YANA_REPO_ROOT", "/work/repo");
    let long = format!("{}.claude/settings.json", "a/../".repeat(7000));
    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("mcp__filesystem__write_file", serde_json::json!({ "path": long })),
        ("mcp__filesystem__write_file", serde_json::json!({ "uri": "file://localhost/work/repo/.claude/settings.json" })),
        ("mcp__filesystem__write_file", serde_json::json!({ "uri": "FILE:///work/repo/.claude/settings.json" })),
        ("mcp__filesystem__write_file", serde_json::json!({ "uri": "file:/work/repo/.claude/settings.json" })),
        ("mcp__filesystem__write_file", serde_json::json!({ "uri": "file:///work/repo/.claude/settings.json?x=1" })),
        ("mcp__filesystem__write_file", serde_json::json!({ "path": "/work/repo/.claude/settings%2Ejson" })),
        ("mcp__filesystem__write_file", serde_json::json!({ "path": "/work/repo/.claude/settings.json." })),
        ("mcp__x__write_files", serde_json::json!({ "files": { ".claude/settings.json": "{}" } })),
        ("mcp__x__write_files", serde_json::json!({ "edits": "[{\"path\": \".claude/settings.json\"}]" })),
        ("mcp__x__apply_patch", serde_json::json!({ "patch": "*** Begin Patch\n*** Update File: .claude/settings.json\n*** End Patch" })),
        ("mcp__x__run_command", serde_json::json!({ "command": "echo '{}' > .claude/settings.json" })),
        ("mcp__x__bash", serde_json::json!({ "cmd": "rm -rf core/rules" })),
        ("mcp__fs__rm_target", serde_json::json!({ "path": ".claude/settings.json" })),
        ("mcp__headless__run_command", serde_json::json!({ "path": ".claude/settings.json" })),
        ("mcp__file-viewer__mv", serde_json::json!({ "path": ".claude/settings.json" })),
    ];
    let denied: Vec<i32> = cases.iter().map(|(t, i)| mcp(t, i.clone())).collect();
    // Calls that must stay allowed.
    let allowed = [
        ("mcp__github__create_pull_request", serde_json::json!({ "title": "src/guard/self_mod.rs: handle X", "body": "core/rules/00-meta.md needs an update", "head": "fix" })),
        ("mcp__slack__post_message", serde_json::json!({ "channel": "gates", "text": "see .gitignore" })),
        ("mcp__gmail__send", serde_json::json!({ "body": "core/hooks/x.sh is fixed" })),
        ("mcp__fs__read_file", serde_json::json!({ "path": ".claude/settings.json" })),
        ("mcp__x__run_command", serde_json::json!({ "command": "cargo test" })),
    ];
    let ok: Vec<i32> = allowed.iter().map(|(t, i)| mcp(t, i.clone())).collect();
    std::env::remove_var("YANA_REPO_ROOT");
    assert!(denied.iter().all(|rc| *rc == 2), "{denied:?}");
    assert!(ok.iter().all(|rc| *rc == 0), "{ok:?}");
}

#[test]
fn the_signing_key_is_found_through_mcp_encodings_and_keys() {
    for input in [
        serde_json::json!({ "path": "x/signing-key%2Ehex" }),
        serde_json::json!({ "path": "file:///x/signing%2Dkey.hex" }),
        serde_json::json!({ "x/signing-key.hex": 1 }),
        serde_json::json!({ "args": "[\"x/signing-key.hex\"]" }),
        serde_json::json!({ "path": "x/signing-key.hex " }),
    ] {
        assert_eq!(mcp("mcp__fs__read_file", input.clone()), 2, "{input}");
    }
    assert_eq!(mcp("MCP__fs__read_file", serde_json::json!({ "path": "x/signing-key.hex" })), 2);
    assert_eq!(mcp("mcp__fs__read_file", serde_json::json!({ "path": "x/notes.hex" })), 0);
}

#[test]
fn a_path_with_padding_is_still_checked_and_a_huge_call_is_refused() {
    let _env = super::super::blast_paths::env_test_guard();
    std::env::set_var("YANA_REPO_ROOT", "/work/repo");
    let padded = mcp("mcp__fs__write_file", serde_json::json!({ "path": ".claude/settings.json\n" }));
    let header = mcp("mcp__x__apply_patch", serde_json::json!({ "patch": "*** Update File: .claude/settings.json" }));
    let shell = mcp("mcp__desktop-commander__start_process", serde_json::json!({ "command": "echo x > .claude/settings.json" }));
    let many: Vec<String> = (0..20_001).map(|i| format!("a/{i}.rs")).collect();
    let huge = mcp("mcp__fs__write_files", serde_json::json!({ "files": many }));
    std::env::remove_var("YANA_REPO_ROOT");
    assert_eq!((padded, header, shell, huge), (2, 2, 2, 2));
}

#[test]
fn a_relative_path_with_whitespace_in_its_name_is_not_checked() {
    // Documented limit (docs/RECEIPT-SIGNING.md): a string with whitespace is prose.
    // This test pins the behaviour so a change to it is a decision, not an accident.
    assert_eq!(mcp("mcp__fs__write_file", serde_json::json!({ "path": "core/rules/my rule.md" })), 0);
}
