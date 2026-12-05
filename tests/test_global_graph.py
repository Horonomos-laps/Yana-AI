"""Code map hook: temporary HOME and a stand-in graphify only."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "core" / "scripts"))
import global_graph  # noqa: E402


@pytest.fixture
def home(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    tool = tmp_path / "home" / ".yana-ai" / "tools" / "graphify" / "venv" / "bin" / "graphify"
    tool.parent.mkdir(parents=True)
    # Writes the arguments it got where a real build would write the graph.
    tool.write_text('#!/bin/sh\nout=""; prev=""\nfor a in "$@"; do [ "$prev" = --out ] && out="$a"; prev="$a"; done\n'
                    'mkdir -p "$out/graphify-out"; echo "$@" > "$out/graphify-out/graph.json"\n')
    tool.chmod(0o755)
    return tmp_path / "home"


def make_repo(path: Path) -> Path:
    path.mkdir(parents=True)
    (path / "a.py").write_text("def a(): pass\n")
    for args in (["init", "-q"], ["add", "a.py"]):
        subprocess.run(["git", "-C", str(path), *args], check=True, timeout=10)
    return path


@pytest.mark.parametrize("folder", ["", "/nonexistent", "a\x00b", "x" * 65536])
def test_folders_that_are_not_projects_are_skipped(home, folder):
    assert global_graph.project_root(folder) is None


def test_home_itself_is_never_mapped(home):
    make_repo(home / "r")
    subprocess.run(["git", "-C", str(home), "init", "-q"], check=True, timeout=10)
    subprocess.run(["git", "-C", str(home), "add", ".yana-ai"], check=True, timeout=10)
    assert global_graph.project_root(str(home)) is None


def test_huge_project_is_skipped(home, tmp_path, monkeypatch):
    repo = make_repo(tmp_path / "repo")
    monkeypatch.setattr(global_graph, "MAX_CODE_FILES", 0)
    assert global_graph.project_root(str(repo)) is None


def test_build_writes_outside_the_project_and_leaves_tests_out(home, tmp_path):
    repo = make_repo(tmp_path / "repo with space")
    assert global_graph.hint(repo) == ""
    assert global_graph.build(repo) == 0
    graph = global_graph.store_for(repo) / "graphify-out" / "graph.json"
    assert "--code-only" in graph.read_text() and "--exclude tests" in graph.read_text()
    assert sorted(p.name for p in repo.iterdir()) == [".git", "a.py"]
    assert "explain <name>" in global_graph.hint(repo)
    assert not (global_graph.store_for(repo) / "build.lock").exists()


def test_a_running_build_is_not_started_twice(home, tmp_path):
    repo = make_repo(tmp_path / "repo")
    lock = global_graph.store_for(repo) / "build.lock"
    assert global_graph.take_lock(lock) and not global_graph.take_lock(lock)
    os.utime(lock, (0, 0))
    assert global_graph.take_lock(lock), "a dead lock is taken over"


@pytest.mark.parametrize("payload", ["", "not json", "[]", '{"cwd": "/nonexistent"}'])
def test_hook_never_fails_the_session(home, tmp_path, payload):
    done = subprocess.run([sys.executable, global_graph.__file__], input=payload, cwd=str(tmp_path),
                          capture_output=True, text=True, timeout=30)
    assert (done.returncode, done.stdout) == (0, "")


def test_hook_hands_the_session_the_map(home, tmp_path):
    repo = make_repo(tmp_path / "repo")
    global_graph.build(repo)
    done = subprocess.run([sys.executable, global_graph.__file__], input=json.dumps({"cwd": str(repo)}),
                          capture_output=True, text=True, timeout=30)
    assert "graph.json" in json.loads(done.stdout)["hookSpecificOutput"]["additionalContext"]


def test_prose_and_mirrors_do_not_count_against_the_limit(home, tmp_path, monkeypatch):
    repo = make_repo(tmp_path / "repo")
    (repo / "skills").mkdir()
    for name in ["notes.md", "more.md", "skills/s.py"]:
        (repo / name).write_text("x\n")
    subprocess.run(["git", "-C", str(repo), "add", "."], check=True, timeout=10)
    monkeypatch.setattr(global_graph, "MAX_CODE_FILES", 1)
    assert global_graph.project_root(str(repo)) is not None
