"""Width-aware account views for codex acc list. No account selection or API calls."""

from __future__ import annotations

import datetime as dt
import math
import os
import re
import select
import shutil
import sys
import termios
import threading
import time
import tty
import unicodedata
from collections import Counter, deque
from concurrent.futures import ThreadPoolExecutor
from typing import NamedTuple

from codex_activity import Availability, _outside_relay, availability

BOLD, DIM, RED, GREEN, YELLOW, CYAN = "1", "2", "31", "32", "33", "36"
ANSI_RE = re.compile(r"\033\[[0-9;]*m")
MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]


def size() -> tuple[int, int]:
    # COLUMNS from a parent shell can be stale after tiling a terminal.
    try:
        width, height = os.get_terminal_size(sys.stdout.fileno())
        if width and height:
            return width, height
    except (OSError, AttributeError, ValueError):
        pass
    return shutil.get_terminal_size((80, 24))


def clean(value) -> str:
    return "".join(ch for ch in str(value or "") if ch.isprintable())


def cells(text: str) -> int:
    if text.isascii():
        return len(text)
    return sum(
        2 if unicodedata.east_asian_width(ch) in "WF" else 1
        for ch in text
        if not unicodedata.combining(ch)
    )


def clip(text: str, width: int) -> str:
    if width < 1:
        return ""
    if cells(text) <= width:
        return text
    used = 0
    for index, ch in enumerate(text):
        used += cells(ch)
        if used >= width:
            return text[:index] + "…"
    return text


def duration(seconds: float) -> str:
    if seconds <= 0:
        return "now"
    minutes = math.ceil(seconds / 60)
    hours, mins = divmod(minutes, 60)
    days, rem = divmod(hours, 24)
    if days:
        return f"{days}d {rem}h" if rem else f"{days}d"
    if hours:
        return f"{hours}h {mins}m" if mins else f"{hours}h"
    return f"{mins}m"


class Window(NamedTuple):
    left: str = "-"
    relative: str = ""
    local: str = ""
    color: str = DIM


def window(data: dict | None, weekly: bool, now: float) -> Window:
    if not isinstance(data, dict):
        return Window()
    used = data.get("usedPercent")
    if type(used) not in (float, int) or not 0 <= used <= 100:
        return Window()
    left = 100 - int(used)
    color = RED if not left else YELLOW if left <= 25 else GREEN
    result = Window(f"{left}%", color=color)
    reset = data.get("resetsAt")
    if type(reset) not in (float, int) or reset <= 0:
        return result
    try:
        clock = dt.datetime.fromtimestamp(reset)
    except (OSError, ValueError, OverflowError):
        return result
    delta = reset - now
    minutes = data.get("windowDurationMins")
    if type(minutes) not in (int, float) or minutes <= 0:
        minutes = 10080 if weekly else 300
    # The server gives untouched windows a moving reset time until first use.
    if left == 100 and delta >= (minutes - (10 if weekly else 2)) * 60:
        return result
    local = f"{clock.day:02d} {MONTHS[clock.month - 1]} {clock:%H:%M}"
    return Window(result.left, duration(delta), local, color)


def error_hint(row: dict) -> str:
    status = str(row.get("status", ""))
    if status == "NOT LOGGED IN":
        return "Sign in with codex acc login " + clean(row["name"])
    if status == "API KEY":
        return "API key profile. Subscription limits do not apply."
    if status.startswith("ERR"):
        if "timeout" in status.lower() or "timed out" in status.lower():
            return "The limit check timed out. Try again."
        return "Could not fetch rate limits. Try again."
    if status == "UNKNOWN" or (status == "OK" and not (row.get("primary") or row.get("secondary"))):
        return "No usage data returned. Try again."
    if status in {"5H LIMIT", "WEEK LIMIT", "LIMIT"}:
        return {
            "5H LIMIT": "5-hour limit reached.",
            "WEEK LIMIT": "Weekly limit reached.",
            "LIMIT": "Usage limit reached.",
        }[status]
    return ""


class View:
    """One account snapshot shared by the tabs and detail screen."""

    def __init__(
        self, profiles: list[dict], activity: Availability, *, color: bool, now=None, checked_at=None
    ):
        self.profiles = profiles
        self.activity = activity
        self.color = color
        self.names = [str(p["name"]) for p in profiles]
        self.ready = [str(p["name"]) for p in activity.ready]
        self.rows = []
        self.errors = []
        self.pending = sum(p.get("status") == "CHECKING" for p in profiles)
        now = time.time() if now is None else now
        self.checked_at = checked_at if checked_at is not None else now
        self.age = max(0, int(now - self.checked_at))
        for p, name in zip(profiles, self.names):
            status = str(p.get("status") or "UNKNOWN")
            if name in activity.busy:
                state, tint = "BUSY", YELLOW
            elif name in activity.reserved:
                state, tint = "RESERVED", CYAN
            elif status == "CHECKING":
                state, tint = "CHECKING", DIM
            elif name in self.ready:
                state, tint = "READY", GREEN
            elif status in ("5H LIMIT", "WEEK LIMIT", "LIMIT"):
                state, tint = status, RED
            elif status == "NOT LOGGED IN":
                state, tint = "SIGN IN", RED
            elif status == "API KEY":
                state, tint = "API KEY", DIM
            else:
                state, tint = "NO DATA", RED
            if (
                status.startswith("ERR")
                or status == "UNKNOWN"
                or state == "NO DATA"
                or (status == "OK" and not (p.get("primary") or p.get("secondary")))
            ):
                self.errors.append(clean(name))
            self.rows.append(
                {
                    "id": ("*" if name == activity.current else "") + clean(name),
                    "state": state,
                    "tint": tint,
                    "project": clean(activity.busy.get(name)),
                    "plan": clean(p.get("plan")) or "-",
                    "email": clean(p.get("email")) or "-",
                    "short": window(p.get("primary"), False, now),
                    "week": window(p.get("secondary"), True, now),
                }
            )

    def paint(self, value, style):
        return f"\033[{style}m{value}\033[0m" if self.color and style and value.strip() else value

    def table(self, width: int, *, emails=False, wide=False) -> list[str]:
        # Empty columns go away first. Narrow views retain both percentages
        # and, whenever possible, the reset that actually blocks the account.
        reset = "RESET AT" if wide else "RESET IN"
        headers = {
            "id": "ID",
            "state": "STATUS",
            "project": "PROJECT",
            "plan": "PLAN",
            "email": "EMAIL",
            "short": "5H LEFT",
            "week": "WEEK LEFT",
            "sr": reset,
            "wr": reset,
            "back": "BACK AT" if wide else "BACK IN",
        }
        base = ["id", "state"]
        project = ["project"] if any(r["project"] for r in self.rows) else []
        periods = ["short", "sr", "week", "wr"]
        layouts = [
            (base + project + periods, False),
            (base + project + periods, True),
            (base + project + ["short", "week", "back"], True),
            (base + ["short", "week", "back"], True),
            (base + ["short", "week"], True),
            (base, True),
        ]
        if emails:
            layouts = [
                (base + ["plan", "email"], False),
                (["id", "plan", "email"], True),
                (["id", "email"], True),
            ]

        def values(row):
            short, week = row["short"], row["week"]
            sr = short.local if wide else short.relative
            wr = week.local if wide else week.relative
            back = wr if week.left == "0%" else sr if short.left == "0%" else ""
            return {**row, "short": short.left, "week": week.left, "sr": sr, "wr": wr, "back": back}

        data = [values(row) for row in self.rows]
        for keys, compact in layouts:
            labels = dict(headers)
            if compact:
                labels.update(short="5H", week="WEEK", sr="RESET", wr="RESET")
            widths = {k: max([len(labels[k])] + [cells(d[k]) for d in data]) for k in keys}
            widths["id"] = min(widths["id"], max(3, min(18, width // 4)))
            gap = 2 if sum(widths.values()) + 2 * (len(keys) - 1) <= width else 1
            if sum(widths.values()) + gap * (len(keys) - 1) <= width:
                break
        # Long named profiles, e-mail addresses and very small panes.
        excess = sum(widths.values()) + gap * (len(keys) - 1) - width
        if excess > 0:
            widths[keys[-1]] = max(0, widths[keys[-1]] - excess)

        def line(values, colors):
            if width < widths["id"] + gap + 1:
                return clip(values["id"], width)
            fields = []
            for key in keys:
                value = clip(values[key], widths[key])
                padding = " " * (widths[key] - cells(value))
                value = self.paint(value, colors.get(key))
                fields.append(
                    padding + value
                    if key in {"id", "short", "week", "sr", "wr", "back"}
                    else value + padding
                )
            return (" " * gap).join(fields).rstrip()

        output = [self.paint(line(labels, {}), BOLD)]
        for row, d in zip(self.rows, data):
            colors = {
                "id": CYAN if row["id"].startswith("*") else "",
                "state": row["tint"],
                "short": row["short"].color,
                "week": row["week"].color,
                "sr": DIM,
                "wr": DIM,
                "back": DIM,
            }
            output.append(line(d, colors))
        return output

    def footer(self, width: int) -> list[str]:
        if self.pending:
            total = len(self.rows)
            message = f"Checking accounts…  {total - self.pending}/{total}"
            return [self.paint(clip(message, width), DIM)]
        counts = Counter(row["state"] for row in self.rows)
        limited = sum(n for label, n in counts.items() if "LIMIT" in label)
        action = f"Next → {clean(self.ready[0])}" if self.ready else "No ready accounts"
        parts = [action]
        if self.activity.current:
            parts.append("* current")
        for n, label in [
            (len(self.ready), "ready"),
            (counts["BUSY"], "busy"),
            (limited, "limited"),
            (counts["RESERVED"], "reserved"),
        ]:
            if n:
                parts.append(f"{n} {label}")
        while len(parts) > 1 and cells("  ·  ".join(parts)) > width:
            parts.pop()
        note = self.paint(clip(parts[0], width), CYAN if self.ready else DIM)
        if len(parts) > 1:
            note += self.paint("  ·  " + "  ·  ".join(parts[1:]), DIM)
        output = [note]
        if self.errors:
            message = "Limits unavailable for " + ", ".join(self.errors)
            output.append(self.paint(clip(message, width), YELLOW))
        return output

    def details(self, index: int, width: int) -> list[str]:
        d = self.rows[index]
        fields = [
            ("Account", d["id"]),
            ("Status", d["state"]),
            ("Project", d["project"]),
            ("Plan", d["plan"]),
            ("Email", d["email"]),
        ]
        for key, title in [("short", "5h left"), ("week", "Week left")]:
            w = d[key]
            fields.append((title, w.left))
            if w.local:
                fields.append(("Resets", f"{w.local}  ({w.relative})"))
        fields.append(("Note", error_hint(self.profiles[index])))
        lines = []
        for label, value in fields:
            if not value:
                continue
            indent = min(11, max(1, width - 8))
            prefix = self.paint(clip(label, indent - 1).ljust(indent), DIM)
            # Only the per-account detail view may wrap a value, never a list row.
            step = max(1, width - indent)
            while value:
                part = value[:step]
                while len(part) > 1 and cells(part) > step:
                    part = part[:-1]
                lines.append(prefix + (self.paint(part, d["tint"]) if label == "Status" else part))
                value = value[len(part) :]
                prefix = " " * indent
        return lines


def _key(fd: int) -> bytes:
    first = os.read(fd, 1)
    if first != b"\x1b":
        return first
    while len(first) < 16 and select.select([fd], [], [], 0.05)[0]:
        ch = os.read(fd, 1)
        if not ch:
            break
        first += ch
        if len(first) == 2 and ch in (b"[", b"O"):
            continue
        if len(first) == 2 or 0x40 <= ch[0] <= 0x7E:
            break
    return first


def _frame(view, width, height, index, emails, wide, detail):
    """Keep the active row in view even in a short split terminal."""
    tabs = " Limits   [Accounts]" if emails else "[Limits]   Accounts"
    if detail:
        title = f"Account {clean(view.names[index])}"
        if view.names[index] == view.activity.current:
            title += "  ·  current"
        body = view.details(index, width)[1:]
        help_line = "↑↓ accounts   Enter back   r refresh   q quit"
    else:
        title = tabs + "   ·   " + str(len(view.rows)) + " profiles"
        rows = view.table(max(1, width - 2), emails=emails, wide=wide)
        footer = view.footer(width)
        count = max(1, height - len(footer) - 5)
        top = max(0, min(index - count // 2, len(view.rows) - count))
        body = ["  " + rows[0]]
        for i in range(top, min(len(view.rows), top + count)):
            marker = view.paint("> ", CYAN) if i == index else "  "
            body.append(marker + rows[i + 1])
        if height >= 7:
            body += [""] + footer
        times = "w timers" if wide else "w dates"
        help_line = (
            "Tab switch  ↑↓ select  Enter details  "
            + ("" if emails else times + "  ")
            + "r refresh  q quit"
        )
    if not view.pending:
        age = f"{view.age}s" if view.age < 60 else f"{view.age // 60}m"
        info = f"  ·  Checked {age} ago"
        if cells(title + info) <= width:
            title += info
        elif cells(title + f"  {age}") <= width:
            title += f"  {age}"
    if cells(help_line) > width:
        if detail:
            help_line = "↑↓  Enter back  r refresh  q quit"
        else:
            help_line = "Tab  ↑↓  Enter  " + ("" if emails else times + "  ") + "r refresh  q quit"
    if cells(help_line) > width:
        help_line = "q quit  Tab  ↑↓  Enter  w  r"
    lines = [view.paint(clip(title, width), BOLD)]
    if height >= 7:
        lines.append("")
    lines.extend(body[: max(0, height - len(lines) - 1)])
    if height > 1:
        lines.append(view.paint(clip(help_line, width), DIM))
    return lines


def interactive(load, accounts_dir, color: bool) -> None:
    """Keep input active while the app-server probes are in flight."""
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    index = 0
    emails = wide = detail = False
    last_size = None
    view = None
    cancel = threading.Event()
    latest = deque(maxlen=1)
    locks = accounts_dir / ".relay-locks"
    external = {}
    next_external = 0
    next_tick = 0
    wants_refresh = False

    def redraw(rows, checked_at=None, *, force=False):
        nonlocal external, next_external
        if not rows or cancel.is_set():
            return
        if force or time.monotonic() >= next_external:
            external = _outside_relay(rows, {})
            next_external = time.monotonic() + 5
        active = availability(rows, locks, external=external)
        latest.append(View(rows, active, color=color, checked_at=checked_at))

    def refresh():
        redraw(load(accounts_dir, cancel=cancel, progress=redraw), force=True)

    worker = ThreadPoolExecutor(max_workers=1)
    try:
        tty.setcbreak(fd)
        sys.stdout.write("\033[?1049h\033[?25l")
        job = worker.submit(refresh)
        while True:
            if job is not None and job.done():
                job.result()
                job = None
                next_tick = time.monotonic() + 1
            if latest:
                selected = view.names[index] if view else None
                view = latest.pop()
                index = view.names.index(selected) if selected in view.names else 0
                last_size = None
            if job is None and wants_refresh:
                job = worker.submit(refresh)
                wants_refresh = False
            elif job is None and view is not None and time.monotonic() >= next_tick:
                # Recompute local occupancy and countdowns without repeating network requests.
                job = worker.submit(redraw, view.profiles, view.checked_at)
            columns, height = size()
            if last_size != (columns, height):
                last_size = (columns, height)
                width = max(1, columns - 1)
                if view is None:
                    lines = [clip("Checking accounts…", width)]
                else:
                    lines = _frame(view, width, height, index, emails, wide, detail)
                sys.stdout.write("\033[H\033[2J" + "\r\n".join(lines))
                sys.stdout.flush()
            if not select.select([fd], [], [], 0.1 if job else 0.2)[0]:
                continue
            key = _key(fd)
            if key in (b"", b"q", b"Q", b"\x04") or (key == b"\x1b" and not detail):
                break
            if key in (b"\t", b"\x1b[Z", b"\x1b[C", b"\x1b[D", b"\x1bOC", b"\x1bOD"):
                emails, detail = not emails, False
            elif key == b"w":
                wide, emails, detail = not wide, False, False
            elif key == b"r":
                wants_refresh = True
            elif view is None:
                continue
            elif key in (b"\x1b[A", b"\x1bOA", b"k"):
                index = (index - 1) % len(view.rows)
            elif key in (b"\x1b[B", b"\x1bOB", b"j"):
                index = (index + 1) % len(view.rows)
            elif key in (b"\r", b"\n", b"\x1b"):
                detail = not detail
            else:
                continue
            last_size = None
    finally:
        cancel.set()
        termios.tcsetattr(fd, termios.TCSAFLUSH, saved)
        sys.stdout.write("\033[?25h\033[?1049l")
        sys.stdout.flush()
        worker.shutdown(wait=True, cancel_futures=True)


def show(load, accounts_dir) -> int:
    if sys.stdin.isatty() and sys.stdout.isatty() and os.getenv("TERM") != "dumb":
        interactive(load, accounts_dir, color="NO_COLOR" not in os.environ)
    else:
        # Pipes have no keyboard. Do not emit screen controls or wait for input.
        profiles = load(accounts_dir)
        active = availability(profiles, accounts_dir / ".relay-locks")
        width = size()[0] if sys.stdout.isatty() else 512
        print("\n".join(View(profiles, active, color=False).table(width)))
    return 0
