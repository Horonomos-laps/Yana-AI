#!/usr/bin/env python3
"""yana-ai install [target] — one-command project setup."""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

from guard_settings import JQ_REQUIRED
from install_files import (
    BOLD, DIM, GREEN, RED, REPO_ROOT, YELLOW, c, install_engines, install_supervisor_assets,
    prepare_project, step,
)

SCANNER_PY    = os.path.join(REPO_ROOT, "core/scripts/audit_scanner.py")
GUARD_PY      = os.path.join(REPO_ROOT, "core/scripts/guard_installer.py")
GIAMTHI_PY    = os.path.join(REPO_ROOT, "core/scripts/giamthi_service.py")

GUARDS_FAILED_EXIT = 3  # A guard could not be registered.

DEFAULT_GUARDS = (
    "guard-destructive",
    "db-protect",
    "api-destruct-guard",
    "token-scope-guard",
    "audit-log",
)


def run_audit(target: str) -> dict | None:
    cmd = [sys.executable, SCANNER_PY, target, "--json", "--quiet"]
    r = subprocess.run(cmd, capture_output=True, text=True)
    try:
        return json.loads(r.stdout)
    except Exception:
        return None


def failure_reason(result: subprocess.CompletedProcess) -> str:
    """Pick the line of guard_installer output that explains a failure, not a trailing hint."""
    lines = [ln.strip() for ln in (result.stderr + "\n" + result.stdout).splitlines() if ln.strip()]
    for marker in ("Error:", "⚠"):
        for line in lines:
            if marker in line:
                return line
    return lines[-1] if lines else f"exit code {result.returncode}"


def register_guards(target: str, names: tuple[str, ...]) -> tuple[list[tuple[str, str]], list[str]]:
    """Register guards through guard_installer.py.

    Returns (failures, untried): (name, reason) for each guard that failed, and the guards
    never attempted because settings.json could not be read.
    """
    failures: list[tuple[str, str]] = []
    for index, name in enumerate(names):
        result = subprocess.run(
            [sys.executable, GUARD_PY, "install", name, "--target", target],
            capture_output=True, text=True,
        )
        if result.returncode == 0:
            if result.stderr:
                print(result.stderr, end="", file=sys.stderr)
            for line in result.stdout.splitlines():
                if "custom command" in line:
                    print(line)
            continue
        failures.append((name, failure_reason(result)))
        if result.returncode == 2:
            # settings.json cannot be read: every later guard would fail the same way
            return failures, list(names[index + 1:])
    return failures, []


def guard_step(target: str, names: tuple[str, ...], dry_run: bool) -> bool:
    """Register guards and print the outcome. Returns True when any guard was not installed."""
    if dry_run:
        print(f"     {c(YELLOW, 'would register')} {', '.join(names)} in .claude/settings.json")
        return False
    failures, untried = register_guards(target, names)
    if not failures:
        selection = "eligible guards" if names == ("all",) else ", ".join(names)
        print(f"     {c(GREEN, '✓')} guards registered: {selection}")
        return False
    for guard_name, reason in failures:
        print(f"     {c(YELLOW, '!')} {guard_name} was NOT installed: {reason}")
    if untried:
        print(f"     {c(YELLOW, '!')} not attempted: {', '.join(untried)}")
    print(f"     Fix that, then run: yana-ai guard install <name> --target {shlex.quote(target)}")
    return True


def should_install_supervisor(mode: str) -> bool:
    if mode == "install":
        return True
    if mode == "skip" or not sys.stdin.isatty():
        return False
    answer = input("  Install the OS-level Giám thị supervisor for this project? (y/N) ")
    return answer.strip().lower() in {"y", "yes"}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="yana-ai install",
        description="One-command yana-ai setup for a project",
    )
    parser.add_argument("target", nargs="?", default=".",
                        help="Project directory (default: .)")
    parser.add_argument("--dry-run", action="store_true",
                        help="Show what would be created without writing")
    parser.add_argument("--no-audit", action="store_true",
                        help="Skip initial audit scan")
    guard_mode = parser.add_mutually_exclusive_group()
    guard_mode.add_argument(
        "--guards", action="store_true",
        help="Register EVERY guard that has a Claude Code event (about 50), not just the "
             f"{len(DEFAULT_GUARDS)} default ones: {', '.join(DEFAULT_GUARDS)}")
    guard_mode.add_argument(
        "--no-guards", action="store_true",
        help="Copy the files but register no hook in .claude/settings.json "
             "(nothing is blocked until you run: yana-ai guard install <name>)")
    parser.add_argument(
        "--profile",
        choices=("full", "lite"),
        default="full",
        help="full = hooks, rules, scripts, commands, agents and every skill (default). "
             "lite skips Claude skills, agents and commands. Codex always installs in full.",
    )
    parser.add_argument(
        "--engine",
        choices=("all", "claude", "codex", "antigravity"),
        default="all",
        help="Capability surfaces to install (default: all = claude + codex). "
             "antigravity is opt-in: its PreToolUse hook needs Node and bash",
    )
    parser.add_argument(
        "--supervisor",
        choices=("ask", "install", "skip"),
        default="ask",
        help="OS-level Giám thị setup: ask interactively, install explicitly, or skip (default: ask)",
    )
    args = parser.parse_args()
    if args.guards and args.engine not in ("all", "claude"):
        parser.error("--guards requires --engine claude or --engine all")
    return args


def setup_supervisor(args: argparse.Namespace, target: str, next_step: Callable[[str], None]) -> None:
    next_step("OS-level Giám thị supervisor")
    assets_written = install_supervisor_assets(Path(target), args.dry_run)
    if assets_written:
        action = "would install" if args.dry_run else "installed"
        print(f"     {c(YELLOW if args.dry_run else GREEN, action)} {assets_written} supervisor assets")
    if args.dry_run:
        print(f"     {c(YELLOW, 'would run')} yana-ai giamthi install {target}")
    else:
        result = subprocess.run(
            [sys.executable, GIAMTHI_PY, "install", target],
            capture_output=True,
            text=True,
        )
        if result.returncode == 0:
            print(f"     {c(GREEN, '✓')} supervisor installed and initial scan requested")
        else:
            diagnostic = (result.stderr or result.stdout).strip()
            print(f"     {c(YELLOW, '!')} supervisor setup failed: {diagnostic}")
            print(f"     Retry: yana-ai giamthi repair {target}")



def show_audit(args: argparse.Namespace, target: str) -> None:
    # Initial audit
    if not args.no_audit and not args.dry_run:
        print(c(BOLD, "  Running initial audit…"))
        data = run_audit(target)
        if data:
            score = data.get("score", 0)
            risk  = data.get("risk_level", "?")
            rc    = {"CRITICAL": RED, "HIGH": RED, "MEDIUM": YELLOW, "LOW": GREEN}.get(risk, "")
            print(f"  Initial score: {c(BOLD + rc, f'{score}/100 {risk}')}")
            findings = data.get("findings", [])
            if findings:
                top = findings[:3]
                print("  Top findings:")
                for f in top:
                    print(f"    {c(rc, f['severity'])} {f['id']}  {f.get('file','')}")
                print(f"  Run: yana-ai audit {target}  for full report")
        print()


def show_summary(args: argparse.Namespace, target: str, guards_failed: bool) -> None:
    install_claude = args.engine in ("all", "claude")
    install_guards = install_claude and not args.no_guards
    if guards_failed:
        print(c(YELLOW, "  ! One or more requested guards were NOT installed (see above)."))
    else:
        print(c(GREEN, "  ✓ Setup complete."))
    print()
    print("  Next steps:")
    next_number = 1
    shown_target = shlex.quote(target if target != os.getcwd() else ".")
    if install_claude and args.dry_run:
        print(f"    {next_number}. Dry run: nothing was written and no hook is registered yet.")
        next_number += 1
    elif install_claude and install_guards and not guards_failed:
        print(f"    {next_number}. Guards are registered in .claude/settings.json. "
              "Optional: merge the permissions in .claude/settings.recommended.json")
        next_number += 1
    elif install_claude and guards_failed:
        print(f"    {next_number}. Check existing registrations with yana-ai guard status.")
        next_number += 1
    elif install_claude:
        print(f"    {next_number}. No new hooks registered. Run: yana-ai guard install guard-destructive "
              f"--target {shown_target}")
        next_number += 1
    if args.engine in ("all", "codex"):
        print(f"    {next_number}. Codex support is project-scoped in .codex/ and .agents/skills/")
        next_number += 1
    if args.engine == "antigravity":
        print(f"    {next_number}. Antigravity: shell commands are screened by .agents/hooks.json "
              "(not when agy runs with --dangerously-skip-permissions)")
        next_number += 1
    print(f"    {next_number}. Review .mcp.recommended.json → rename to .mcp.json")
    next_number += 1
    print(f"    {next_number}. Run: yana-ai audit {shown_target}")
    if install_guards and not guards_failed and not args.dry_run:
        next_number += 1
        print(f"    {next_number}. Guards active — check: yana-ai guard status")
    print()
    if guards_failed:
        sys.exit(GUARDS_FAILED_EXIT)  # CI and scripts must not read a guard-less install as success


def main() -> None:
    args = parse_args()
    target = os.path.abspath(args.target)
    install_claude = args.engine in ("all", "claude")
    install_codex = args.engine in ("all", "codex")
    install_agy = args.engine == "antigravity"
    if install_agy and shutil.which("node") is None:
        print(c(RED, "  node not found: the Antigravity PreToolUse hook needs Node to run."))
        sys.exit(1)
    total = 4 + (2 if install_claude else 0) + (1 if install_codex else 0) + (1 if install_agy else 0)
    install_guards = install_claude and not args.no_guards
    if install_guards and not args.dry_run and not shutil.which("jq"):
        print(c(RED, f"Error: {JQ_REQUIRED}"), file=sys.stderr)
        sys.exit(GUARDS_FAILED_EXIT)
    total += 1 if install_guards else 0
    install_supervisor = should_install_supervisor(args.supervisor)
    total += 1 if install_supervisor else 0
    current_step = 0
    guards_failed = False

    def next_step(label: str) -> None:
        nonlocal current_step
        current_step += 1
        step(current_step, total, label)

    print()
    print(c(BOLD, "  yana-ai install") + c(DIM, f" — {target}"))
    if args.dry_run:
        print(c(YELLOW, "  [dry-run mode — no files will be written]"))
    print()

    prepare_project(args, target, next_step)
    install_engines(args, target, next_step)
    # Runtime guards (on by default for Claude; --no-guards opts out)
    if install_guards:
        names = ("all",) if args.guards else DEFAULT_GUARDS
        label = "every guard with a Claude Code event" if args.guards else f"{len(DEFAULT_GUARDS)} default guards"
        next_step(f"runtime guards ({label})")
        guards_failed = guard_step(target, names, args.dry_run)

    if install_supervisor:
        setup_supervisor(args, target, next_step)
    print()
    show_audit(args, target)
    show_summary(args, target, guards_failed)


if __name__ == "__main__":
    main()
