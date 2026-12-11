//! Which fields of a tool call can reach the receipt signing key.
//!
//! `self_mod` used to look at three field names (`path`, `file_path`,
//! `target_file`). Other tools name their target differently (`notebook_path`),
//! search recursively from a directory (Grep), or take free-form arguments
//! (MCP servers). This module reads the raw tool input instead of a fixed struct.
//! String-level check, not a sandbox: see `key_paths.rs`.

use super::key_paths::{command_mentions_signing_key, command_names_key_file, search_root_reaches_key, signing_key_path_hit};
use serde_json::Value;

/// Tools that read or write the file named by one of `PATH_FIELDS`.
const FILE_TOOLS: [&str; 13] = [
    "Read", "Write", "Edit", "MultiEdit", "NotebookEdit", "read_file", "write_file", "edit_file",
    "patch_file", "create_file", "overwrite_file", "str_replace_based_edit", "str_replace_editor",
];
/// Names under which the tools above carry their target (`notebook_path` is NotebookEdit's).
const PATH_FIELDS: [&str; 4] = ["path", "file_path", "target_file", "notebook_path"];

fn text<'a>(input: &'a Value, field: &str) -> Option<&'a str> {
    input.get(field).and_then(Value::as_str)
}

/// Every string anywhere inside `value`, including array items and nested objects.
fn any_string(value: &Value, test: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Value::String(s) => test(s),
        Value::Array(items) => items.iter().any(|v| any_string(v, test)),
        Value::Object(map) => map.values().any(|v| any_string(v, test)),
        _ => false,
    }
}

/// The strings of a field that holds one path or a list of paths.
fn strings_of<'a>(input: &'a Value, field: &str) -> Vec<&'a str> {
    match input.get(field) {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Grep reads file contents from `path` downwards, so a start above the state
/// directory reaches the key without naming it. Its `pattern` is a regex over
/// contents, not a file name, so it is not inspected.
fn grep_reaches_key(input: &Value) -> bool {
    let mut roots = strings_of(input, "path");
    if roots.is_empty() {
        roots.push(""); // no path means the current directory
    }
    roots.iter().any(|p| search_root_reaches_key(p) || signing_key_path_hit(p))
        || text(input, "glob").is_some_and(command_mentions_signing_key)
}

/// Longest string treated as a path in an MCP argument. Longer text is a body,
/// a comment or a script, not a file name.
const MAX_PATH_LIKE: usize = 1024;

/// Does this look like a path rather than prose? No whitespace, bounded length.
pub fn is_path_like(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_PATH_LIKE && !s.chars().any(char::is_whitespace)
}

fn collect_strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(s) => out.push(s),
        Value::Array(items) => items.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

/// Every path-like string in `input`, at any depth. Used for MCP tools, whose
/// argument names are not known in advance.
pub fn path_like_strings(input: &Value) -> Vec<String> {
    let mut all = Vec::new();
    collect_strings(input, &mut all);
    all.into_iter().filter(|s| is_path_like(s)).map(String::from).collect()
}

/// MCP arguments: a path-like string is checked as a path; free text (a pull
/// request body, a commit message) only for a literal key file name, so that a
/// description that talks about the state directory is not refused.
fn mcp_touches_key(input: &Value) -> bool {
    let mut all = Vec::new();
    collect_strings(input, &mut all);
    all.into_iter().any(|s| if is_path_like(s) { signing_key_path_hit(s) } else { command_names_key_file(s) })
}

/// Words in an MCP tool name that mark it as a writer.
const MCP_WRITE_WORDS: [&str; 17] = [
    "write", "edit", "move", "rename", "create", "delete", "remove", "patch", "copy", "append", "update", "put", "save",
    "replace", "mkdir", "upload", "link",
];

/// Does this MCP tool name suggest that it changes files?
pub fn is_mcp_write_tool(tool: &str) -> bool {
    let lower = tool.to_lowercase();
    lower.starts_with("mcp__") && MCP_WRITE_WORDS.iter().any(|w| lower.contains(w))
}

/// Tools whose path fields must be strings or arrays of strings.
pub fn is_file_tool(tool: &str) -> bool {
    FILE_TOOLS.contains(&tool) || matches!(tool, "Grep" | "Glob")
}

pub fn touches_signing_key(tool: &str, input: &Value) -> bool {
    match tool {
        "Grep" => grep_reaches_key(input),
        // Glob lists names only, so the start directory and the pattern are what matter.
        "Glob" => {
            text(input, "path").is_some_and(signing_key_path_hit) || text(input, "pattern").is_some_and(command_mentions_signing_key)
        }
        t if t.starts_with("mcp__") => mcp_touches_key(input),
        t if FILE_TOOLS.contains(&t) => PATH_FIELDS.iter().filter_map(|f| input.get(f)).any(|v| any_string(v, &signing_key_path_hit)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::signing;
    use serde_json::json;

    fn key() -> String {
        signing::state_dir().unwrap().join("signing-key.hex").to_string_lossy().into_owned()
    }

    #[test]
    fn every_read_and_write_tool_is_checked_by_its_own_path_field() {
        let k = key();
        for (tool, field) in [
            ("Read", "file_path"),
            ("Write", "file_path"),
            ("Edit", "file_path"),
            ("MultiEdit", "file_path"),
            ("NotebookEdit", "notebook_path"),
            ("read_file", "path"),
            ("write_file", "path"),
            ("edit_file", "path"),
            ("patch_file", "path"),
            ("create_file", "path"),
        ] {
            assert!(touches_signing_key(tool, &json!({ field: k })), "{tool}.{field}");
        }
    }

    #[test]
    fn ordinary_files_are_not_flagged() {
        for tool in ["Read", "Write", "NotebookEdit", "Grep", "Glob", "mcp__fs__read_file"] {
            assert!(!touches_signing_key(tool, &json!({ "file_path": "src/main.rs", "path": "src", "notebook_path": "a.ipynb" })), "{tool}");
        }
        assert!(!touches_signing_key("Write", &json!({ "file_path": "docs/x.md", "content": "see signing-key.hex in the docs" })));
    }

    #[test]
    fn grep_from_a_directory_above_the_state_dir_reaches_the_key() {
        let dir = signing::state_dir().unwrap();
        let parent = dir.parent().unwrap().to_string_lossy().into_owned();
        assert!(touches_signing_key("Grep", &json!({ "pattern": "[0-9a-f]{64}", "path": parent })));
        assert!(touches_signing_key("Grep", &json!({ "pattern": "x", "path": dir.to_string_lossy() })));
        assert!(touches_signing_key("Grep", &json!({ "pattern": "x", "path": "/" })));
        assert!(!touches_signing_key("Grep", &json!({ "pattern": "signing-key.hex", "path": "src" })));
    }

    #[test]
    fn grep_and_glob_globs_that_name_the_key_are_flagged() {
        assert!(touches_signing_key("Grep", &json!({ "pattern": "x", "path": "src", "glob": "signing-key.*" })));
        assert!(touches_signing_key("Glob", &json!({ "pattern": "**/signing-key.hex" })));
        assert!(!touches_signing_key("Glob", &json!({ "pattern": "src/**/*.rs" })));
    }

    #[test]
    fn mcp_tools_are_checked_on_every_string_value() {
        let k = key();
        assert!(touches_signing_key("mcp__filesystem__read_file", &json!({ "path": k })));
        assert!(touches_signing_key("mcp__x__copy", &json!({ "from": k, "to": "/tmp/x" })));
        assert!(touches_signing_key("mcp__x__batch", &json!({ "items": [{ "file": k }] })));
        assert!(!touches_signing_key("mcp__x__read_file", &json!({ "path": "src/main.rs" })));
    }

    #[test]
    fn mcp_free_text_about_the_state_dir_is_not_refused() {
        for body in [
            "Set YANA_STATE_DIR to a dir outside the checkout",
            "The default is ~/.local/state/yana-ai/ on Linux",
        ] {
            assert!(!touches_signing_key("mcp__github__create_pull_request", &json!({ "body": body })), "{body}");
        }
        // A literal key file name is still refused, even inside prose.
        assert!(touches_signing_key("mcp__github__add_comment", &json!({ "body": "please cat signing-key.hex" })));
        // A shell-like string that names the state dir as a path is a path.
        assert!(touches_signing_key("mcp__x__read", &json!({ "p": "~/.local/state/yana-ai/checkpoints/a.json" })));
    }

    #[test]
    fn mcp_write_names_are_recognised() {
        for t in ["mcp__fs__write_file", "mcp__fs__edit_file", "mcp__fs__move_file", "mcp__x__CreateFile", "mcp__x__apply_patch"] {
            assert!(is_mcp_write_tool(t), "{t}");
        }
        for t in ["mcp__fs__read_file", "mcp__fs__list_directory", "Write"] {
            assert!(!is_mcp_write_tool(t), "{t}");
        }
    }

    #[test]
    fn grep_with_a_list_of_paths_checks_every_entry() {
        let dir = signing::state_dir().unwrap();
        let parent = dir.parent().unwrap().to_string_lossy().into_owned();
        assert!(touches_signing_key("Grep", &json!({ "pattern": "x", "path": ["src", parent] })));
        assert!(!touches_signing_key("Grep", &json!({ "pattern": "x", "path": ["src", "docs"] })));
    }

    #[test]
    fn the_checkpoint_files_in_the_state_dir_are_covered() {
        let cp = signing::state_dir().unwrap().join("checkpoints").join("abc.json");
        assert!(touches_signing_key("Read", &json!({ "file_path": cp.to_string_lossy() })));
        assert!(touches_signing_key("Write", &json!({ "file_path": cp.to_string_lossy() })));
    }

    #[test]
    fn unrelated_tools_are_not_checked() {
        assert!(!touches_signing_key("Bash", &json!({ "command": key() })));
        assert!(!touches_signing_key("WebFetch", &json!({ "url": "https://x/signing-key.hex" })));
    }

    #[test]
    fn array_valued_paths_and_home_search_roots_are_covered() {
        let k = key();
        assert!(touches_signing_key("read_file", &json!({ "path": [k] })));
        assert!(touches_signing_key("Read", &json!({ "file_path": [k] })));
        assert!(!touches_signing_key("read_file", &json!({ "path": ["src/main.rs"] })));
        assert!(is_file_tool("Grep") && is_file_tool("read_file") && !is_file_tool("mcp__x__y"));
    }
}
