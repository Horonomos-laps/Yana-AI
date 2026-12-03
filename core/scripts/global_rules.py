"""Put Yana's shared rules (core/global/YANA.md) into each coding tool's
user-level instruction file, as one marked block. Text outside the block is
never changed, and removing Yana removes only the block.
"""

from __future__ import annotations

import os
import shutil
import tempfile
import time
from pathlib import Path

START = "<!-- yana-global:start -->"
END = "<!-- yana-global:end -->"
SOURCE = Path(__file__).resolve().parent.parent / "global" / "YANA.md"


def targets() -> list:
    """(name, instruction file) for each tool on this machine. Antigravity CLI
    reads the same ~/.gemini/GEMINI.md as Gemini CLI."""
    home = Path.home()
    found = [("Claude Code", home / ".claude" / "CLAUDE.md")]
    if (home / ".codex").is_dir():
        found.append(("Codex", home / ".codex" / "AGENTS.md"))
    if (home / ".gemini").is_dir():
        found.append(("Gemini CLI / Antigravity CLI", home / ".gemini" / "GEMINI.md"))
    return found


def without_block(text: str) -> str:
    start, end = text.find(START), text.find(END)
    if start == -1 or end < start:
        return text
    before, after = text[:start].rstrip("\n"), text[end + len(END):].strip("\n")
    joined = "\n\n".join(part for part in (before, after) if part)
    return f"{joined}\n" if joined else ""


def with_block(text: str, rules: str) -> str:
    rest = without_block(text).rstrip("\n")
    block = f"{START}\n{rules.strip()}\n{END}\n"
    return f"{block}\n{rest}\n" if rest else block


def write(path: Path, text: str) -> None:
    if path.exists() and path.read_text(encoding="utf-8") == text:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        shutil.copy2(path, path.with_name(f"{path.name}.yana-global-backup-{time.strftime('%Y%m%dT%H%M%S')}"))
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False, encoding="utf-8") as handle:
        handle.write(text)
    os.replace(handle.name, path)


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8") if path.exists() else ""


def install() -> list:
    rules = SOURCE.read_text(encoding="utf-8")
    planned = [(name, path, with_block(read(path), rules)) for name, path in targets()]
    for _, path, text in planned:
        write(path, text)
    return [f"{name}: Yana rules in {path}" for name, path, _ in planned]


def uninstall() -> None:
    for _, path in targets():
        if path.exists() and START in read(path):
            write(path, without_block(read(path)))


def installed() -> bool:
    return all(START in read(path) for _, path in targets())
