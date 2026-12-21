#!/usr/bin/env python3
"""Yana AI Guard Installer — runtime control layer hooks for Claude Code projects."""

from __future__ import annotations

import sys
import os
import shutil
import argparse
from pathlib import Path

from guard_settings import (
    JQ_REQUIRED, detach, load_settings, register, registration, save_settings, settings_lock,
)

try:
    import yaml
except ImportError:
    print("Error: PyYAML required. Run: pip install pyyaml", file=sys.stderr)
    sys.exit(3)

SCRIPT_DIR = Path(__file__).parent
REPO_ROOT  = SCRIPT_DIR.parent.parent
GUARDS_DIR = REPO_ROOT / "guards"
INDEX_FILE = GUARDS_DIR / "index.yml"
HOOKS_SRC  = REPO_ROOT / "core" / "hooks"
UNSUPPORTED_HOOK_TYPE = "unknown"  # guards/index.yml marker: no Claude Code event assigned yet

# ── colors ────────────────────────────────────────────────────────────────────

_nc = not sys.stdout.isatty() or bool(os.environ.get("NO_COLOR"))

def _c(code, t): return t if _nc else f"\033[{code}m{t}\033[0m"
def bold(t):   return _c("1", t)
def cyan(t):   return _c("36", t)
def green(t):  return _c("32", t)
def yellow(t): return _c("33", t)
def red(t):    return _c("31", t)
def dim(t):    return _c("2", t)

RISK_COLOR = {"critical": red, "high": yellow, "medium": cyan}

# ── helpers ───────────────────────────────────────────────────────────────────

def load_index() -> dict:
    if not INDEX_FILE.exists():
        print(red(f"Error: guards index not found at {INDEX_FILE}"), file=sys.stderr)
        sys.exit(3)
    with open(INDEX_FILE) as f:
        return yaml.safe_load(f).get("guards", {})


# ── commands ──────────────────────────────────────────────────────────────────

def cmd_list(args: argparse.Namespace) -> None:
    guards = load_index()
    print()
    print(bold(cyan("  Yana AI Guard Installer")) + dim(" — runtime control layer"))
    print()
    print(f"  {bold('NAME'):<22} {dim('HOOK TYPE'):<16} {dim('RISK'):<12} DESCRIPTION")
    print(f"  {'─'*18} {'─'*14} {'─'*10} {'─'*30}")
    for name, meta in guards.items():
        risk = meta.get("risk_level", "")
        colored_risk = RISK_COLOR.get(risk, dim)(risk)
        ht = meta.get("hook_type", "")
        desc = meta.get("description", "")[:50]
        print(f"  {bold(name):<22} {dim(ht):<16} {colored_risk:<20} {dim(desc)}")
    print()
    print(dim("  yana-ai guard install <name>   — install a guard"))
    print(dim("  yana-ai guard install all      — install every guard that has a hook event"))
    print(dim("  yana-ai guard status           — check installed guards"))
    print()


def cmd_status(args: argparse.Namespace) -> None:
    target = Path(args.target or ".").resolve()
    settings = load_settings(target / ".claude/settings.json")
    print(bold(cyan("  Guard Status")) + dim(f"  —  {target}"))
    for name, meta in load_index().items():
        state = registration(settings, meta)
        if state == "absent":
            status = dim("✗ not installed")
        elif state == "custom":
            status = yellow("custom command (kept)")
        elif state == "legacy":
            status = yellow("⚠ outdated command or matcher: run install again")
        else:
            status = green("✓ installed")
        if state != "absent" and not (target / ".claude/hooks" / meta["file"]).is_file():
            status = yellow(f"⚠ {state} registration but script missing")
        print(f"  {bold(name):<22} {status}")
    print(dim("  Run: yana-ai guard install <name>  or  yana-ai guard install all"))


def skip_reason(meta: dict) -> tuple[str, str] | None:
    if meta.get("hook_type") == UNSUPPORTED_HOOK_TYPE:
        return "unsupported", "no hook event assigned in guards/index.yml"
    src = HOOKS_SRC / meta["file"]
    if not src.is_file():
        return "missing_source", f"source hook not found at {src}"
    if src.suffix == ".js" and not shutil.which("node"):
        return "needs_runtime", "node not found, install Node.js to use this guard"
    return None


def select_guards(name: str) -> dict:
    guards = load_index()
    if name != "all" and name not in guards:
        print(red(f"Error: unknown guard '{name}'"), file=sys.stderr)
        sys.exit(1)
    selected = {}
    failed = False
    for key in guards if name == "all" else [name]:
        meta = guards[key]
        reason = skip_reason(meta)
        if reason is None:
            selected[key] = meta
            continue
        category, message = reason
        error = category == "missing_source" or name != "all"
        failed |= error
        prefix = "Error:" if error else "⚠"
        print(f"{prefix} {key} ({category}): {message} — skipped", file=sys.stderr)
    if failed:
        sys.exit(1)
    return selected


def cmd_install(args: argparse.Namespace) -> None:
    target = Path(args.target or ".").resolve()
    path = target / ".claude/settings.json"
    if not shutil.which("jq"):
        print(red(f"Error: {JQ_REQUIRED}"), file=sys.stderr)
        sys.exit(1)
    selected = select_guards(args.name)
    if not selected:
        print(dim("  No guards eligible for registration."))
        return
    print(bold(f"  Installing to: {target}"))
    with settings_lock(path):
        settings = load_settings(path)
        changed = False
        for name, meta in selected.items():
            dst = path.parent / "hooks" / meta["file"]
            state = registration(settings, meta)
            if state in ("absent", "legacy") or not dst.is_file():
                dst.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(HOOKS_SRC / meta["file"], dst)
            if state == "custom":
                print(yellow(f"  {name}: custom command, kept as configured"))
            elif state == "current":
                print(dim(f"  {name} already installed"))
            else:
                register(settings, meta)
                changed = True
        if changed:
            save_settings(path, settings)
            print(green(f"  settings.json updated: {path}"))


def cmd_remove(args: argparse.Namespace) -> None:
    guards = load_index()
    if args.name not in guards:
        print(red(f"Error: unknown guard '{args.name}'"), file=sys.stderr)
        sys.exit(1)
    meta = guards[args.name]
    path = Path(args.target or ".").resolve() / ".claude/settings.json"
    with settings_lock(path):
        settings = load_settings(path)
        detach(settings, meta)
        save_settings(path, settings)
        if registration(settings, meta) == "custom":
            print(yellow(f"  {args.name}: custom command and script kept"))
            return
        hook_file = path.parent / "hooks" / meta["file"]
        if hook_file.exists():
            hook_file.unlink()
        print(green(f"  {args.name} removed"))


# ── main ──────────────────────────────────────────────────────────────────────

USAGE = """
Usage: yana-ai guard <subcommand> [name] [flags]

Subcommands:
  list                 List available guards and their risk levels
  status               Show which guards are installed in this project
  install <name|all>   Install a guard (copy script + register in settings.json)
  remove <name>        Uninstall a guard

Flags:
  --target <path>      Target project directory (default: current directory)
  --no-color           Disable color output

Examples:
  yana-ai guard list
  yana-ai guard status
  yana-ai guard install guard-destructive
  yana-ai guard install all
  yana-ai guard install all --target /path/to/other-project
  yana-ai guard remove truth-gate
"""


def main() -> None:
    parser = argparse.ArgumentParser(prog="yana-ai guard", add_help=False)
    parser.add_argument("subcommand", nargs="?", default="list")
    parser.add_argument("name", nargs="?")
    parser.add_argument("--target")
    parser.add_argument("--no-color", action="store_true")
    parser.add_argument("-h", "--help", action="store_true")
    args = parser.parse_args()

    global _nc
    if args.no_color:
        _nc = True

    if args.help or args.subcommand in ("help", None):
        print(USAGE)
        return

    if args.subcommand in ("install", "remove") and not args.name:
        print(red(f"Error: '{args.subcommand}' requires a name argument."), file=sys.stderr)
        sys.exit(1)

    dispatch = {
        "list":    cmd_list,
        "status":  cmd_status,
        "install": cmd_install,
        "remove":  cmd_remove,
    }

    fn = dispatch.get(args.subcommand)
    if fn is None:
        print(red(f"Error: unknown subcommand '{args.subcommand}'"), file=sys.stderr)
        sys.exit(1)

    fn(args)


if __name__ == "__main__":
    main()
