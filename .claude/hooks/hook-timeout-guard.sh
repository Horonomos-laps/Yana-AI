#!/usr/bin/env bash
# Yana AI Hook
# Status: active
# Description: Hook Timeout Guard — kill any hook running longer than YANA_HOOK_TIMEOUT seconds
# Hook type: PreToolUse (wraps execution of other hooks via subshell)
# Last Reviewed: 2026-12-11
# Bypass: YANA_TIMEOUT_BYPASS=1 skips the guarded hook. Every use is appended to
# .claude/state/hook-timeouts.log and announced on stderr. It is ignored for the
# hooks that protect the receipt signing key and the live hook wiring
# (guard-self-mod.sh, guard-blast-radius.sh): those always run, and for them a
# timeout kill, a missing script, a temp file failure or any exit code other than
# 0 or 2 is turned into a deny (exit 2).
# Requires: bash 4+

set -uo pipefail

TIMEOUT="${YANA_HOOK_TIMEOUT:-30}"
# A timeout the `timeout` binary cannot parse (abc, -1, empty) makes it exit 125
# before the guarded hook runs at all. Fall back to the default instead.
if ! [[ "$TIMEOUT" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
  echo "[hook-timeout-guard] ignoring invalid YANA_HOOK_TIMEOUT='$TIMEOUT', using 30" >&2
  TIMEOUT=30
fi
PROJECT_DIR="${CLAUDE_PROJECT_DIR:-$(pwd)}"
STATE_DIR="$PROJECT_DIR/.claude/state"
LOG="$STATE_DIR/hook-timeouts.log"
TIMESTAMP=$(date -u +"%Y-%m-%dT%H:%M:%SZ")

mkdir -p "$STATE_DIR"

# Hooks that protect the receipt signing key and the live hook wiring. For these
# this wrapper fails closed: the bypass is ignored and every failure to run the
# hook (timeout kill, bad path, no temp file, crash) ends in a deny (exit 2).
# The match is on the basename of the given path and of its resolved target, so a
# renamed symlink to one of them is still protected.
PROTECTED=0
GUARDED="${YANA_GUARDED_HOOK:-}"
# Names for logs and messages: no quote, backslash or control character can reach JSON.
SAFE_GUARDED="${GUARDED//[^A-Za-z0-9._\/ -]/_}"
if [[ -n "$GUARDED" ]]; then
  # Parameter expansion only: no basename, so a PATH without it cannot disable the match.
  # nocasematch: a case-insensitive file system resolves Guard-Self-Mod.sh to the real file.
  shopt -s nocasematch
  for _cand in "$GUARDED" "$(readlink -f -- "$GUARDED" 2>/dev/null || true)"; do
    [[ -n "$_cand" ]] || continue
    _cand="${_cand%/}"
    case "${_cand##*/}" in
      guard-self-mod.sh | guard-blast-radius.sh) PROTECTED=1 ;;
    esac
  done
  shopt -u nocasematch
fi

deny_protected() {
  # $1 = short reason. Exit code 2 is the only code Claude Code treats as blocking.
  echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"$SAFE_GUARDED\",\"action\":\"deny-fail-closed\",\"reason\":\"$1\"}" >> "$LOG" 2>/dev/null || true
  echo "{\"decision\":\"deny\",\"reason\":\"[hook-timeout-guard] $1: ${SAFE_GUARDED##*/}\"}"
  echo "[hook-timeout-guard] DENY ($1): ${SAFE_GUARDED##*/} protects the signing key and the hook wiring, so the call is blocked." >&2
  exit 2
}

if [[ "${YANA_TIMEOUT_BYPASS:-0}" == "1" ]]; then
  BYPASSED_HOOK="${YANA_GUARDED_HOOK:-none}"
  if [[ "$PROTECTED" == "1" ]]; then
    echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"${BYPASSED_HOOK//[^A-Za-z0-9._\/ -]/_}\",\"action\":\"bypass-ignored\"}" >> "$LOG" 2>/dev/null || true
    echo "[hook-timeout-guard] YANA_TIMEOUT_BYPASS=1 is set but ignored for ${BYPASSED_HOOK##*/}: it protects the signing key and the hook wiring." >&2
  else
    echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"${BYPASSED_HOOK//[^A-Za-z0-9._\/ -]/_}\",\"action\":\"bypass\"}" >> "$LOG" 2>/dev/null || true
    echo "[hook-timeout-guard] WARNING: YANA_TIMEOUT_BYPASS=1 is set, so ${BYPASSED_HOOK##*/} was skipped for this call (logged to .claude/state/hook-timeouts.log)." >&2
    exit 0
  fi
fi

# Read stdin (tool event payload)
if ! TMP_INPUT=$(mktemp 2>/dev/null) || [[ -z "$TMP_INPUT" ]]; then
  [[ "$PROTECTED" == "1" ]] && deny_protected "cannot create a temp file for the hook input"
  echo "[hook-timeout-guard] WARNING: mktemp failed, guarded hook did NOT run: ${GUARDED:-none}" >&2
  exit 0
fi
trap 'rm -f "$TMP_INPUT"' EXIT
if ! cat > "$TMP_INPUT"; then
  [[ "$PROTECTED" == "1" ]] && deny_protected "cannot read the hook input"
fi

TOOL_NAME=$(python3 -c "import json,sys; d=json.load(open('$TMP_INPUT')); print(d.get('tool_name','unknown'))" 2>/dev/null || echo "unknown")

# If YANA_GUARDED_HOOK is set, we're running as the inner hook — enforce timeout on self
if [[ -n "${YANA_GUARDED_HOOK:-}" ]]; then
  HOOK_SCRIPT="$YANA_GUARDED_HOOK"
  if [[ ! -r "$HOOK_SCRIPT" ]]; then
    # SECURITY FIX (2026-09-06): this used to be a bare `exit 0` — a guarded
    # hook silently never running (wrong path, deleted file, mirror drift
    # between core/.claude/.codex) produced no log line and no stderr output
    # anywhere. Since every deny-capable hook in .claude/settings.json
    # (guard-destructive.sh, tool-proxy-enforcer.sh, giamthi-halt-check.sh,
    # per-tool-circuit-breaker.sh, etc.) is wrapped by this script, a single
    # broken path silently disabled that entire guard with no trace. This is
    # a fail-loud fix only — it does NOT change the fail-open pass-through
    # behavior itself. Fail-closed for deny-capable hooks is deferred:
    # it requires classifying which of the ~39 guarded hooks are actually
    # deny-capable vs. advisory-only, which is a separate, reviewed change.
    [[ "$PROTECTED" == "1" ]] && deny_protected "protected hook not found or unreadable"
    echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"$HOOK_SCRIPT\",\"tool\":\"$TOOL_NAME\",\"action\":\"hook-missing\"}" >> "$LOG" 2>/dev/null || true
    echo "[hook-timeout-guard] WARNING: guarded hook not found or unreadable, guard did NOT run: $HOOK_SCRIPT (tool=$TOOL_NAME)" >&2
    exit 0
  fi

  # BUG FIX (2026-07-04): macOS ships neither `timeout` nor `gtimeout` by
  # default (GNU coreutils isn't installed unless the user ran `brew
  # install coreutils`). Without this fallback, the line below failed
  # with "timeout: command not found" (exit 127) BEFORE $HOOK_SCRIPT was
  # ever invoked — bash treats `timeout N bash script` as one command,
  # and if `timeout` isn't found, none of it runs. Net effect: every
  # guarded hook wrapped by this script (all 15 in .claude/settings.json
  # — guard-destructive.sh, audit-log.sh, token-budget-guard.sh,
  # per-tool-circuit-breaker.sh, etc.) silently never executed on any
  # machine lacking coreutils, with no error surfaced to the session.
  # Confirmed directly: .claude/state/audit-chain.log had zero entries
  # despite a full multi-hour session of tool calls that should each
  # have logged one. Degraded mode (no timeout binary found) still runs
  # the wrapped hook — just without the hard timeout kill — and logs the
  # degradation so it stays discoverable instead of silently recurring.
  TIMEOUT_BIN="$(command -v timeout || command -v gtimeout || true)"

  if [[ -n "$TIMEOUT_BIN" ]]; then
    "$TIMEOUT_BIN" "$TIMEOUT" bash "$HOOK_SCRIPT" "$@" < "$TMP_INPUT"
    EXIT_CODE=$?
  else
    echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"$HOOK_SCRIPT\",\"tool\":\"$TOOL_NAME\",\"action\":\"degraded-no-timeout-binary\"}" >> "$LOG" 2>/dev/null || true
    bash "$HOOK_SCRIPT" "$@" < "$TMP_INPUT"
    EXIT_CODE=$?
  fi

  if [[ "$PROTECTED" == "1" && $EXIT_CODE -ne 0 && $EXIT_CODE -ne 2 ]]; then
    # 124 timeout kill, 125-127 launch failure, 137 SIGKILL, 1 crash: none of these
    # block the tool call unless the exit code is 2.
    deny_protected "protected hook exited $EXIT_CODE instead of 0 or 2"
  fi

  if [[ $EXIT_CODE -eq 124 ]]; then
    echo "{\"ts\":\"$TIMESTAMP\",\"hook\":\"$HOOK_SCRIPT\",\"tool\":\"$TOOL_NAME\",\"timeout\":$TIMEOUT,\"action\":\"killed\"}" >> "$LOG" 2>/dev/null || true
    python3 -c "
import json, sys
print(json.dumps({
  'decision': 'deny',
  'reason': '[hook-timeout-guard] Hook exceeded ${TIMEOUT}s timeout and was killed: $HOOK_SCRIPT',
  'tool': '$TOOL_NAME'
}))
sys.exit(2)
"
  fi
  exit $EXIT_CODE
fi

# Default: pass through (this hook is advisory when not wrapping another hook)
exit 0
