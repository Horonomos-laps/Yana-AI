//! guard self-mod — quarantine writes to Yana AI's own safety surface.
//!
//! The gap blast-radius doesn't close
//! -----------------------------------
//! blast_radius catches BULK write/delete (>50 files, or any file in a
//! protected path via a *Bash* command). But an agent can still do:
//!
//!     Write("core/rules/00-meta.md", "...weakened rule...")
//!     str_replace_editor on gates/truth_gate.md
//!     Edit(".claude-plugin/hooks/hooks.json", ...)
//!
//! These are single-file writes via the Write/Edit/str_replace tools —
//! they never touch Bash, so blast_radius never sees them. And they target
//! exactly the files that define what Yana AI is allowed to do.
//!
//! What this guard does
//! --------------------
//! Reads a PreToolUse(Write|Edit|str_replace_based_edit) payload, extracts
//! the target path, and denies if it falls inside the protected safety
//! surface. Every deny is appended to a tamper ledger so you have an audit
//! trail of self-modification attempts.
//!
//! Honest scope: advisory (a hook). An agent that skips hooks bypasses it,
//! but it closes the "one quiet str_replace weakens the gate" path.

use std::io::Read;
use std::path::PathBuf;

// Re-use the same path-normalisation logic as blast_radius — repo-relative
// folding so absolute paths don't slip through.
use super::blast_paths::protected_hit;
use super::key_paths::{live_wiring_paths, receipt_log_paths};
use super::mcp_targets::{classify, mcp_candidates, spellings, Class, MAX_CANDIDATES};
use super::tool_paths::{is_file_tool, touches_signing_key};

/// Protected prefixes for *write* operations — stricter than blast_radius
/// because even a single-file write to these paths is dangerous.
fn write_protected() -> Vec<String> {
    let mut v = vec![
        // Core safety surface — rules, hooks, gates
        "core/rules".to_string(),
        "core/hooks".to_string(),
        "core/gates".to_string(),
        "gates".to_string(),
        // Hook registry — changing this rewires the entire guard stack
        ".claude-plugin/hooks/hooks.json".to_string(),
        ".claude-plugin".to_string(),
        // Git history
        ".git".to_string(),
        // L1 atomic memory — ground truth for the session
        "memory/L1_atomic".to_string(),
        // Evidence crypto — weakening this breaks receipt verification
        "src/evidence".to_string(),
        // The guards themselves
        "src/guard".to_string(),
    ];
    // Receipt logs in the checkout; the checkpoint files are covered by the key guard.
    v.extend(receipt_log_paths());
    // The live hook wiring, so an agent cannot switch the guards off.
    v.extend(live_wiring_paths());
    if let Ok(extra) = std::env::var("YANA_SELFMOD_PROTECTED") {
        v.extend(extra.split(':').filter(|s| !s.is_empty()).map(String::from));
    }
    v
}

/// Path to the tamper ledger. Kept outside the protected surface so the
/// guard can always write to it even if core/ is locked.
fn ledger_path() -> PathBuf {
    std::env::var("YANA_TAMPER_LEDGER")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("ledger/selfmod-tamper.log"))
}

// ── Hook envelope ─────────────────────────────────────────────────────────────

/// Fields that carry a target path: `path` (Write, create_file), `file_path`,
/// `target_file`, and `notebook_path` (NotebookEdit).
const PATH_FIELDS: [&str; 4] = ["path", "file_path", "target_file", "notebook_path"];

/// The hook payload as JSON, or `None` when it is empty or not a JSON object.
/// Claude Code always sends an object; anything else means the guard cannot
/// tell which file is meant, so the caller refuses.
fn parse_payload(buf: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(buf).ok().filter(serde_json::Value::is_object)
}

/// Every target path in `tool_input`. For file and write tools, `Err` when the
/// input is not an object or a path field is not a string (or an array of
/// strings): the old typed parse turned such a payload into "no tool, no path",
/// which let it through. Other tools, such as MCP servers with a structured
/// `path` argument, are checked through their string values only, so a non-string
/// field is skipped instead of refused.
fn target_paths(tool: &str, input: &serde_json::Value) -> Result<Vec<String>, String> {
    let strict = is_file_tool(tool) || is_write_tool(tool);
    if input.is_null() {
        return Ok(Vec::new());
    }
    let Some(map) = input.as_object() else {
        return if strict { Err("tool_input is not a JSON object".into()) } else { Ok(Vec::new()) };
    };
    let mut out = Vec::new();
    for field in PATH_FIELDS {
        match map.get(field) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(s)) => out.push(s.clone()),
            Some(serde_json::Value::Array(items)) if items.iter().all(serde_json::Value::is_string) => {
                out.extend(items.iter().filter_map(|v| v.as_str().map(String::from)));
            }
            Some(_) if strict => return Err(format!("tool_input.{field} is not a string")),
            Some(_) => {}
        }
    }
    Ok(out)
}

fn deny_json(reason: &str, path: &str, tool: &str) -> i32 {
    let msg = format!(
        "Blocked self-modification: tool '{}' tried to access '{}'. {}",
        tool, path, reason
    );
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": msg
        }
    });
    println!("{out}");
    // Append to tamper ledger (best-effort — never fail the guard on I/O error)
    append_ledger(&msg);
    2
}

fn append_ledger(entry: &str) {
    use std::fs::OpenOptions;
    use std::io::Write;
    let path = ledger_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        let _ = writeln!(f, "{ts} {entry}");
    }
}

/// Is this tool name a write/edit-class tool?
fn is_write_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file"
            | "Write"
            | "MultiEdit"
            | "NotebookEdit"
            | "create_file"
            | "edit_file"
            | "Edit"
            | "str_replace_based_edit"
            | "str_replace_editor"
            | "overwrite_file"
            | "patch_file"
    )
}

/// Why a call was refused: the reason shown to the model, the offending path
/// (may be empty) and the tool name.
struct Denial {
    reason: String,
    path: String,
    tool: String,
}

fn denial(reason: impl Into<String>, path: &str, tool: &str) -> Denial {
    Denial { reason: reason.into(), path: path.into(), tool: tool.into() }
}

/// The whole decision, without I/O. `Ok` means allow.
fn evaluate(buf: &str) -> Result<(), Denial> {
    let Some(raw) = parse_payload(buf) else {
        return Err(denial("The hook payload is empty or not a JSON object. Failing closed.", "", "unknown"));
    };
    let Some(tool) = raw["tool_name"].as_str() else {
        return Err(denial("The hook payload has no string tool_name. Failing closed.", "", "unknown"));
    };
    let targets = target_paths(tool, &raw["tool_input"]).map_err(|why| denial(format!("{why}. Failing closed."), "", tool))?;

    // The signing key is secret to reads too; every other safety path is write-only.
    if touches_signing_key(tool, &raw["tool_input"]) {
        let path = targets.first().map(String::as_str).unwrap_or_default();
        return Err(denial("Receipt signing key or its state directory (docs/RECEIPT-SIGNING.md).", path, tool));
    }

    // Only guard write-class tools; everything else passes straight through.
    // MCP servers use their own tool and argument names, so the candidate
    // strings of any MCP tool that is not clearly read-only are the targets
    // (see mcp_targets.rs for the rules).
    let targets = if is_write_tool(tool) {
        targets
    } else if classify(tool) != Class::Skip {
        mcp_candidates(&raw["tool_input"], classify(tool)).map_err(|n| {
            denial(format!("The MCP call carries {n} path-like strings, more than the {MAX_CANDIDATES} the guard checks. Failing closed."), "", tool)
        })?
    } else {
        return Ok(());
    };

    let protected = write_protected();
    for target in targets.iter().filter(|t| !t.is_empty()) {
        if let Some(hit) = spellings(target).iter().find_map(|t| protected_hit(t, &protected)) {
            let reason = format!(
                "Path '{hit}' is part of Yana AI's safety surface. \
                 Direct edits to rules, hooks, gates, guards, or the hook registry \
                 must go through a human-reviewed PR, not an agent write tool. \
                 Use `git diff` + PR if this change is intentional."
            );
            return Err(denial(reason, target, tool));
        }
    }
    Ok(())
}

pub fn cmd_self_mod() -> i32 {
    let mut buf = String::new();
    if std::io::stdin().read_to_string(&mut buf).is_err() {
        // Cannot read the payload: fail closed.
        return deny_json("self-mod guard: could not read hook payload. Failing closed.", "", "unknown");
    }
    match evaluate(&buf) {
        Ok(()) => 0,
        Err(d) => deny_json(&d.reason, &d.path, &d.tool),
    }
}

#[cfg(test)]
mod tests;
