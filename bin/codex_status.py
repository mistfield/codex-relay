"""Transient output owned by Relay. Never write status text into the shell's history."""

from __future__ import annotations

import os
import sys
import time
from pathlib import Path

from codex_accounts_ui import clean, clip, size


def hud_font() -> bool:
    """The private-use glyphs need both an installed font and a kitty symbol map."""
    override = os.getenv("CODEX_HUD_FONT")
    if override is not None:
        return override == "1"
    kitty = os.getenv("KITTY_WINDOW_ID") or "kitty" in os.getenv("TERM", "")
    return bool(kitty and (Path.home() / "Library/Fonts/CodexHUDv4.ttf").is_file())


def status_lines(action, *, awake, width, height, tick=0, color=True, icons=False):
    """Create at most two lines, leaving the last cell free to avoid autowrap."""

    def line(icon, label, tint):
        prefix = icon + "  " if width > 13 else ""
        text = clip(prefix + label, width - 1)
        return f"\033[{tint}m{text}\033[0m" if color and text else text

    rows = []
    if awake and (height > 1 or not action):
        moon = "☾"
        if icons:
            moon = chr(0xE900 + tick // 2 % 12) if action.startswith("checking") else "\ue90c"
        rows.append(line(moon, "no-sleep active", "32"))
    if action.startswith("switching"):
        rows.append(line("✦", action, "36"))
    elif action:
        clock = chr(0xE910 + tick % 288) if icons else "◷◶◵◴"[tick % 4]
        rows.append(line(clock, action, "33"))
    return [row for row in rows if row]


class LaunchStatus:
    """Show one live status between clients. A child never inherits our alternate screen."""

    def __init__(self, *, enabled=True, inline=False):
        self.enabled = bool(
            enabled
            and sys.stdin.isatty()
            and sys.stdout.isatty()
            and sys.stderr.isatty()
            and os.getenv("TERM") != "dumb"
        )
        self.inline = inline
        self.color = "NO_COLOR" not in os.environ
        self.icons = self.enabled and hud_font()
        self.awake = False
        self.visible = False
        self.action = ""
        self.since = 0.0
        self.awake_since = None
        self.previous = None

    def show(self, action):
        if not self.enabled:
            return
        now = time.monotonic()
        if action != self.action or not self.visible:
            self.since = now
        self.action = action
        width, height = size()
        if self.awake and self.awake_since is None and not self.inline:
            self.awake_since = now
        lines = status_lines(
            action,
            awake=self.awake,
            width=width,
            height=1 if self.inline else height,
            tick=int((now - self.since) / 0.125),
            color=self.color,
            icons=self.icons,
        )
        if not lines:
            self.close()
            return
        frame = (width, height, lines)
        if self.previous == frame:
            return
        if self.inline:
            output = "\r\033[2K" + lines[0]
        else:
            # Use absolute rows in a temporary buffer. Never clear shell scrollback.
            enter = "" if self.visible else "\033[?1049h\033[?25l"
            output = enter + "\033[H" + "\033[2;1H".join(row + "\033[K" for row in lines) + "\033[J"
        self.visible = True
        self.previous = frame
        sys.stderr.write(output)
        sys.stderr.flush()

    def switching(self, source="", target=""):
        change = f"  {clean(source)} → {clean(target)}" if source and target else ""
        self.show("switching" + change)

    def close(self):
        if not self.visible:
            return
        sys.stderr.write("\r\033[2K" if self.inline else "\033[?25h\033[?1049l")
        sys.stderr.flush()
        self.visible = False
        self.awake_since = None
        self.previous = None
        self.action = ""

    def launch(self):
        if not self.enabled:
            return
        if self.action.startswith("switching"):
            self.show(self.action)
        elif self.awake and not self.inline:
            self.show("")

    def before_client(self):
        # Count setup time towards the minimum visible interval. Never delay a plain check.
        if self.visible:
            until = self.since + 0.4 if self.action.startswith("switching") else 0
            if self.awake_since is not None:
                until = max(until, self.awake_since + 0.25)
            delay = until - time.monotonic()
            if delay > 0:
                time.sleep(delay)
        self.close()

    def checking(self):
        self.show("checking accounts")
