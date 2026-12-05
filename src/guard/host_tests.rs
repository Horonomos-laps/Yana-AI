use super::*;

const ALL: [Host; 5] = [Host::Claude, Host::Codex, Host::Agy, Host::Cursor, Host::Gemini];
const STANDARD: [Host; 4] = [Host::Claude, Host::Codex, Host::Cursor, Host::Gemini];

fn commands(host: Host, payload: Value) -> Option<Vec<String>> {
    host.parse(&payload).map(|call| call.commands)
}

#[test]
fn standard_hosts_read_tool_input_command() {
    for host in STANDARD {
        let got = commands(host, json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf /x"}}));
        assert_eq!(got, Some(vec!["rm -rf /x".to_string()]), "{host:?}");
    }
}

#[test]
fn agy_reads_every_command_spelling() {
    for key in AGY_COMMAND_KEYS {
        let got = commands(Host::Agy, json!({"toolCall": {"name": "run_command", "args": {*key: "ls"}}}));
        assert_eq!(got, Some(vec!["ls".to_string()]), "{key}");
    }
}

#[test]
fn agy_shell_call_without_a_command_is_refused() {
    assert!(commands(Host::Agy, json!({"toolCall": {"name": "run_command", "args": {}}})).is_none());
    assert!(commands(Host::Agy, json!({"toolCall": {"name": "run_command", "args": {"CommandLine": 5}}})).is_none());
}

#[test]
fn agy_other_tools_are_read_without_commands() {
    let got = commands(Host::Agy, json!({"toolCall": {"name": "view_file", "args": {"path": "a"}}}));
    assert_eq!(got, Some(vec![]));
}

#[test]
fn wrong_shapes_are_refused() {
    for host in ALL {
        for shape in [json!([]), json!("x"), json!(3), json!(null)] {
            assert!(host.parse(&shape).is_none(), "{host:?} {shape}");
        }
    }
    assert!(commands(Host::Claude, json!({"tool_input": "rm -rf /"})).is_none());
    assert!(commands(Host::Agy, json!({"toolCall": "rm -rf /"})).is_none());
    assert!(commands(Host::Agy, json!({"tool_input": {"command": "rm -rf /"}})).is_none(), "a Claude payload is not an agy payload");
}

#[test]
fn fields_of_the_wrong_type_are_refused_not_read_as_empty() {
    for host in STANDARD {
        assert!(commands(host, json!({"tool_input": {"command": ["rm", "-rf", "/"]}})).is_none(), "{host:?}");
        assert!(commands(host, json!({"tool_name": 7, "tool_input": {"command": "ls"}})).is_none(), "{host:?}");
    }
    assert!(commands(Host::Agy, json!({"toolCall": {"name": 7, "args": {}}})).is_none());
}

#[test]
fn empty_and_huge_commands_are_read_as_is() {
    let huge = "a".repeat(65_536);
    assert_eq!(commands(Host::Claude, json!({"tool_input": {"command": ""}})), Some(vec![String::new()]));
    assert_eq!(commands(Host::Claude, json!({"tool_input": {"command": huge.clone()}})), Some(vec![huge]));
    assert_eq!(commands(Host::Claude, json!({"tool_input": {"command": "a\u{0}b"}})), Some(vec!["a\u{0}b".to_string()]));
}

#[test]
fn every_tool_gets_its_own_deny_shape() {
    let claude = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "r"}});
    assert_eq!(Host::Claude.deny_payload("r"), (claude.clone(), 2));
    assert_eq!(Host::Codex.deny_payload("r"), (claude, 0));
    assert_eq!(Host::Agy.deny_payload("r"), (json!({"decision": "deny", "reason": "r"}), 0));
    assert_eq!(Host::Cursor.deny_payload("r"), (json!({"permission": "deny", "user_message": "r", "agent_message": "r"}), 0));
    assert_eq!(Host::Gemini.deny_payload("r"), (json!({"decision": "deny", "reason": "r", "systemMessage": "r"}), 0));
}

#[test]
fn only_cursor_writes_an_allow() {
    assert_eq!(Host::Cursor.allow_payload(), Some(json!({"permission": "allow"})));
    for host in [Host::Claude, Host::Codex, Host::Agy, Host::Gemini] {
        assert_eq!(host.allow_payload(), None, "{host:?}");
    }
}

#[test]
fn argument_search_covers_other_tools_mcp_naming() {
    assert!(Host::Claude.search_all_args("mcp__db__query"));
    assert!(!Host::Claude.search_all_args("Bash"));
    assert!(!Host::Codex.search_all_args("Bash"));
    for host in [Host::Agy, Host::Cursor, Host::Gemini] {
        for name in ["mcp_db_query", "db__query", "Shell", ""] {
            assert!(host.search_all_args(name), "{host:?} {name}");
        }
    }
}
