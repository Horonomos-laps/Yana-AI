#!/usr/bin/env python3
"""SessionStart hook: keep a code map of the current git project under
~/.yana-ai/projects/, and tell the session how to ask it.

Never writes into the project, never calls a model, never delays the session
(the build runs detached) and never fails it. Self-contained: the installer
copies this one file to ~/.yana-ai/hooks/.
"""

# Runs under macOS's own Python 3.9 too.
from __future__ import annotations

import hashlib
import json
import os
import shlex
import subprocess
import sys
import time
from pathlib import Path

MAX_CODE_FILES = 5000  # above this a rebuild per session costs too much
CODE_SUFFIXES = {".c", ".cc", ".cpp", ".cs", ".go", ".h", ".java", ".js", ".jsx", ".kt", ".mjs", ".php", ".py",
                 ".rb", ".rs", ".scala", ".sh", ".swift", ".ts", ".tsx", ".vue"}
GIT_TIMEOUT_SECS = 5
BUILD_TIMEOUT_SECS = 900
STALE_LOCK_SECS = BUILD_TIMEOUT_SECS + 60  # a lock older than any build is dead
EXCLUDES = ("tests", "test", "__tests__", "tests.rs", "*_tests.rs", "*_test.*", "test_*", "*.test.*", "*.spec.*",
            ".claude", ".codex", ".cursor", ".agents", "skills")  # mirrors and prose, not code
COPY_DIRS = (".claude", ".codex", ".cursor", ".agents", "skills")


def graphify() -> Path:
    return Path.home() / ".yana-ai" / "tools" / "graphify" / "venv" / "bin" / "graphify"


def git(folder: str, *args: str) -> str:
    try:
        done = subprocess.run(["git", "-C", folder, *args], capture_output=True, text=True, timeout=GIT_TIMEOUT_SECS)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return ""
    return done.stdout if done.returncode == 0 else ""


def project_root(folder: str) -> Path | None:
    """The git project to map, or None when this folder should be left alone."""
    # `git -C ""` would silently mean the current folder.
    top = git(folder, "rev-parse", "--show-toplevel").strip() if folder else ""
    if not top or Path(top).resolve() == Path.home().resolve():
        return None
    names = [Path(name) for name in git(top, "ls-files").splitlines()]
    count = sum(1 for n in names if n.suffix.lower() in CODE_SUFFIXES and not set(COPY_DIRS) & set(n.parts))
    return Path(top) if 0 < count <= MAX_CODE_FILES else None


def store_for(root: Path) -> Path:
    digest = hashlib.sha256(str(root.resolve()).encode()).hexdigest()[:8]
    return Path.home() / ".yana-ai" / "projects" / f"{root.name}-{digest}"


def take_lock(lock: Path) -> bool:
    lock.parent.mkdir(parents=True, exist_ok=True)
    try:
        if time.time() - lock.stat().st_mtime > STALE_LOCK_SECS:
            lock.unlink()
    except FileNotFoundError:
        pass
    try:
        os.close(os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY))
    except FileExistsError:
        return False
    return True


def build(root: Path) -> int:
    store = store_for(root)
    lock = store / "build.lock"
    if not take_lock(lock):
        return 0
    command = [str(graphify()), "extract", str(root), "--code-only", "--out", str(store)]
    for pattern in EXCLUDES:
        command += ["--exclude", pattern]
    env = {**os.environ, "GRAPHIFY_BACKEND": "none", "GRAPHIFY_QUERY_LOG_DISABLE": "1"}
    try:
        with (store / "build.log").open("w") as log:
            return subprocess.run(command, env=env, stdout=log, stderr=log, timeout=BUILD_TIMEOUT_SECS).returncode
    except (OSError, subprocess.TimeoutExpired) as error:
        sys.stderr.write(f"code map build failed for {root}: {error}\n")
        return 1
    finally:
        lock.unlink(missing_ok=True)


def hint(root: Path) -> str:
    graph = store_for(root) / "graphify-out" / "graph.json"
    if not graph.is_file():
        return ""
    tool = f"GRAPHIFY_QUERY_LOG_DISABLE=1 {shlex.quote(str(graphify()))}"
    return (
        f"Code map of this project (tests left out, may lag behind the latest edits). To find where a "
        f"known function or type lives and what calls it, run before searching: {tool} explain <name> "
        f"--graph {shlex.quote(str(graph))}. Open the real file before changing it."
    )


def session_start(payload: str) -> int:
    try:
        folder = str(json.loads(payload).get("cwd") or os.getcwd())
    except (ValueError, AttributeError):
        folder = os.getcwd()
    root = project_root(folder) if graphify().is_file() else None
    if root is None:
        return 0
    text = hint(root)
    subprocess.Popen(
        [sys.executable, str(Path(__file__).resolve()), "--build", str(root)],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True,
    )
    if text:
        sys.stdout.write(json.dumps({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": text}}) + "\n")
    return 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--build"] and len(sys.argv) == 3:
        sys.exit(build(Path(sys.argv[2])))
    sys.exit(session_start(sys.stdin.read()))
