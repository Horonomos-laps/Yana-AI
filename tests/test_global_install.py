"""Machine-wide install: only ever exercised against a temporary HOME."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "core" / "scripts" / "global_install.py"
OTHER = {"matcher": "*", "hooks": [{"type": "command", "command": "other-tool"}]}


def run(home: Path, action: str, path: str | None = None) -> subprocess.CompletedProcess:
    # An isolated PATH by default, so the machine's own gemini/agy are never seen.
    env = {**os.environ, "HOME": str(home), "PATH": path or f"{home / 'none'}{os.pathsep}/usr/bin{os.pathsep}/bin"}
    return subprocess.run(
        [sys.executable, str(SCRIPT), action], env=env, capture_output=True, text=True, timeout=30
    )


@pytest.fixture
def home(tmp_path: Path) -> Path:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake = bin_dir / "yana-rt"
    fake.write_text("#!/bin/sh\nexit 2\n")
    fake.chmod(0o755)
    (tmp_path / ".claude").mkdir()
    return tmp_path


def with_rt(home: Path) -> str:
    return f"{home / 'bin'}{os.pathsep}/usr/bin{os.pathsep}/bin"


def settings(home: Path) -> dict:
    return json.loads((home / ".claude" / "settings.json").read_text())


def commands(data: dict, event: str) -> list[str]:
    return [h["command"] for group in data["hooks"].get(event, []) for h in group["hooks"]]


def test_install_keeps_other_hooks_and_settings(home):
    original = {"model": "x", "hooks": {"PreToolUse": [OTHER]}}
    (home / ".claude" / "settings.json").write_text(json.dumps(original))
    assert run(home, "install", with_rt(home)).returncode == 0
    data = settings(home)
    assert data["model"] == "x"
    assert "other-tool" in commands(data, "PreToolUse")
    assert any("guard destructive" in c for c in commands(data, "PreToolUse"))
    assert commands(data, "SessionStart")
    assert list((home / ".claude").glob("settings.json.yana-global-backup-*"))


def test_install_twice_changes_nothing(home):
    run(home, "install", with_rt(home))
    first = (home / ".claude" / "settings.json").read_text()
    run(home, "install", with_rt(home))
    assert (home / ".claude" / "settings.json").read_text() == first


def test_uninstall_restores_original_content(home):
    original = {"hooks": {"PreToolUse": [OTHER]}}
    (home / ".claude" / "settings.json").write_text(json.dumps(original))
    run(home, "install", with_rt(home))
    assert run(home, "uninstall").returncode == 0
    assert settings(home) == original


@pytest.mark.parametrize("bad", ["", "not json", "[]", '{"hooks": []}', '{"hooks": {"PreToolUse": {}}}'])
def test_unreadable_settings_are_left_untouched(home, bad):
    target = home / ".claude" / "settings.json"
    target.write_text(bad)
    assert run(home, "install", with_rt(home)).returncode == 1
    assert target.read_text() == bad


def test_install_refuses_without_runtime(home):
    assert run(home, "install", "/usr/bin:/bin").returncode == 1
    assert not (home / ".claude" / "settings.json").exists()


def test_guard_blocks_then_warns_when_runtime_disappears(home):
    run(home, "install", with_rt(home))
    command = commands(settings(home), "PreToolUse")[0]
    assert subprocess.run(["/bin/sh", "-c", command], input="{}", text=True, timeout=10).returncode == 2
    (home / "bin" / "yana-rt").unlink()
    gone = subprocess.run(["/bin/sh", "-c", command], input="{}", text=True, capture_output=True, timeout=10)
    assert gone.returncode == 1
    assert "KHONG duoc bao ve" in gone.stderr


def guard_write(home: Path, payload: str, **extra: str) -> int:
    run(home, "install", with_rt(home))
    command = commands(settings(home), "PreToolUse")[1]
    env = {**os.environ, "HOME": str(home), **extra}
    done = subprocess.run(["/bin/sh", "-c", command], input=payload, text=True, env=env, capture_output=True, timeout=10)
    return done.returncode


def tool_call(path: str) -> str:
    return json.dumps({"tool_input": {"file_path": path}})


@pytest.mark.parametrize("path", [".env", "a/.ENV.local", "x/key.pem", "~/.ssh/config", "d/../.env", "/" + "a/" * 2000 + ".env"])
def test_secret_files_are_blocked(home, path):
    assert guard_write(home, tool_call(path)) == 2


@pytest.mark.parametrize("path", ["", "src/main.rs", ".env.example", "environment.md"])
def test_ordinary_files_are_allowed(home, path):
    assert guard_write(home, tool_call(path)) == 0


@pytest.mark.parametrize("payload", ["", "not json", "[]", '{"tool_input": 3}', tool_call("a\x00b")])
def test_bad_payload_is_blocked(home, payload):
    assert guard_write(home, payload) == 2


def test_secret_bypass_needs_the_variable(home):
    assert guard_write(home, tool_call(".env"), YANA_SCOPE_OK="1") == 0


def test_refresh_never_enables_by_itself(home):
    assert run(home, "refresh", with_rt(home)).returncode == 0
    assert not (home / ".claude" / "settings.json").exists()


def test_status_reports_both_states(home):
    assert run(home, "status").returncode == 1
    run(home, "install", with_rt(home))
    assert run(home, "status").returncode == 0


def add_tool(home: Path, name: str) -> None:
    tool = home / "bin" / name
    tool.write_text("#!/bin/sh\nexit 0\n")
    tool.chmod(0o755)


def read_json(path: Path) -> dict:
    return json.loads(path.read_text())


def test_other_tools_are_wired_in_their_own_shape(home):
    add_tool(home, "gemini")
    add_tool(home, "agy")
    (home / ".codex").mkdir()
    (home / ".cursor").mkdir()
    gemini = home / ".gemini" / "settings.json"
    agy = home / ".gemini" / "config" / "hooks.json"
    agy.parent.mkdir(parents=True)
    gemini.write_text(json.dumps({"hooks": {"BeforeTool": [OTHER]}, "ide": {"x": 1}}))
    agy.write_text(json.dumps({"someone-else": {"PreToolUse": []}}))
    assert run(home, "install", with_rt(home)).returncode == 0
    assert "--host codex" in commands(read_json(home / ".codex" / "hooks.json"), "PreToolUse")[0]
    gemini_data = read_json(gemini)
    assert gemini_data["ide"] == {"x": 1} and "other-tool" in commands(gemini_data, "BeforeTool")
    assert any("--host gemini" in c for c in commands(gemini_data, "BeforeTool"))
    agy_data = read_json(agy)
    assert "someone-else" in agy_data and "--host agy" in agy_data["yana-global"]["PreToolUse"][0]["hooks"][0]["command"]
    cursor = read_json(home / ".cursor" / "hooks.json")["hooks"]["preToolUse"][0]
    assert cursor["failClosed"] is True and "--host cursor" in cursor["command"]
    assert run(home, "status", with_rt(home)).returncode == 0
    assert run(home, "uninstall", with_rt(home)).returncode == 0
    assert read_json(gemini) == {"hooks": {"BeforeTool": [OTHER]}, "ide": {"x": 1}}
    assert read_json(agy) == {"someone-else": {"PreToolUse": []}}


def test_tools_not_on_the_machine_are_left_alone(home):
    run(home, "install", with_rt(home))
    for path in [".codex/hooks.json", ".gemini/settings.json", ".gemini/config/hooks.json", ".cursor/hooks.json"]:
        assert not (home / path).exists(), path


@pytest.mark.parametrize("bad", ['{"version": 2}', '{"hooks": {"preToolUse": {}}}', "[]"])
def test_unexpected_cursor_file_stops_every_write(home, bad):
    (home / ".cursor").mkdir()
    (home / ".cursor" / "hooks.json").write_text(bad)
    assert run(home, "install", with_rt(home)).returncode == 1
    assert (home / ".cursor" / "hooks.json").read_text() == bad
    assert not (home / ".claude" / "settings.json").exists(), "one bad file must stop all writes"


def test_shared_rules_go_in_as_one_block_and_come_out_clean(home):
    (home / ".codex").mkdir()
    (home / ".gemini").mkdir()
    gemini = home / ".gemini" / "GEMINI.md"
    original = "<!-- other:start -->\nkeep me\n<!-- other:end -->\n"
    gemini.write_text(original)
    run(home, "install", with_rt(home))
    first = gemini.read_text()
    assert "keep me" in first and first.count("<!-- yana-global:start -->") == 1
    assert "# Yana: rules for every folder" in (home / ".claude" / "CLAUDE.md").read_text()
    assert "<!-- yana-global:start -->" in (home / ".codex" / "AGENTS.md").read_text()
    run(home, "install", with_rt(home))
    assert gemini.read_text() == first, "installing twice changes nothing"
    run(home, "uninstall", with_rt(home))
    assert gemini.read_text() == original
    assert (home / ".claude" / "CLAUDE.md").read_text() == ""


def test_a_half_written_block_is_left_as_it_is(home):
    claude_md = home / ".claude" / "CLAUDE.md"
    claude_md.write_text("mine\n<!-- yana-global:end -->\n")
    run(home, "install", with_rt(home))
    assert claude_md.read_text().startswith("<!-- yana-global:start -->")
    assert "mine" in claude_md.read_text()
