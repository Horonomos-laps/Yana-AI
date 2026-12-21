"""Regression tests for both paths to project guard registration."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

import pytest

pytest.importorskip("yaml")
ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "core/scripts"
sys.path.insert(0, str(SCRIPTS))
import guard_installer as guards

PROJECT_HOOKS = "${CLAUDE_PROJECT_DIR}/.claude/hooks/"


def run(script, *args, path=None):
    env = os.environ.copy()
    if path is not None:
        env["PATH"] = str(path)
    return subprocess.run(
        [sys.executable, SCRIPTS / script, *args], capture_output=True,
        text=True, env=env, timeout=180,
    )


def project(target, *args, path=None):
    return run("install_project.py", target, "--no-audit", "--supervisor", "skip",
               "--profile", "lite", *args, path=path)


def direct(target, name, action="install", path=None):
    return run("guard_installer.py", action, name, "--target", target, path=path)


def seed(target, command, matcher=""):
    settings = target / ".claude/settings.json"
    settings.parent.mkdir(exist_ok=True)
    group = {"matcher": matcher, "hooks": [{"type": "command", "command": command}]}
    settings.write_text(json.dumps({"hooks": {"PreToolUse": [group]}}))
    return settings


def test_package_includes_guard_index():
    text = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
    wheel = text.split("[tool.hatch.build.targets.wheel.force-include]", 1)[1].split("\n[", 1)[0]
    sdist = text.split("[tool.hatch.build.targets.sdist]", 1)[1].split("include =", 1)[1].split("]", 1)[0]
    assert '"guards" = "yana_ai/guards"' in wheel.splitlines()
    assert '"guards/"' in sdist


@pytest.mark.parametrize("old", ["bash .claude/hooks/gitnexus-hook.js",
                                 f'bash "{PROJECT_HOOKS}gitnexus-hook.js"'])
def test_javascript_migration(tmp_path, old):
    settings = seed(tmp_path, old)
    with patch("shutil.which", return_value="/available"):
        guards.cmd_install(argparse.Namespace(target=tmp_path, name="gitnexus-hook"))
    groups = json.loads(settings.read_text())["hooks"]["PreToolUse"]
    commands = [h["command"] for g in groups for h in g["hooks"]]
    assert commands == [f'node "{PROJECT_HOOKS}gitnexus-hook.js"']


def test_without_node(tmp_path):
    (tmp_path / "jq").symlink_to(sys.executable)
    one = direct(tmp_path, "gitnexus-hook", path=tmp_path)
    assert one.returncode == 1
    assert "node" in one.stderr
    settings = tmp_path / ".claude/settings.json"
    assert not settings.exists()
    result = project(tmp_path, "--engine", "claude", "--guards", path=tmp_path)
    assert result.returncode == 0, result.stderr
    assert "node" in result.stdout + result.stderr
    assert ".js" not in settings.read_text()


@pytest.mark.parametrize("mode", ["project", "direct"])
def test_missing_jq(tmp_path, mode):
    settings = seed(tmp_path, "existing")
    before = settings.read_bytes()
    if mode == "project":
        result = project(tmp_path, "--engine", "claude", path=tmp_path)
    else:
        result = direct(tmp_path, "all", path=tmp_path)
    assert result.returncode != 0
    assert "install jq" in (result.stdout + result.stderr).lower()
    assert settings.read_bytes() == before


def test_missing_source_fails_all(tmp_path, monkeypatch):
    monkeypatch.setattr(guards, "HOOKS_SRC", tmp_path / "missing")
    with pytest.raises(SystemExit) as error:
        guards.cmd_install(argparse.Namespace(target=tmp_path, name="all"))
    assert error.value.code == 1


def test_matcher_migration(tmp_path):
    settings = seed(tmp_path, "bash .claude/hooks/db-protect.sh")
    result = direct(tmp_path, "db-protect")
    assert result.returncode == 0, result.stderr
    groups = json.loads(settings.read_text())["hooks"]["PreToolUse"]
    assert [group["matcher"] for group in groups] == ["Bash"]
    assert len(groups[0]["hooks"]) == 1


def test_timeout_wrapper_is_preserved(tmp_path):
    command = (f'YANA_GUARDED_HOOK="{PROJECT_HOOKS}db-protect.sh" '
               f'bash "{PROJECT_HOOKS}hook-timeout-guard.sh"')
    settings = seed(tmp_path, command, "Bash")
    result = direct(tmp_path, "db-protect")
    assert result.returncode == 0, result.stderr
    assert settings.read_text().count("db-protect.sh") == 1
    assert json.loads(settings.read_text())["hooks"]["PreToolUse"][0]["hooks"][0]["command"] == command
    assert "custom" in result.stdout.lower()
    status = run("guard_installer.py", "status", "--target", tmp_path)
    assert "custom" in status.stdout.lower()
    assert direct(tmp_path, "db-protect", "remove").returncode == 0
    assert (tmp_path / ".claude/hooks/db-protect.sh").is_file()


@pytest.mark.parametrize("engine", ["codex", "antigravity"])
def test_reject_guards_without_claude(tmp_path, engine):
    result = project(tmp_path, "--engine", engine, "--guards")
    assert result.returncode == 2
    assert "--guards" in result.stderr and "claude" in result.stderr.lower()
    assert not list(tmp_path.iterdir())


@pytest.mark.parametrize("action", ["install", "remove"])
def test_direct_writes_ignore_backup(tmp_path, action):
    seed(tmp_path, "existing")
    ignore = tmp_path / ".gitignore"
    ignore.write_text("# Yana AI\n.claude/settings.json.*.yana-tmp")
    result = direct(tmp_path, "db-protect", action)
    assert result.returncode == 0, result.stderr
    lines = ignore.read_text().splitlines()
    assert lines.count(".claude/settings.json.yana-backup") == 1
    assert lines.count(".claude/settings.json.*.yana-tmp") == 1
    assert ".claude/state/" in lines


def test_recursion_is_invalid_json(tmp_path):
    settings = seed(tmp_path, "existing")
    before = settings.read_bytes()
    with patch("json.loads", side_effect=RecursionError), pytest.raises(SystemExit) as error:
        guards.load_settings(settings)
    assert error.value.code == 2
    assert settings.read_bytes() == before


def test_guard_lock_spans_read_and_write(tmp_path, monkeypatch):
    fcntl = pytest.importorskip("fcntl")
    args = argparse.Namespace(target=tmp_path, name="db-protect")
    read, write = guards.load_settings, guards.save_settings

    def assert_locked():
        lock = tmp_path / ".claude/state/guard-installer.lock"
        assert lock.exists()
        with lock.open("a") as stream, pytest.raises(BlockingIOError):
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def checked_read(path):
        assert_locked()
        return read(path)

    def checked_write(path, data):
        assert_locked()
        return write(path, data)

    monkeypatch.setattr(guards, "load_settings", checked_read)
    monkeypatch.setattr(guards, "save_settings", checked_write)
    guards.cmd_install(args)
    guards.cmd_remove(args)


def test_installer_works_without_fcntl(tmp_path, monkeypatch):
    import guard_settings

    monkeypatch.setattr(guard_settings, "fcntl", None)
    args = argparse.Namespace(target=tmp_path, name="db-protect")
    guards.cmd_install(args)
    path = tmp_path / ".claude/settings.json"
    assert json.loads(path.read_text())["hooks"]["PreToolUse"][0]["matcher"] == "Bash"
    guards.cmd_remove(args)
    assert json.loads(path.read_text())["hooks"]["PreToolUse"] == []
    assert not (tmp_path / ".claude/state/guard-installer.lock").exists()


def test_four_concurrent_installers_match_one(tmp_path):
    pytest.importorskip("fcntl")
    serial = tmp_path / "serial"
    parallel = tmp_path / "parallel"
    single = direct(serial, "all")
    assert single.returncode == 0, single.stderr
    cmd = [sys.executable, guards.__file__, "install", "all", "--target", parallel]
    processes = [subprocess.Popen(cmd, stdout=subprocess.DEVNULL) for _ in range(4)]
    assert [process.wait(timeout=60) for process in processes] == [0] * 4
    assert (serial / ".claude/settings.json").read_bytes() == (parallel / ".claude/settings.json").read_bytes()
    assert (parallel / ".claude/state/guard-installer.lock").exists()


def test_project_all_reports_missing_source(tmp_path):
    package = tmp_path / "package"
    scripts = package / "core/scripts"
    scripts.mkdir(parents=True)
    for source in SCRIPTS.glob("*.py"):
        shutil.copyfile(source, scripts / source.name)
    shutil.copytree(ROOT / "guards", package / "guards")
    target = tmp_path / "target"
    result = run(scripts / "install_project.py", target, "--engine", "claude",
                 "--no-audit", "--supervisor", "skip", "--guards")
    assert result.returncode != 0
    assert "source hook not found" in result.stdout + result.stderr
    assert "✓ guards registered" not in result.stdout


def test_migration_preserves_unrelated_hooks(tmp_path):
    command = f'bash "{PROJECT_HOOKS}api-destruct-guard.sh"'
    settings = seed(tmp_path, command)
    data = json.loads(settings.read_text())
    groups = data["hooks"]["PreToolUse"]
    groups[0]["hooks"][0]["timeout"] = 42
    groups[0]["hooks"].append({"type": "command", "command": "user"})
    groups.append({"matcher": "Bash", "hooks": [{"type": "command", "command": "other"}]})
    settings.write_text(json.dumps(data))
    assert direct(tmp_path, "api-destruct-guard").returncode == 0
    result = json.loads(settings.read_text())["hooks"]["PreToolUse"]
    assert [h["command"] for h in result[0]["hooks"]] == ["user"]
    assert [h["command"] for h in result[1]["hooks"]] == ["other", command]
    assert result[1]["hooks"][1]["timeout"] == 42
