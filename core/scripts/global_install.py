#!/usr/bin/env python3
"""Install Yana's protection for every folder, in each coding tool's own
user-level hook file: Claude Code, Codex, Gemini CLI, Antigravity CLI, Cursor.

Only entries carrying MARKER (or, for Antigravity, the NAMED_SET key) are ever
added or removed; everything else in those files is left as it is.
"""

# Runs under macOS's own Python 3.9 too.
from __future__ import annotations

import json
import os
import shlex
import shutil
import sys
import tempfile
import time
from pathlib import Path

import global_rules  # same folder; Python puts a script's own folder on sys.path

MARKER = "# yana-global"
NAMED_SET = "yana-global"
GUARD_TIMEOUT_SECS = 15
NOTICE_TIMEOUT_SECS = 5
DEFAULT_FILE_MODE = 0o600
SECRET_GUARD = "global_secret_guard.py"
CODE_MAP = "global_graph.py"
RT_MISSING = "Yana: khong tim thay yana-rt, phien nay KHONG duoc bao ve."
# Neutral on purpose: a model that reads "blocks destructive commands" tends to
# refuse on its own, so the hook, not the model's guess, should do the blocking.
ON_TEXT = "Yana đang bảo vệ phiên này."
OFF_TEXT = "CẢNH BÁO: không tìm thấy yana-rt, Yana KHÔNG bảo vệ phiên này."


class SettingsError(Exception):
    pass


def home(*parts: str) -> Path:
    return Path.home().joinpath(*parts)


def guard_copy() -> Path:
    return home(".yana-ai", "hooks", SECRET_GUARD)


def tagged(command: str) -> str:
    return f"{command} {MARKER}"


def group(command: str, timeout: int | None, matcher: str | None = None) -> dict:
    handler = {"type": "command", "command": tagged(command)}
    if timeout:
        handler["timeout"] = timeout
    return {"matcher": matcher, "hooks": [handler]} if matcher else {"hooks": [handler]}


def guard_command(runtime: str, host: str) -> str:
    rt = shlex.quote(runtime)
    return f"if [ -x {rt} ]; then exec {rt} guard destructive --host {host}; else echo '{RT_MISSING}' >&2; exit 1; fi"


def notice_group(runtime: str, on: dict, off: dict) -> dict:
    rt = shlex.quote(runtime)
    command = f"if [ -x {rt} ]; then echo {shlex.quote(json.dumps(on))}; else echo {shlex.quote(json.dumps(off))}; fi"
    return group(command, NOTICE_TIMEOUT_SECS)


def code_map_group() -> dict:
    python = shlex.quote(shutil.which("python3") or sys.executable)
    script = shlex.quote(str(guard_copy().with_name(CODE_MAP)))
    return group(f"if [ -f {script} ]; then exec {python} {script}; fi", GUARD_TIMEOUT_SECS)


def secret_group() -> dict:
    python = shlex.quote(shutil.which("python3") or sys.executable)
    script = shlex.quote(str(guard_copy()))
    warning = "Yana: thieu bo chan file bi mat, file nay KHONG duoc bao ve."
    command = f"if [ -f {script} ]; then exec {python} {script}; else echo '{warning}' >&2; exit 1; fi"
    return group(command, GUARD_TIMEOUT_SECS, "Write|Edit|MultiEdit|NotebookEdit")


def context(text: str) -> dict:
    return {"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": text}}


def claude_hooks(runtime: str) -> dict:
    return {
        "PreToolUse": [group(guard_command(runtime, "claude"), GUARD_TIMEOUT_SECS, "Bash|mcp__.*"), secret_group()],
        "SessionStart": [notice_group(runtime, {"systemMessage": ON_TEXT}, {"systemMessage": OFF_TEXT}), code_map_group()],
    }


def codex_hooks(runtime: str) -> dict:
    return {
        "PreToolUse": [group(guard_command(runtime, "codex"), GUARD_TIMEOUT_SECS, "Bash")],
        "SessionStart": [notice_group(runtime, context(ON_TEXT), context(OFF_TEXT)), code_map_group()],
    }


def gemini_hooks(runtime: str) -> dict:
    # No matcher: Gemini names MCP tools its own way, and the guard reads every call.
    # No timeout: Gemini counts it in milliseconds; its default is used.
    return {"BeforeTool": [group(guard_command(runtime, "gemini"), None)]}


def agy_hooks(runtime: str) -> dict:
    # No matcher: Antigravity's task tools can carry commands too.
    return {"PreToolUse": [group(guard_command(runtime, "agy"), None)]}


def cursor_hooks(runtime: str) -> dict:
    entry = {"command": tagged(guard_command(runtime, "cursor")), "timeout": GUARD_TIMEOUT_SECS, "failClosed": True}
    return {"preToolUse": [entry]}


# name, hook file, shape, hooks, is the tool on this machine
TOOLS = (
    ("Claude Code", lambda: home(".claude", "settings.json"), "events", claude_hooks, lambda: True),
    ("Codex", lambda: home(".codex", "hooks.json"), "events", codex_hooks, lambda: home(".codex").is_dir()),
    ("Gemini CLI", lambda: home(".gemini", "settings.json"), "events", gemini_hooks, lambda: bool(shutil.which("gemini"))),
    ("Antigravity CLI", lambda: home(".gemini", "config", "hooks.json"), "named", agy_hooks,
     lambda: bool(shutil.which("agy")) or home(".gemini", "antigravity-cli").is_dir()),
    ("Cursor", lambda: home(".cursor", "hooks.json"), "cursor", cursor_hooks, lambda: home(".cursor").is_dir()),
)


def resolve(path_of) -> Path:
    # resolve(): a symlinked file (dotfiles repo) must stay a symlink.
    return path_of().resolve()


def load(path: Path, shape: str) -> dict:
    if not path.exists():
        return {"version": 1} if shape == "cursor" else {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise SettingsError(f"cannot read {path}: {error}") from error
    if not isinstance(data, dict):
        raise SettingsError(f"unexpected shape in {path}")
    hooks = data.get("hooks", {})
    valid = isinstance(hooks, dict) and all(isinstance(v, list) for v in hooks.values())
    if shape == "named":
        valid = isinstance(data.get(NAMED_SET, {}), dict)
    if not valid:
        raise SettingsError(f"unexpected shape in {path}")
    if shape == "cursor" and data.get("version", 1) != 1:
        raise SettingsError(f"{path} is not a version 1 Cursor hooks file")
    return data


def is_ours(item: object) -> bool:
    if not isinstance(item, dict):
        return False
    handlers = item.get("hooks") if isinstance(item.get("hooks"), list) else [item]
    return any(isinstance(h, dict) and str(h.get("command", "")).endswith(MARKER) for h in handlers)


def without_ours(data: dict, shape: str) -> dict:
    if shape == "named":
        return {k: v for k, v in data.items() if k != NAMED_SET}
    hooks = {}
    for event, items in data.get("hooks", {}).items():
        kept = [i for i in items if not is_ours(i)] if isinstance(items, list) else items
        if kept != []:
            hooks[event] = kept
    rest = {k: v for k, v in data.items() if k != "hooks"}
    return {**rest, "hooks": hooks} if hooks else rest


def with_ours(data: dict, shape: str, wanted: dict) -> dict:
    data = without_ours(data, shape)
    if shape == "named":
        return {**data, NAMED_SET: wanted}
    hooks = dict(data.get("hooks", {}))
    for event, items in wanted.items():
        hooks[event] = [*hooks.get(event, []), *items]
    return {**data, "hooks": hooks}


def has_ours(data: dict, shape: str) -> bool:
    if shape == "named":
        return NAMED_SET in data
    return any(is_ours(i) for items in data.get("hooks", {}).values() if isinstance(items, list) for i in items)


def save(path: Path, shape: str, data: dict) -> None:
    if path.exists() and load(path, shape) == data:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = DEFAULT_FILE_MODE
    if path.exists():
        mode = path.stat().st_mode & 0o777
        shutil.copy2(path, path.with_name(f"{path.name}.yana-global-backup-{time.strftime('%Y%m%dT%H%M%S')}"))
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False, encoding="utf-8") as handle:
        json.dump(data, handle, indent=2, ensure_ascii=False)
        handle.write("\n")
    os.chmod(handle.name, mode)
    os.replace(handle.name, path)


def present() -> list:
    return [tool for tool in TOOLS if tool[4]()]


def install() -> int:
    runtime = shutil.which("yana-rt")
    if not runtime:
        sys.stderr.write("yana-rt is not on PATH; nothing was changed.\n")
        return 1
    # Read every file first, so one unreadable file leaves all of them untouched.
    planned = []
    for name, path_of, shape, hooks, _ in present():
        path = resolve(path_of)
        planned.append((name, path, shape, with_ours(load(path, shape), shape, hooks(runtime))))
    guard_copy().parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(Path(__file__).with_name(SECRET_GUARD), guard_copy())
    shutil.copyfile(Path(__file__).with_name(CODE_MAP), guard_copy().with_name(CODE_MAP))
    for name, path, shape, data in planned:
        save(path, shape, data)
        sys.stdout.write(f"{name}: Yana is on for every folder ({path}).\n")
    for line in global_rules.install():
        sys.stdout.write(line + "\n")
    return 0


def uninstall() -> int:
    existing = [(resolve(p), shape) for _, p, shape, _, _ in TOOLS if resolve(p).exists()]
    cleaned = [(path, shape, without_ours(load(path, shape), shape)) for path, shape in existing]
    for path, shape, data in cleaned:
        save(path, shape, data)
    global_rules.uninstall()
    sys.stdout.write("Yana machine-wide hooks and rules removed.\n")
    return 0


def status() -> int:
    states = [(name, has_ours(load(resolve(p), shape), shape)) for name, p, shape, _, _ in present()]
    states.append(("Shared rules", global_rules.installed()))
    for name, on in states:
        sys.stdout.write(f"{name}: machine-wide protection {'on' if on else 'off'}\n")
    if any(name == "Codex" and on for name, on in states):
        sys.stdout.write("Codex runs a hook only after you trust it: open codex, type /hooks, press t.\n")
    return 0 if all(on for _, on in states) else 1


def refresh() -> int:
    """After an upgrade: update the hooks, but never turn them on by itself."""
    enabled = any(has_ours(load(resolve(p), shape), shape) for _, p, shape, _, _ in TOOLS if resolve(p).exists())
    return install() if enabled else 0


def main(argv: list[str]) -> int:
    actions = {"install": install, "uninstall": uninstall, "status": status, "refresh": refresh}
    if len(argv) != 1 or argv[0] not in actions:
        sys.stderr.write("usage: global_install.py install|uninstall|status|refresh\n")
        return 2
    try:
        return actions[argv[0]]()
    except (SettingsError, OSError) as error:
        sys.stderr.write(f"{error}\nNothing was changed.\n")
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
