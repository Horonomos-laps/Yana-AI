#!/usr/bin/env python3
"""Install Yana's protection for every folder, through ~/.claude/settings.json.

Only entries carrying MARKER are ever added or removed; everything else in the
user's settings is left as it is.
"""

# The hook may run under macOS's own Python 3.9.
from __future__ import annotations

import json
import os
import shlex
import shutil
import sys
import tempfile
import time
from fnmatch import fnmatch
from pathlib import Path

MARKER = "# yana-global"
GUARD_TIMEOUT_SECS = 15
NOTICE_TIMEOUT_SECS = 5
DEFAULT_FILE_MODE = 0o600
EVENTS = ("PreToolUse", "SessionStart")
SECRET_NAMES = (".env", ".env.*", "*.env", "*.pem", "*.key", "*.p12", "*.pfx", "id_rsa", "id_ed25519")
SECRET_PATHS = ("*/.ssh/*", "*/.aws/credentials", "*/.aws/config", "*/.kube/config")
TEMPLATE_SUFFIXES = (".example", ".sample", ".template")
BLOCK_EXIT = 2


class SettingsError(Exception):
    pass


def settings_path() -> Path:
    # resolve(): a symlinked settings.json (dotfiles repo) must stay a symlink.
    return (Path.home() / ".claude" / "settings.json").resolve()


def load(path: Path) -> dict:
    if not path.exists():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise SettingsError(f"cannot read {path}: {error}") from error
    hooks = data.get("hooks", {}) if isinstance(data, dict) else None
    if not isinstance(hooks, dict) or not all(isinstance(hooks.get(e, []), list) for e in EVENTS):
        raise SettingsError(f"unexpected shape in {path}")
    return data


def entry(command: str, timeout: int, matcher: str | None = None) -> dict:
    group = {"hooks": [{"type": "command", "command": f"{command} {MARKER}", "timeout": timeout}]}
    return {"matcher": matcher, **group} if matcher else group


def guard_copy() -> Path:
    return Path.home() / ".yana-ai" / "hooks" / "global_install.py"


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


def guard_write() -> int:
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


def secret_hook() -> dict:
    python = shlex.quote(shutil.which("python3") or sys.executable)
    script = shlex.quote(str(guard_copy()))
    warning = "Yana: thieu bo chan file bi mat, file nay KHONG duoc bao ve."
    command = f"if [ -f {script} ]; then exec {python} {script} guard-write; else echo '{warning}' >&2; exit 1; fi"
    return entry(command, GUARD_TIMEOUT_SECS, "Write|Edit|MultiEdit|NotebookEdit")


def wanted(runtime: str) -> dict:
    rt = shlex.quote(runtime)
    warning = "Yana: khong tim thay yana-rt, phien nay KHONG duoc bao ve."
    guard = f"if [ -x {rt} ]; then exec {rt} guard destructive; else echo '{warning}' >&2; exit 1; fi"
    on = json.dumps({"systemMessage": "Yana đang bật: chặn lệnh phá hoại và ghi file bí mật ở mọi thư mục."})
    off = json.dumps({"systemMessage": "CẢNH BÁO: không tìm thấy yana-rt, Yana KHÔNG bảo vệ phiên này."})
    notice = f"if [ -x {rt} ]; then echo {shlex.quote(on)}; else echo {shlex.quote(off)}; fi"
    return {
        "PreToolUse": [entry(guard, GUARD_TIMEOUT_SECS, "Bash|mcp__.*"), secret_hook()],
        "SessionStart": [entry(notice, NOTICE_TIMEOUT_SECS)],
    }


def is_ours(group: object) -> bool:
    hooks = group.get("hooks", []) if isinstance(group, dict) else []
    return any(str(h.get("command", "")).endswith(MARKER) for h in hooks if isinstance(h, dict))


def without_ours(data: dict) -> dict:
    hooks = dict(data.get("hooks", {}))
    for event in EVENTS:
        kept = [g for g in hooks.get(event, []) if not is_ours(g)]
        if kept:
            hooks[event] = kept
        else:
            hooks.pop(event, None)
    rest = {k: v for k, v in data.items() if k != "hooks"}
    return {**rest, "hooks": hooks} if hooks else rest


def save(path: Path, data: dict) -> None:
    if path.exists() and load(path) == data:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = DEFAULT_FILE_MODE
    if path.exists():
        mode = path.stat().st_mode & 0o777
        stamp = time.strftime("%Y%m%dT%H%M%S")
        shutil.copy2(path, path.with_name(f"{path.name}.yana-global-backup-{stamp}"))
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False, encoding="utf-8") as handle:
        json.dump(data, handle, indent=2, ensure_ascii=False)
        handle.write("\n")
    os.chmod(handle.name, mode)
    os.replace(handle.name, path)


def install(path: Path) -> int:
    runtime = shutil.which("yana-rt")
    if not runtime:
        sys.stderr.write("yana-rt is not on PATH; nothing was changed.\n")
        return 1
    data = without_ours(load(path))
    hooks = dict(data.get("hooks", {}))
    for event, groups in wanted(runtime).items():
        hooks[event] = [*hooks.get(event, []), *groups]
    guard_copy().parent.mkdir(parents=True, exist_ok=True)
    if Path(__file__).resolve() != guard_copy().resolve():
        shutil.copyfile(__file__, guard_copy())
    save(path, {**data, "hooks": hooks})
    sys.stdout.write(f"Yana is on for every folder ({path}).\n")
    return 0


def uninstall(path: Path) -> int:
    if path.exists():
        save(path, without_ours(load(path)))
    sys.stdout.write("Yana machine-wide hooks removed.\n")
    return 0


def status(path: Path) -> int:
    hooks = load(path).get("hooks", {})
    on = all(any(is_ours(g) for g in hooks.get(event, [])) for event in EVENTS)
    sys.stdout.write(f"machine-wide protection: {'on' if on else 'off'}\n")
    return 0 if on else 1


def refresh(path: Path) -> int:
    """After an upgrade: update the hooks, but never turn them on by itself."""
    hooks = load(path).get("hooks", {})
    enabled = any(is_ours(g) for event in EVENTS for g in hooks.get(event, []))
    return install(path) if enabled else 0


def main(argv: list[str]) -> int:
    if argv == ["guard-write"]:
        return guard_write()
    actions = {"install": install, "uninstall": uninstall, "status": status, "refresh": refresh}
    if len(argv) != 1 or argv[0] not in actions:
        sys.stderr.write("usage: global_install.py install|uninstall|status|refresh\n")
        return 2
    try:
        return actions[argv[0]](settings_path())
    except (SettingsError, OSError) as error:
        sys.stderr.write(f"{error}\nNothing was changed.\n")
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
