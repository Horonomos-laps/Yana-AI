#!/usr/bin/env python3
"""PreToolUse(Write|Edit) guard used by the machine-wide install: refuses
writes to secret files unless the person set YANA_SCOPE_OK=1 themselves.

Self-contained on purpose: the installer copies this one file to
~/.yana-ai/hooks/ and every tool calls it from there.
"""

# The hook may run under macOS's own Python 3.9.
from __future__ import annotations

import json
import os
import sys
from fnmatch import fnmatch

SECRET_NAMES = (".env", ".env.*", "*.env", "*.pem", "*.key", "*.p12", "*.pfx", "id_rsa", "id_ed25519")
SECRET_PATHS = ("*/.ssh/*", "*/.aws/credentials", "*/.aws/config", "*/.kube/config")
TEMPLATE_SUFFIXES = (".example", ".sample", ".template")
BLOCK_EXIT = 2


def is_secret_path(raw: str) -> bool:
    # Lower-cased: macOS file systems usually ignore case.
    full = os.path.realpath(os.path.expanduser(raw)).lower()
    name = os.path.basename(full)
    if name.endswith(TEMPLATE_SUFFIXES):
        return False
    return any(fnmatch(name, p) for p in SECRET_NAMES) or any(fnmatch(full, p) for p in SECRET_PATHS)


def deny(reason: str) -> int:
    output = {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}
    sys.stdout.write(json.dumps({"hookSpecificOutput": output}) + "\n")
    sys.stderr.write(reason + "\n")
    return BLOCK_EXIT


def main() -> int:
    try:
        tool_input = json.load(sys.stdin)["tool_input"]
        raw = tool_input.get("file_path") or tool_input.get("notebook_path") or ""
        if "\0" in str(raw):
            raise ValueError("null byte in path")
        secret = bool(raw) and is_secret_path(str(raw))
    except (ValueError, KeyError, TypeError, AttributeError):
        return deny("Blocked: the secret-file guard could not read this tool call.")
    if secret and os.environ.get("YANA_SCOPE_OK") != "1":
        return deny(f"Blocked: {raw} looks like a secret file. Set YANA_SCOPE_OK=1 yourself to allow it.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
