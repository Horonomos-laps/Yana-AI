//! Which strings in an MCP tool call can name a file, and how one string can
//! spell the same path.
//!
//! MCP servers choose their own tool and argument names, so the self-mod guard
//! cannot read a fixed `path` field. It collects candidate strings instead and
//! asks `protected_hit` about each. This is a string-level check, not a sandbox:
//! a symlink inside the checkout, a server that resolves names its own way and a
//! shell tool that builds the path at run time are outside it (see
//! docs/RECEIPT-SIGNING.md).
//!
//! Rules, in order:
//! - A tool is judged by the tokens of its own name (the part after `mcp__server__`).
//!   A read word with no write or shell word means "only reads" and is skipped.
//!   Everything else is checked, so `rm`, `mv`, `touch` and unknown names are covered.
//! - Every string value and every object key is a candidate. A string that holds
//!   JSON is parsed and its contents are candidates too. A string with line breaks
//!   is also read line by line for patch headers.
//! - A string with whitespace is prose and is skipped unless it is an absolute path
//!   (a project root can contain a space). Tools whose name says shell, bash, exec,
//!   run or command also have their strings split into words.
//! - A bare word with no `/`, `\` or `.` cannot be a protected path and is skipped.

use serde_json::Value;

/// How the guard treats one tool call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Not an MCP tool, or its name says it only reads.
    Skip,
    /// Test the candidate strings.
    Check,
    /// Test the candidate strings and the words inside them.
    Shell,
}

/// Name tokens that mean the tool changes files. Words of four letters or more
/// match inside a token (`rewrite`, `updates`); short ones must be a whole token.
const WRITE_LONG: [&str; 37] = [
    "write", "edit", "move", "rename", "create", "delete", "remove", "patch", "copy", "append", "update", "save",
    "replace", "mkdir", "upload", "link", "modify", "insert", "change", "store", "export", "apply", "truncate", "touch",
    "chmod", "chown", "install", "overwrite", "download", "extract", "unzip", "clone", "dump", "pull", "checkout",
    "sync", "clobber",
];
const WRITE_SHORT: [&str; 9] = ["put", "mv", "rm", "cp", "set", "sed", "tee", "dd", "ln"];
const SHELL_WORDS: [&str; 22] = [
    "shell", "bash", "zsh", "sh", "exec", "execute", "run", "command", "cmd", "terminal", "process", "spawn", "powershell",
    "pwsh", "python", "repl", "eval", "ssh", "interact", "console", "interpreter", "invoke",
];
const READ_WORDS: [&str; 16] = [
    "read", "get", "list", "search", "find", "view", "fetch", "show", "stat", "info", "query", "describe", "tree", "head",
    "cat", "ls",
];

/// Lower-case tokens of the tool's own name: split on anything that is not a
/// letter or digit and on a lower-to-upper change (`readFile`).
fn name_tokens(tool: &str) -> Vec<String> {
    let rest = if tool.len() >= 5 && tool.is_char_boundary(5) && tool[..5].eq_ignore_ascii_case("mcp__") { &tool[5..] } else { tool };
    let own = rest.split_once("__").map_or(rest, |(_, t)| t);
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in own.chars() {
        if (!c.is_alphanumeric() || (c.is_uppercase() && prev_lower)) && !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur).to_lowercase());
        }
        if c.is_alphanumeric() {
            cur.push(c);
        }
        prev_lower = c.is_lowercase();
    }
    if !cur.is_empty() {
        tokens.push(cur.to_lowercase());
    }
    tokens
}

pub fn classify(tool: &str) -> Class {
    if !tool.to_lowercase().starts_with("mcp__") {
        return Class::Skip;
    }
    let tokens = name_tokens(tool);
    let has = |words: &[&str]| tokens.iter().any(|t| words.contains(&t.as_str()));
    if has(&SHELL_WORDS) {
        return Class::Shell;
    }
    let writes = tokens.iter().any(|t| WRITE_SHORT.contains(&t.as_str()) || WRITE_LONG.iter().any(|w| t.contains(w)));
    if !writes && has(&READ_WORDS) {
        return Class::Skip;
    }
    Class::Check
}

fn plausible(s: &str) -> bool {
    !s.is_empty() && s.chars().any(|c| matches!(c, '/' | '\\' | '.'))
}

fn absolute_looking(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('/')
        || s.starts_with('\\')
        || s.starts_with('~')
        || s.to_lowercase().starts_with("file:")
        || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
}

/// A path named on a patch header line (`*** Update File: x`, `+++ b/x\t2020-01-01`, `diff --git a/x b/x`).
fn patch_targets(line: &str, out: &mut Vec<String>) {
    let line = line.trim();
    let lower = line.to_lowercase();
    let strip = |p: &str| -> Option<String> { lower.starts_with(p).then(|| line[p.len()..].trim().to_string()) };
    if let Some(rest) = strip("diff --git ") {
        out.extend(rest.split_whitespace().map(|p| p.trim_matches('"').trim_start_matches("a/").trim_start_matches("b/").to_string()));
        return;
    }
    for prefix in ["*** update file:", "*** add file:", "*** delete file:", "*** move to:", "+++ ", "--- ", "rename to ", "copy to "] {
        if let Some(rest) = strip(prefix) {
            // `diff -u` appends a tab and a time stamp to the name.
            let name = rest.split('\t').next().unwrap_or(&rest).trim().trim_matches('"').to_string();
            out.push(name.trim_start_matches("a/").trim_start_matches("b/").to_string());
            out.push(name);
        }
    }
}

const SPLIT: &[char] = &['"', '\'', '`', '<', '>', '|', ';', '&', '=', ',', '(', ')', '{', '}', '[', ']', '$'];
const MAX_JSON_DEPTH: usize = 4;

fn from_string(s: &str, class: Class, depth: usize, out: &mut Vec<String>) {
    let trimmed = s.trim();
    if depth < MAX_JSON_DEPTH && (trimmed.starts_with('{') || trimmed.starts_with('[')) {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            return collect_into(&v, class, depth + 1, out);
        }
    }
    s.lines().for_each(|l| patch_targets(l, out));
    if !trimmed.chars().any(char::is_whitespace) || absolute_looking(trimmed) {
        out.push(trimmed.to_string());
    }
    if class == Class::Shell {
        for word in s.split(|c: char| c.is_whitespace() || SPLIT.contains(&c)) {
            out.push(word.to_string());
        }
    }
}

fn collect_into(value: &Value, class: Class, depth: usize, out: &mut Vec<String>) {
    match value {
        Value::String(s) => from_string(s, class, depth, out),
        Value::Array(items) => items.iter().for_each(|v| collect_into(v, class, depth, out)),
        Value::Object(map) => {
            for (k, v) in map {
                from_string(k, class, depth, out);
                collect_into(v, class, depth, out);
            }
        }
        _ => {}
    }
}

/// Most candidates one call may carry. A real call names a handful of files; a
/// payload past this is refused, which also bounds the work the guard does.
pub const MAX_CANDIDATES: usize = 20_000;

/// Candidate target strings of one MCP call, or `Err(count)` past `MAX_CANDIDATES`.
pub fn mcp_candidates(input: &Value, class: Class) -> Result<Vec<String>, usize> {
    let mut out = Vec::new();
    collect_into(input, class, 0, &mut out);
    out.retain(|s| plausible(s));
    if out.len() > MAX_CANDIDATES {
        return Err(out.len());
    }
    Ok(out)
}

/// Every string value and object key of `input`, embedded JSON included, with no
/// filter. The signing-key check starts from these.
pub fn raw_strings(input: &Value) -> Vec<String> {
    fn walk(v: &Value, depth: usize, out: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                out.push(s.clone());
                let t = s.trim();
                if depth < MAX_JSON_DEPTH && (t.starts_with('{') || t.starts_with('[')) {
                    if let Ok(inner) = serde_json::from_str::<Value>(t) {
                        walk(&inner, depth + 1, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, depth, out)),
            Value::Object(map) => {
                for (k, i) in map {
                    out.push(k.clone());
                    walk(i, depth, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, 0, &mut out);
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |x: u8| (x as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() {
            out.push((hex(b[i + 1]).unwrap_or(0) * 16 + hex(b[i + 2]).unwrap_or(0)) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `file:/x`, `file://x`, `FILE://localhost/x?q#f` all name `/x`.
fn strip_file_uri(s: &str) -> Option<String> {
    if !s.to_lowercase().starts_with("file:") {
        return None;
    }
    let mut rest = &s[5..];
    let cut = rest.find(['?', '#']).unwrap_or(rest.len());
    rest = &rest[..cut];
    if let Some(r) = rest.strip_prefix("//") {
        rest = r;
        if rest.to_lowercase().starts_with("localhost/") {
            rest = &rest[9..];
        }
    }
    Some(rest.to_string())
}

/// Every way one candidate can name a file: as given, percent-decoded, without a
/// `file:` URI wrapper, with `\` read as `/`, cut at a NUL, without trailing dots
/// and spaces (Windows ignores them), and, for a relative path that looks like
/// one, joined to the hook's working directory.
pub fn spellings(raw: &str) -> Vec<String> {
    let mut bases = vec![raw.to_string()];
    let decoded = percent_decode(raw);
    if decoded != raw {
        bases.push(decoded);
    }
    let mut out = Vec::new();
    for base in bases {
        let mut forms = vec![base.clone()];
        if let Some(p) = strip_file_uri(&base) {
            forms.push(p);
        }
        if let Some((head, _)) = base.split_once('\0') {
            forms.push(head.to_string());
        }
        for f in forms {
            let unix = f.replace('\\', "/");
            let trimmed = unix.trim_end_matches(['.', ' ']).to_string();
            for cand in [unix, trimmed] {
                if cand.is_empty() || out.contains(&cand) {
                    continue;
                }
                let relative = !absolute_looking(&cand);
                if relative && !cand.chars().any(char::is_whitespace) && plausible(&cand) {
                    if let Ok(cwd) = std::env::current_dir() {
                        out.push(cwd.join(&cand).to_string_lossy().into_owned());
                    }
                }
                out.push(cand);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
