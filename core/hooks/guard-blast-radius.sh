#!/usr/bin/env bash
# Yana AI Hook
# Description: Block write/delete-class shell commands whose real blast
# radius (file count, or a hit on a protected path) is too large —
# regardless of which tool name is used. Complements guard-destructive.sh,
# which matches command *text* against a fixed pattern list and therefore
# structurally misses bypasses like `find . -delete` or `git push origin
# +main`. See src/guard/blast_radius.rs for the full design rationale.
#
# The blast-radius walk is Rust-only: it needs a real filesystem walk, glob
# expansion and shell tokenization, and a bash copy would reintroduce the
# bypass classes this guard closes. Without yana-rt on PATH that part is
# skipped with a stderr note, and guard-destructive.sh's regex checks still
# run. The receipt signing-key check is different: it fails closed. When
# yana-rt is missing, a plain substring scan of the payload refuses any
# command that names the key file or the state directory. This is the same
# string-level check as src/guard/key_paths.rs, minus path resolution.
#
# Bypass: YANA_BLAST_BYPASS=1 skips this hook, including the key check. It is
# a known escape hatch (docs/RECEIPT-SIGNING.md). Every use is appended to
# .claude/state/blast-bypass.log and announced on stderr and in
# additionalContext, so a session that runs with it set is visible.
#
# A yana-rt that crashes or exits with anything other than 0, or 2 with a deny
# body, blocks the command: a crash must not read as allow.
#
# Exit behaviour:
#   exit 0          allow (yana-rt missing and no key needle, or bypass)
#   JSON + exit 2   block the command and show the reason to Claude

set -Eeuo pipefail

deny() {
  printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"%s"}}\n' "$1"
  exit 2
}

# Exit 1 is a non-blocking error for Claude Code, so an unexpected failure
# must become a deny, not an allow.
trap 'deny "Blocked: the blast-radius guard hit an unexpected error and could not check this command."' ERR

if [[ "${YANA_BLAST_BYPASS:-0}" == "1" ]]; then
  state_dir="${CLAUDE_PROJECT_DIR:-$PWD}/.claude/state"
  mkdir -p "$state_dir" 2>/dev/null || true
  printf '%s | YANA_BLAST_BYPASS=1 used | user=%s | cwd=%s\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$(id -un 2>/dev/null || echo unknown)" "$PWD" \
    >>"$state_dir/blast-bypass.log" 2>/dev/null || true
  echo "[guard-blast-radius] WARNING: YANA_BLAST_BYPASS=1 is set, so blast-radius and signing-key checks are OFF for this call (logged to .claude/state/blast-bypass.log)." >&2
  printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"YANA_BLAST_BYPASS=1 is set: the blast-radius and signing-key checks were skipped for this call and the use was logged."}}\n'
  exit 0
fi

payload="$(cat || true)"

if command -v yana-rt >/dev/null 2>&1; then
  rc=0
  out="$(printf '%s' "$payload" | yana-rt guard blast-radius)" || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    [[ -n "$out" ]] && printf '%s\n' "$out"
    exit 0
  fi
  if [[ "$rc" -eq 2 && "$out" == *'"permissionDecision"'* ]]; then
    printf '%s\n' "$out"
    exit 2
  fi
  # A crash (panic, signal) or any other exit is not an allow.
  deny "Blocked: yana-rt guard blast-radius failed (exit $rc), so the command was not checked. Rebuild yana-rt or set YANA_BLAST_BYPASS=1 in the launching shell."
fi

lowered="$(printf '%s' "$payload" | tr '[:upper:]' '[:lower:]')"
for needle in 'signing-key.hex' 'signing-key.pub' 'signing-key.*' 'signing-key*' '.signing-key.' 'state/yana-ai' 'yana_state_dir'; do
  if [[ "$lowered" == *"$needle"* ]]; then
    deny "Blocked: the command names the receipt signing key or its state directory ($needle), and yana-rt is not installed to check it properly. Build it with cargo build --release."
  fi
done

echo "[guard-blast-radius] yana-rt not found on PATH: blast-radius protection skipped for this call. The signing-key scan still ran. Build it with 'cargo build --release' for the full guard (see src/guard/blast_radius.rs)." >&2
exit 0
