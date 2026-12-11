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
