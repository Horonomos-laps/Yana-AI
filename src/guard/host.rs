//! Which coding tool sent a PreToolUse payload, where its shell command sits,
//! and how that tool expects a deny to be written.
//!
//! The tool is named by the installer (`--host`), never guessed from the
//! payload: a payload cannot talk its way into a weaker reading. Field names
//! and deny shapes follow each tool's hook documentation, cross-checked with
//! kenryu42/cc-safety-net (MIT) `src/hosts/*/hook.ts`.

use clap::ValueEnum;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Host {
    /// Claude Code: `tool_input.command`; deny JSON on stdout, exit 2.
    Claude,
    /// Codex CLI: Claude-shaped input; only the three documented deny fields,
    /// exit 0 (Codex may treat exit 2 as a failed hook and run the command).
    Codex,
    /// Antigravity CLI (`agy`): `toolCall.args.CommandLine`; `{decision, reason}`.
    Agy,
    /// Cursor `preToolUse`: `tool_input.command`; `{permission, ...}`.
    Cursor,
    /// Gemini CLI `BeforeTool`: `tool_input.command`; `{decision, reason, systemMessage}`.
    Gemini,
}

/// Antigravity's command argument has been spelled several ways.
const AGY_COMMAND_KEYS: &[&str] = &["CommandLine", "commandLine", "command", "Command", "cmd"];
const AGY_SHELL_TOOL: &str = "run_command";

/// What the payload asks to run: the tool name and the command candidates.
pub struct HookCall {
    pub tool_name: String,
    pub commands: Vec<String>,
    /// Arguments to search for command-shaped keys (MCP and unknown shapes).
    pub args: Value,
}

impl Host {
    /// `None` means the payload is not shaped like this tool's: the caller denies.
    pub fn parse(self, payload: &Value) -> Option<HookCall> {
        match self {
            Host::Agy => parse_agy(payload),
            _ => parse_standard(payload),
        }
    }

    /// The deny this tool reads, and the exit code to go with it. Exit 0 for
    /// the non-Claude tools: they read the decision from stdout, and Codex is
    /// reported to treat exit 2 as a failed hook (cc-safety-net, Codex hook
    /// docs). These formats have not yet been tried against every real tool.
    pub fn deny_payload(self, reason: &str) -> (Value, i32) {
        let claude_shape = json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }});
        match self {
            Host::Claude => (claude_shape, 2),
            Host::Codex => (claude_shape, 0),
            Host::Agy => (json!({"decision": "deny", "reason": reason}), 0),
            Host::Cursor => (json!({"permission": "deny", "user_message": reason, "agent_message": reason}), 0),
            Host::Gemini => (json!({"decision": "deny", "reason": reason, "systemMessage": reason}), 0),
        }
    }

    /// Cursor expects an explicit allow; the others read silence as allow.
    pub fn allow_payload(self) -> Option<Value> {
        (self == Host::Cursor).then(|| json!({"permission": "allow"}))
    }

    /// Searching every tool's arguments for command-shaped keys. Claude and
    /// Codex keep the old rule (MCP tools only); other tools name their MCP
    /// tools differently, so all of their calls are searched.
    pub fn search_all_args(self, tool_name: &str) -> bool {
        tool_name.starts_with("mcp__") || !matches!(self, Host::Claude | Host::Codex)
    }

    pub fn deny(self, reason: &str) -> i32 {
        let (out, code) = self.deny_payload(reason);
        println!("{out}");
        if code == 0 {
            // Also on stderr, for a tool that shows it when it ignores stdout.
            eprintln!("{reason}");
        }
        code
    }

    pub fn allow(self) -> i32 {
        if let Some(out) = self.allow_payload() {
            println!("{out}");
        }
        0
    }
}

/// A present field of the wrong type is refused, not read as empty.
fn optional_str(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    match object.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => None,
    }
}

fn parse_standard(payload: &Value) -> Option<HookCall> {
    let object = payload.as_object()?;
    let tool_name = optional_str(object, "tool_name")?;
    let args = object.get("tool_input").cloned().unwrap_or(Value::Null);
    let command = match &args {
        Value::Null => String::new(),
        Value::Object(fields) => optional_str(fields, "command")?,
        _ => return None,
    };
    Some(HookCall { tool_name, commands: vec![command], args })
}

fn parse_agy(payload: &Value) -> Option<HookCall> {
    let call = payload.as_object()?.get("toolCall")?.as_object()?;
    let tool_name = optional_str(call, "name")?;
    let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
    let fields = args.as_object()?;
    let commands: Vec<String> = AGY_COMMAND_KEYS
        .iter()
        .filter_map(|key| fields.get(*key).and_then(Value::as_str).map(str::to_string))
        .collect();
    if tool_name == AGY_SHELL_TOOL && commands.is_empty() {
        return None;
    }
    Some(HookCall { tool_name, commands, args })
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
