#!/usr/bin/env python3
"""Link this checkout into ~/.local/bin. Never edit the shell profile or the Codex CLI."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
COMMANDS = ("codex-relay", "codex-acc-ls", "codex-nosleep", "codex-tile")
SOURCES = [ROOT / "bin" / name for name in COMMANDS] + [ROOT / "shell/codex-relay.zsh"]


def owns(link: Path, source: Path) -> bool:
    return link.is_symlink() and link.readlink() == source


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "action", nargs="?", default="install", choices=("install", "check", "uninstall")
    )
    action = parser.parse_args().action
    if sys.version_info < (3, 11):
        parser.error("Use Python 3.11 or later.")
    folder = Path.home() / ".local/bin"
    links = {folder / src.name: src for src in SOURCES}
    if action == "uninstall":
        for link, src in links.items():
            if owns(link, src):
                link.unlink()
                print(f"Removed {link}")
        return 0

    for link, src in links.items():
        if not src.is_file() or (src.name in COMMANDS and not os.access(src, os.X_OK)):
            parser.error(f"Missing or non-executable file in this checkout: {src}")
        if owns(link, src):
            continue
        if link.exists() or link.is_symlink():
            parser.error(f"Already exists: {link}. No files changed.")
        if action == "check":
            parser.error(f"Missing link: {link}")

    if action == "check":
        print(f"All {len(links)} links point to {ROOT}.")
        return 0
    folder.mkdir(mode=0o755, parents=True, exist_ok=True)
    created = []
    try:
        for link, src in links.items():
            if not owns(link, src):
                link.symlink_to(src)
                created.append(link)
    except BaseException:
        for link in created:
            if owns(link, links[link]):
                link.unlink()
        raise
    print(f"Installed Codex Relay from {ROOT}. Keep this checkout in place.")
    print('To enable in zsh, run  source "$HOME/.local/bin/codex-relay.zsh"')
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except OSError as exc:
        sys.exit(f"Installation failed. {exc}")
