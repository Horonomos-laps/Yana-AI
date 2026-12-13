#!/usr/bin/env bash
# Yana AI Hook
# Description: Deny Read, Grep, Glob and write-class tool calls that name the
# receipt signing key (signing-key.hex and its siblings) or its state
# directory, and write-class calls on Yana's own protected files. Thin wrapper
# over `yana-rt guard self-mod`: the path logic lives in src/guard/key_paths.rs
# and src/guard/self_mod.rs, with no bash reimplementation.
#
# This is a string-level check on the tool's path arguments, not a sandbox: a
# process running as the same user can still read the key by other means.
# See docs/RECEIPT-SIGNING.md.
#
# Missing or stale yana-rt: the call is allowed, but never silently. Each
# occurrence is appended to .claude/state/self-mod-unavailable.log and written
# to stderr. "Stale" means a binary that predates this subcommand: clap exits 2
# with a usage error on stderr and no deny body. Any other failure, such as a
# panic or a signal, is not an allow: the call is denied. There is deliberately
# no bypass variable.
#
# Exit behaviour:
#   exit 0          allow (or yana-rt unavailable, see above)
#   JSON + exit 2   deny and show the reason to Claude

set -Eeuo pipefail

deny() {
  printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"%s"}}\n' "$1"
  exit 2
}

# Exit 1 is a non-blocking error for Claude Code, so an unexpected failure of
# any step below (an unreadable stdin, a full disk) must become a deny, not an
# allow. No temp file is used: nothing here can fail for lack of space.
trap 'deny "Blocked: the self-mod guard hit an unexpected error and could not check this call."' ERR

note_unavailable() {
  local state_dir="${CLAUDE_PROJECT_DIR:-$PWD}/.claude/state"
  mkdir -p "$state_dir" 2>/dev/null || true
  printf '%s | %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" \
    >>"$state_dir/self-mod-unavailable.log" 2>/dev/null || true
  echo "[guard-self-mod] $1: signing-key and protected-file checks skipped for this call. Build yana-rt with 'cargo build --release'." >&2
}

if ! command -v yana-rt >/dev/null 2>&1; then
  note_unavailable "yana-rt not found on PATH"
  exit 0
fi

payload="$(cat)"
rc=0
out="$(printf '%s' "$payload" | yana-rt guard self-mod 2>/dev/null)" || rc=$?
if [[ "$rc" -eq 0 ]]; then
  [[ -n "$out" ]] && printf '%s\n' "$out"
  exit 0
fi
if [[ "$rc" -eq 2 && "$out" == *'"permissionDecision"'* ]]; then
  printf '%s\n' "$out"
  exit 2
fi
# A stale binary answers a clap usage error: exit 2, nothing on stdout. Our own
# denials always carry a JSON body, so this is told apart by asking the binary
# whether it knows the subcommand at all.
if [[ "$rc" -eq 2 && -z "$out" ]] && ! yana-rt guard --help 2>&1 | grep -q 'self-mod'; then
  note_unavailable "yana-rt is older than 'guard self-mod'"
  exit 0
fi
deny "Blocked: yana-rt guard self-mod failed (exit $rc), so the call was not checked. Rebuild yana-rt."
