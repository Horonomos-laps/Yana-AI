"""Project scaffolding, engine file copies and terminal output."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import sys
from collections.abc import Callable
from pathlib import Path

from guard_settings import ignore_settings
from sync_codex import sync_codex
from install_antigravity import install_antigravity

REPO_ROOT     = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TEMPLATES_DIR = os.path.join(REPO_ROOT, "policy", "templates")

CLAUDE_COPY_DIRS = (
    ("core/hooks", ".claude/hooks"),
    ("core/commands", ".claude/commands"),
    ("core/agents", ".claude/agents"),
    ("core/skills", ".claude/skills"),
    ("core/rules", ".claude/rules"),
    ("core/scripts", ".claude/scripts"),
    ("core/gates", ".claude/gates"),
    ("gates", ".claude/gates"),
)

# The lite profile keeps what the guards need to run (hooks, rules, scripts, gates)
# and leaves out the 2,000+ skills, the agent personas and the slash commands.
CLAUDE_LITE_SOURCES = frozenset({"core/hooks", "core/rules", "core/scripts", "core/gates", "gates"})

BOLD  = "\033[1m"
GREEN = "\033[32m"
YELLOW = "\033[33m"
RED   = "\033[31m"
CYAN = "\033[36m"
DIM = "\033[2m"
RESET = "\033[0m"

def no_color() -> bool:
    return bool(os.environ.get("YANA_NO_COLOR")) or not sys.stdout.isatty()

def c(code: str, text: str) -> str:
    return text if no_color() else f"{code}{text}{RESET}"

def step(n: int, total: int, label: str) -> None:
    print(f"  {c(CYAN, f'[{n}/{total}]')} {label}")


YANA_AI_IGNORE_DEFAULT = """\
# .yana-aiignore — suppress known-safe findings
# Format: RULE_ID:path/to/file   or   path/glob/**
#
# Examples:
#   CI003:.github/workflows/deploy.yml   # accepted risk
#   SH008:scripts/legacy.sh              # false positive
"""

GITIGNORE_ADDITIONS = """\

# Yana AI
.yana-ai/
.claude/state/
yana-ai-audit.sarif
yana-ai-audit-report.md
"""

def write_if_missing(path: str, content: str, label: str, dry_run: bool) -> bool:
    if os.path.exists(path):
        print(f"     {c(DIM, 'skip')} {label} (already exists)")
        return False
    if dry_run:
        print(f"     {c(YELLOW, 'would write')} {label}")
        return True
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(content)
    print(f"     {c(GREEN, '✓')} {label}")
    return True


def append_if_missing(path: str, content: str, marker: str, label: str, dry_run: bool) -> None:
    existing = ""
    if os.path.exists(path):
        with open(path, encoding="utf-8") as f:
            existing = f.read()
    if marker in existing:
        print(f"     {c(DIM, 'skip')} {label} (already present)")
        return
    if dry_run:
        print(f"     {c(YELLOW, 'would append')} {label}")
        return
    with open(path, "a", encoding="utf-8") as f:
        f.write(content)
    print(f"     {c(GREEN, '✓')} {label}")


def copy_template(src_name: str, dest: str, label: str, dry_run: bool) -> None:
    src = os.path.join(TEMPLATES_DIR, src_name)
    if os.path.exists(dest):
        print(f"     {c(DIM, 'skip')} {label} (already exists)")
        return
    if not os.path.exists(src):
        print(f"     {c(RED, 'missing')} template {src_name}")
        return
    if dry_run:
        print(f"     {c(YELLOW, 'would write')} {label}")
        return
    os.makedirs(os.path.dirname(dest) or ".", exist_ok=True)
    shutil.copy2(src, dest)
    print(f"     {c(GREEN, '✓')} {label}")


def copy_tree(source: Path, destination: Path, dry_run: bool) -> int:
    if not source.exists():
        return 0
    written = 0
    for source_path in sorted(path for path in source.rglob("*") if path.is_file()):
        relative_path = source_path.relative_to(source)
        destination_path = destination / relative_path
        if destination_path.exists() and source_path.read_bytes() == destination_path.read_bytes():
            continue
        written += 1
        if dry_run:
            continue
        destination_path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source_path, destination_path)
    return written


def sync_claude(target: Path, dry_run: bool, profile: str = "full") -> int:
    source_root = Path(REPO_ROOT)
    written = 0
    for source_rel, destination_rel in CLAUDE_COPY_DIRS:
        if profile == "lite" and source_rel not in CLAUDE_LITE_SOURCES:
            continue
        written += copy_tree(
            source_root / source_rel,
            target / destination_rel,
            dry_run,
        )
    written += copy_tree(
        source_root / ".claude-plugin",
        target / ".claude-plugin",
        dry_run,
    )
    return written


def install_supervisor_assets(target: Path, dry_run: bool) -> int:
    assets = ("giamthi-watch.sh", "verify-audit-chain.sh", "verify_audit_chain.py")
    written = 0
    for name in assets:
        source = Path(REPO_ROOT) / "core/scripts" / name
        destination = target / ".claude/scripts" / name
        if destination.exists() and destination.read_bytes() == source.read_bytes():
            continue
        written += 1
        if not dry_run:
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, destination)
    return written


def prepare_project(args: argparse.Namespace, target: str, next_step: Callable[[str], None]) -> None:
    # 1. .yana-aiignore
    next_step(".yana-aiignore")
    write_if_missing(
        os.path.join(target, ".yana-aiignore"),
        YANA_AI_IGNORE_DEFAULT, ".yana-aiignore", args.dry_run
    )

    # 2. .gitignore additions
    next_step(".gitignore — add Yana AI entries")
    append_if_missing(
        os.path.join(target, ".gitignore"),
        GITIGNORE_ADDITIONS, "# Yana AI", ".gitignore additions", args.dry_run
    )
    if args.engine in ("all", "claude") and not args.dry_run:
        ignore_settings(Path(target))

    # 3. MCP template
    next_step(".mcp.recommended.json")
    copy_template(
        "mcp-minimal.json",
        os.path.join(target, ".mcp.recommended.json"),
        ".mcp.recommended.json", args.dry_run
    )

    # 4. CI workflow example
    next_step(".github/workflows/yana-ai-audit.yml")
    wf_src  = os.path.join(REPO_ROOT, ".github", "workflows", "yana-ai-audit.yml")
    wf_dest = os.path.join(target, ".github", "workflows", "yana-ai-audit.yml")
    if os.path.exists(wf_src) and not os.path.exists(wf_dest):
        if args.dry_run:
            print(f"     {c(YELLOW, 'would write')} yana-ai-audit.yml workflow")
        else:
            os.makedirs(os.path.dirname(wf_dest), exist_ok=True)
            shutil.copy2(wf_src, wf_dest)
            print(f"     {c(GREEN, '✓')} .github/workflows/yana-ai-audit.yml")
    elif os.path.exists(wf_dest):
        print(f"     {c(DIM, 'skip')} yana-ai-audit.yml (already exists)")


def install_engines(args: argparse.Namespace, target: str, next_step: Callable[[str], None]) -> None:
    if args.engine in ("all", "claude"):
        next_step(".claude/settings.recommended.json")
        copy_template(
            "claude-settings.json",
            os.path.join(target, ".claude", "settings.recommended.json"),
            ".claude/settings.recommended.json", args.dry_run
        )

        next_step("Claude agents, skills, commands, hooks, rules, and scripts")
        claude_written = sync_claude(Path(target), args.dry_run, args.profile)
        action = "would update" if args.dry_run else "updated"
        print(f"     {c(YELLOW if args.dry_run else GREEN, action)} {claude_written} Claude files")

    if args.engine in ("all", "codex"):
        next_step("Codex agents, skills, commands, hooks, and guidance")
        codex_counts = sync_codex(Path(target), dry_run=args.dry_run)
        codex_written = sum(codex_counts.values())
        action = "would update" if args.dry_run else "updated"
        print(f"     {c(YELLOW if args.dry_run else GREEN, action)} {codex_written} Codex files")

    if args.engine == "antigravity":
        next_step("Antigravity rule and PreToolUse hook")
        try:
            agy_actions = install_antigravity(Path(target), dry_run=args.dry_run)
        except (OSError, ValueError, json.JSONDecodeError) as exc:
            print(f"     {c(RED, '✗')} Antigravity setup stopped: {exc}")
            sys.exit(1)
        for agy_action in agy_actions:
            prefix = "would " if args.dry_run else ""
            print(f"     {c(YELLOW if args.dry_run else GREEN, prefix + agy_action)}")
