"""Read, lock and atomically update project guard settings."""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

try:
    import fcntl
except ImportError:
    fcntl = None

JQ_REQUIRED = "jq is required to register guards. Install jq (brew install jq or apt install jq), then retry."
SETTINGS_IGNORE_LINES = (
    ".claude/settings.json.yana-backup",
    ".claude/settings.json.*.yana-tmp",
    ".claude/state/",
)


def ignore_settings(target: Path) -> None:
    path = target / ".gitignore"
    existing = path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""
    present = set(existing.splitlines())
    missing = [line for line in SETTINGS_IGNORE_LINES if line not in present]
    if missing:
        prefix = "" if not existing or existing.endswith("\n") else "\n"
        with path.open("a", encoding="utf-8") as stream:
            stream.write(prefix + "\n".join(missing) + "\n")


@contextmanager
def settings_lock(path: Path) -> Iterator[None]:
    """Lock a stable sibling, since os.replace changes the settings inode."""
    if fcntl is None:
        yield
        return
    state = path.parent / "state"
    state.mkdir(parents=True, exist_ok=True)
    with (state / "guard-installer.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def load_settings(path: Path) -> dict:
    """Read settings.json. A blank file counts as {}; anything unreadable stops the install.

    Never treat a settings file we cannot parse as empty: the next save would overwrite
    the user's permissions and env with only our hooks.
    """
    try:
        text = path.read_text(encoding="utf-8")
        if not text.strip():
            return {}
        data = json.loads(text)
    except FileNotFoundError:
        return {}
    except (json.JSONDecodeError, UnicodeDecodeError, RecursionError, OSError) as exc:
        print(f"Error: {path} could not be read as JSON ({exc}). "
              "Fix it or move it aside. settings.json was left unchanged.", file=sys.stderr)
        sys.exit(2)
    if not isinstance(data, dict) or not hooks_shape_ok(data):
        found = type(data).__name__ if not isinstance(data, dict) else "an unexpected hooks layout"
        print(f"Error: {path} must hold a JSON object with hooks as {{event: [{{hooks: [...]}}]}}, "
              f"found {found}. Fix it or move it aside. settings.json was left unchanged.", file=sys.stderr)
        sys.exit(2)
    return data


def hooks_shape_ok(data: dict) -> bool:
    """True when settings["hooks"] is {event: [ {hooks: [ {...} ]} ]} (or absent)."""
    hooks = data.get("hooks", {})
    if not isinstance(hooks, dict):
        return False
    for groups in hooks.values():
        if not isinstance(groups, list):
            return False
        for group in groups:
            if not isinstance(group, dict) or not isinstance(group.get("hooks", []), list):
                return False
            if not all(isinstance(h, dict) for h in group.get("hooks", [])):
                return False
    return True


def save_settings(path: Path, data: dict) -> None:
    """Write settings.json atomically. Keeps the file mode, follows a symlink, backs up once."""
    path.parent.mkdir(parents=True, exist_ok=True)
    ignore_settings(path.parent.parent)
    real = path.resolve()  # a symlinked settings.json stays a symlink; its target is rewritten
    existed = real.exists()
    if existed:
        backup = path.with_name(path.name + ".yana-backup")
        if not backup.exists():
            shutil.copy2(real, backup)
    fd, temp_name = tempfile.mkstemp(dir=real.parent, prefix=real.name + ".", suffix=".yana-tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(data, f, indent=2)
            f.write("\n")
        if existed:
            shutil.copymode(real, temp_name)
        else:
            os.chmod(temp_name, 0o644)
        os.replace(temp_name, real)
    except BaseException:
        try:
            os.unlink(temp_name)
        except FileNotFoundError:
            pass
        raise


def hook_command(meta: dict) -> str:
    interpreter = "node" if meta["file"].endswith(".js") else "bash"
    return f'{interpreter} "${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{meta["file"]}"'


def known_commands(meta: dict) -> tuple[str, ...]:
    filename = meta["file"]
    return (hook_command(meta), f"bash .claude/hooks/{filename}",
            f'bash "${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{filename}"')


def registration(settings: dict, meta: dict) -> str:
    """Only exact installer commands can be migrated. Leave wrappers alone."""
    managed = known_commands(meta)
    reference = re.compile(re.escape(".claude/hooks/" + meta["file"]) + r"(?![\w./-])")
    state = "absent"
    for event, groups in settings.get("hooks", {}).items():
        for group in groups:
            for hook in group.get("hooks", []):
                cmd = hook.get("command")
                if not isinstance(cmd, str):
                    continue
                if event == meta["hook_type"] and cmd in managed:
                    correct = cmd == managed[0] and group.get("matcher", "") == meta.get("matcher", "")
                    state = "current" if correct and state == "absent" else "legacy"
                elif reference.search(cmd):
                    return "custom"
    return state


def detach(settings: dict, meta: dict) -> list[dict]:
    """Remove managed entries, pruning only groups emptied by this change."""
    groups = settings.get("hooks", {}).get(meta["hook_type"], [])
    managed = known_commands(meta)
    removed = []
    for group in list(groups):
        entries = group.get("hooks", [])
        for hook in list(entries):
            if hook.get("command") in managed:
                entries.remove(hook)
                removed.append(hook)
                if not entries:
                    groups.remove(group)
    return removed


def register(settings: dict, meta: dict) -> None:
    previous = detach(settings, meta)
    entry = previous[0] if previous else {"type": "command"}
    entry["command"] = hook_command(meta)
    groups = settings.setdefault("hooks", {}).setdefault(meta["hook_type"], [])
    matcher = meta.get("matcher", "")
    for group in groups:
        if group.get("matcher", "") == matcher:
            group.setdefault("hooks", []).append(entry)
            return
    groups.append({"matcher": matcher, "hooks": [entry]})
