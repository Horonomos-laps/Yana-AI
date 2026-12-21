"""Regression tests for `yana-ai install`: default guards, lite profile, safe settings.json."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

try:
    import yaml
except ImportError:  # guard_installer needs PyYAML; without it these tests cannot run
    raise unittest.SkipTest("PyYAML is required by guard_installer.py")

ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "core/scripts/install_project.py"
INDEX = ROOT / "guards/index.yml"
sys.path.insert(0, str(ROOT / "core/scripts"))
from install_project import DEFAULT_GUARDS, GUARDS_FAILED_EXIT  # noqa: E402

INSTALL_TIMEOUT_S = 180
HOOK_TIMEOUT_S = 30
DESTRUCTIVE = {"tool_name": "Bash", "tool_input": {"command": "rm -rf ./data"}, "session_id": "t"}
HARMLESS = {"tool_name": "Bash", "tool_input": {"command": "ls -la"}, "session_id": "t"}
LEGACY_COMMAND = "bash .claude/hooks/guard-destructive.sh"
# Hook events Claude Code accepts. A guard typed "unknown" must never be written as a key.
VALID_EVENTS = {"PreToolUse", "PostToolUse", "Stop", "UserPromptSubmit", "SessionStart", "PreCompact",
                "SubagentStop", "SubagentStart", "Notification", "SessionEnd", "PermissionRequest"}
NEEDS_HOOK_RUNTIME = unittest.skipIf(shutil.which("jq") is None and shutil.which("yana-rt") is None,
                                     "guard hooks need jq or yana-rt")


def run_install(target: Path, *extra: str, engine: str = "claude") -> subprocess.CompletedProcess:
    env = dict(os.environ, YANA_NO_COLOR="1")
    return subprocess.run(
        [sys.executable, str(INSTALLER), str(target), "--no-audit", "--supervisor", "skip",
         "--engine", engine, *extra],
        capture_output=True, text=True, timeout=INSTALL_TIMEOUT_S, env=env,
    )


def run_hook(target: Path, hook: str, payload: dict) -> subprocess.CompletedProcess:
    env = dict(os.environ, CLAUDE_PROJECT_DIR=str(target))
    return subprocess.run(
        ["bash", str(target / ".claude/hooks" / hook)],
        input=json.dumps(payload), capture_output=True, text=True, timeout=HOOK_TIMEOUT_S,
        cwd=target, env=env,
    )


def load(settings_path: Path) -> dict:
    return json.loads(settings_path.read_text(encoding="utf-8"))


def commands(settings_path: Path) -> list[str]:
    found: list[str] = []
    for groups in load(settings_path).get("hooks", {}).values():
        for group in groups:
            found.extend(h["command"] for h in group.get("hooks", []))
    return found


def hook_files(settings_path: Path) -> set[str]:
    return {Path(cmd.split()[-1].strip('"')).stem for cmd in commands(settings_path)}


class InstallProjectTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.target = Path(self._tmp.name)
        self.settings = self.target / ".claude/settings.json"

    def seed_settings(self, content: bytes | str) -> None:
        self.settings.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, str):
            content = content.encode("utf-8")
        self.settings.write_bytes(content)

    # ---- what gets registered -------------------------------------------------------

    def test_default_registers_exactly_the_default_guards(self) -> None:
        result = run_install(self.target, "--profile", "lite")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(hook_files(self.settings), set(DEFAULT_GUARDS))
        self.assertIn("Guards are registered", result.stdout)
        self.assertNotIn("NO hook is active", result.stdout)

    def test_hook_commands_use_the_project_dir_variable(self) -> None:
        run_install(self.target, "--profile", "lite")
        for command in commands(self.settings):
            self.assertIn("${CLAUDE_PROJECT_DIR}/.claude/hooks/", command)

    def test_db_and_api_guards_only_match_bash(self) -> None:
        run_install(self.target, "--profile", "lite")
        pre = load(self.settings)["hooks"]["PreToolUse"]
        for name in ("db-protect", "api-destruct-guard"):
            matchers = [g.get("matcher") for g in pre
                        if any(name in h["command"] for h in g["hooks"])]
            self.assertEqual(matchers, ["Bash"], name)

    def test_guards_flag_registers_more_and_only_valid_events(self) -> None:
        self.seed_settings(json.dumps({"permissions": {"allow": ["Bash(ls:*)"]}}))
        result = run_install(self.target, "--profile", "lite", "--guards")
        self.assertEqual(result.returncode, 0, result.stderr)
        registered = hook_files(self.settings)
        self.assertTrue(set(DEFAULT_GUARDS) <= registered)
        self.assertGreater(len(registered), len(DEFAULT_GUARDS))
        self.assertLessEqual(set(load(self.settings)["hooks"]), VALID_EVENTS)
        self.assertEqual(load(self.settings)["permissions"], {"allow": ["Bash(ls:*)"]})

    def test_no_guards_registers_nothing_and_says_so(self) -> None:
        result = run_install(self.target, "--profile", "lite", "--no-guards")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.settings.exists())
        self.assertIn("No new hooks registered", result.stdout)

    def test_guards_and_no_guards_together_are_rejected(self) -> None:
        result = run_install(self.target, "--guards", "--no-guards")
        self.assertEqual(result.returncode, 2)
        self.assertIn("not allowed with", result.stderr)

    def test_codex_only_install_registers_no_claude_guards(self) -> None:
        result = run_install(self.target, "--profile", "lite", engine="codex")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.settings.exists())
        # The lite filter applies only to Claude. Keep commands and regular Codex skills.
        skills = self.target / ".agents/skills"
        self.assertTrue((skills / "yana-command-verify/SKILL.md").is_file())
        self.assertTrue((skills / "architecture/SKILL.md").is_file())

    def test_dry_run_writes_nothing_and_claims_no_protection(self) -> None:
        result = run_install(self.target, "--profile", "lite", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((self.target / ".claude").exists())
        self.assertIn("Dry run", result.stdout)
        self.assertNotIn("Guards active", result.stdout)

    def test_lite_profile_skips_skills_agents_and_commands(self) -> None:
        run_install(self.target, "--profile", "lite")
        claude = self.target / ".claude"
        self.assertTrue((claude / "hooks/guard-destructive.sh").is_file())
        self.assertTrue((claude / "rules").is_dir())
        for skipped in ("skills", "agents", "commands"):
            self.assertFalse((claude / skipped).exists(), skipped)

    def test_default_guards_exist_with_a_valid_event_in_the_index(self) -> None:
        guards = yaml.safe_load(INDEX.read_text(encoding="utf-8"))["guards"]
        for name in DEFAULT_GUARDS:
            self.assertIn(name, guards)
            self.assertIn(guards[name]["hook_type"], VALID_EVENTS, name)
            self.assertTrue((ROOT / "core/hooks" / guards[name]["file"]).is_file(), name)

    # ---- the installed guards actually run ------------------------------------------

    @NEEDS_HOOK_RUNTIME
    def test_default_guard_blocks_destructive_and_allows_harmless(self) -> None:
        run_install(self.target, "--profile", "lite")
        blocked = run_hook(self.target, "guard-destructive.sh", DESTRUCTIVE)
        self.assertEqual(blocked.returncode, 2, blocked.stdout + blocked.stderr)
        self.assertIn("deny", blocked.stdout)
        allowed = run_hook(self.target, "guard-destructive.sh", HARMLESS)
        self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)

    @NEEDS_HOOK_RUNTIME
    def test_registered_command_still_blocks_from_a_subfolder(self) -> None:
        run_install(self.target, "--profile", "lite")
        command = next(c for c in commands(self.settings) if "guard-destructive" in c)
        subfolder = self.target / "sub"
        subfolder.mkdir()
        result = subprocess.run(
            ["bash", "-c", command], input=json.dumps(DESTRUCTIVE), capture_output=True, text=True,
            timeout=HOOK_TIMEOUT_S, cwd=subfolder, env=dict(os.environ, CLAUDE_PROJECT_DIR=str(self.target)),
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)

    def test_default_guards_exit_zero_on_harmless_input(self) -> None:
        run_install(self.target, "--profile", "lite")
        for name in DEFAULT_GUARDS:
            result = run_hook(self.target, f"{name}.sh", HARMLESS)
            self.assertEqual(result.returncode, 0, f"{name}: {result.stdout}{result.stderr}")

    # ---- settings.json safety -------------------------------------------------------

    def test_existing_settings_are_merged_and_backed_up(self) -> None:
        original = {"permissions": {"allow": ["Bash(ls:*)"]}, "env": {"KEEP": "1"}}
        self.seed_settings(json.dumps(original))
        result = run_install(self.target, "--profile", "lite")
        self.assertEqual(result.returncode, 0, result.stderr)
        merged = load(self.settings)
        self.assertEqual(merged["permissions"], original["permissions"])
        self.assertEqual(merged["env"], original["env"])
        backup = self.settings.with_name("settings.json.yana-backup")
        self.assertEqual(json.loads(backup.read_text(encoding="utf-8")), original)

    def test_second_install_keeps_the_first_backup_and_changes_nothing(self) -> None:
        original = {"env": {"KEEP": "1"}}
        self.seed_settings(json.dumps(original))
        run_install(self.target, "--profile", "lite")
        first = load(self.settings)
        run_install(self.target, "--profile", "lite")
        self.assertEqual(load(self.settings), first)
        backup = self.settings.with_name("settings.json.yana-backup")
        self.assertEqual(json.loads(backup.read_text(encoding="utf-8")), original)
        self.assertEqual(list(self.settings.parent.glob("*.yana-tmp")), [])

    def test_file_mode_is_kept(self) -> None:
        self.seed_settings(json.dumps({"env": {"TOKEN": "x"}}))
        os.chmod(self.settings, 0o600)
        run_install(self.target, "--profile", "lite")
        self.assertEqual(stat.S_IMODE(self.settings.stat().st_mode), 0o600)

    def test_symlinked_settings_stay_a_link_and_the_target_is_updated(self) -> None:
        real = self.target / "dotfiles/claude-settings.json"
        real.parent.mkdir()
        real.write_text(json.dumps({"env": {"KEEP": "1"}}), encoding="utf-8")
        self.settings.parent.mkdir(parents=True)
        self.settings.symlink_to(real)
        run_install(self.target, "--profile", "lite")
        self.assertTrue(self.settings.is_symlink())
        self.assertEqual(load(real)["env"], {"KEEP": "1"})
        self.assertTrue(hook_files(real))

    def test_old_relative_commands_are_migrated_not_duplicated(self) -> None:
        legacy = {"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": LEGACY_COMMAND}]}]}}
        self.seed_settings(json.dumps(legacy))
        run_install(self.target, "--profile", "lite")
        found = [c for c in commands(self.settings) if "guard-destructive" in c]
        self.assertEqual(len(found), 1, found)
        self.assertNotEqual(found[0], LEGACY_COMMAND)

    def test_blank_settings_file_counts_as_empty(self) -> None:
        for blank in ("", "  \n\n"):
            self.seed_settings(blank)
            result = run_install(self.target, "--profile", "lite")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(hook_files(self.settings))
            self.settings.unlink()

    def test_unreadable_settings_are_never_overwritten(self) -> None:
        broken_cases = {
            "trailing comma": b'{"permissions": {"allow": ["Bash(ls:*)"],},}',
            "null bytes": b"\x00\x00",
            "unbalanced brackets": b"[" * 2000,
            "list instead of object": b"[1, 2]",
            "null": b"null",
            "invalid utf-8": b"\xff\xfe{\x80}",
            "hooks is a list": b'{"hooks": []}',
            "hook group is not an object": b'{"hooks": {"PreToolUse": ["x"]}}',
        }
        for label, broken in broken_cases.items():
            self.seed_settings(broken)
            result = run_install(self.target, "--profile", "lite")
            self.assertEqual(self.settings.read_bytes(), broken, label)
            self.assertEqual(result.returncode, GUARDS_FAILED_EXIT, label)
            self.assertIn("NOT installed", result.stdout, label)
            self.assertIn("not attempted", result.stdout, label)
            self.assertIn("Check existing registrations", result.stdout, label)
            self.assertNotIn("Setup complete", result.stdout, label)

    # ---- .gitignore -----------------------------------------------------------------

    def test_backup_and_temp_files_are_gitignored_even_in_an_older_project(self) -> None:
        (self.target / ".gitignore").write_text("node_modules/\n\n# Yana AI\n.yana-ai/\n", encoding="utf-8")
        run_install(self.target, "--profile", "lite")
        lines = (self.target / ".gitignore").read_text(encoding="utf-8").splitlines()
        self.assertIn(".claude/settings.json.yana-backup", lines)
        self.assertIn(".claude/settings.json.*.yana-tmp", lines)
        self.assertEqual(lines.count(".claude/settings.json.yana-backup"), 1)


if __name__ == "__main__":
    unittest.main()
