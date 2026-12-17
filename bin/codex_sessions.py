"""Project-scoped, read-only local conversation index and keyboard picker."""

from __future__ import annotations

import codecs
import datetime as dt
import json
import os
import re
import select
import sqlite3
import sys
import termios
import time
import tty
from pathlib import Path
from typing import NamedTuple

from codex_accounts_ui import _key, cells, clean, clip, size
from codex_activity import live_locks, short_project_name

UUID = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"
UUID_RE = re.compile(UUID, re.IGNORECASE)
PARENT = re.compile(
    rf"^(?:продолжи (?:работу )?сесси[юи]|continue (?:the )?session)\s*({UUID})(?=\s|$|[.(,])",
    re.IGNORECASE,
)


class Conversation(NamedTuple):
    id: str
    account: str
    profile: Path
    path: Path
    cwd: Path
    title: str
    timestamp: float
    parent: str = ""


def read_meta(path, expected_cwd=None):
    """Only user histories belong in the picker and the active conversation watcher."""
    try:
        with Path(path).open(encoding="utf-8", errors="replace") as f:
            row = json.loads(f.readline(4 * 1024 * 1024))
        if not isinstance(row, dict) or row.get("type") != "session_meta":
            return None, None
        meta = row.get("payload")
        if not isinstance(meta, dict) or meta.get("parent_thread_id") is not None:
            return None, None
        if isinstance(meta.get("source"), dict) or meta.get("thread_source") not in (None, "user"):
            return None, None
        if expected_cwd:
            if meta.get("originator") == "Codex Desktop":
                return None, None
            if meta.get("cwd") and os.path.realpath(meta["cwd"]) != os.path.realpath(expected_cwd):
                return None, None
        sid = str(meta.get("session_id") or meta.get("id") or "").lower()
        return (sid, meta) if UUID_RE.fullmatch(sid) else (None, None)
    except (OSError, ValueError, TypeError, RecursionError):
        return None, None


def _titles(profile):
    titles = {}
    try:
        with (profile / "session_index.jsonl").open(encoding="utf-8", errors="replace") as src:
            for line in src:
                try:
                    record = json.loads(line)
                    name = record.get("thread_name")
                    if isinstance(name, str) and name.strip():
                        titles[str(record["id"]).lower()] = clean(" ".join(name.split()))[:500]
                except (ValueError, KeyError, AttributeError, TypeError):
                    continue
    except OSError:
        pass
    return titles


def _links(profile, ids):
    """Codex sometimes truncates a continuation title before the parent UUID."""
    if not ids:
        return {}
    links = {}
    for db_path in sorted(profile.glob("state_*.sqlite"), reverse=True):
        try:
            db = sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True, timeout=0.1)
            try:
                for sid in ids:
                    # Restrict the lookup to the beginning of an indexed continuation.
                    row = db.execute(
                        "SELECT substr(first_user_message,1,256) FROM threads WHERE id=?", (sid,)
                    ).fetchone()
                    if row and isinstance(row[0], str) and (match := PARENT.match(row[0].strip())):
                        links[sid] = match[1].lower()
            finally:
                db.close()
            break
        except sqlite3.Error:
            continue
    return links


def conversations(profiles, project=None, *, only=None, lookup=None):
    """Match directory boundaries, not project-name prefixes. Never load the full dialogue."""
    root = Path(project).resolve() if project is not None else None
    items = []
    for account, profile, _ in profiles:
        sessions = profile / "sessions"
        if not sessions.is_dir():
            continue
        titles = _titles(profile)
        mask = f"rollout-*-{lookup.lower()}.jsonl" if lookup else "rollout-*.jsonl"
        first = len(items)
        for path in sessions.rglob(mask):
            try:
                if path.is_symlink() or not path.is_file():
                    continue
                sid, meta = read_meta(path)
                if not sid or not path.name.lower().endswith(f"-{sid}.jsonl"):
                    continue
                if lookup and sid != lookup.lower():
                    continue
                cwd = Path(meta.get("cwd") or "")
                if not cwd.is_absolute():
                    continue
                cwd = cwd.resolve()
                if root and cwd != root and root not in cwd.parents:
                    continue
                title = titles.get(sid) or clean(meta.get("title")) or f"Conversation {sid[:8]}"
                parent = PARENT.match(title)
                items.append(
                    Conversation(
                        sid,
                        account,
                        profile,
                        path,
                        cwd,
                        title,
                        path.stat().st_mtime,
                        parent[1].lower() if parent else "",
                    )
                )
            except (OSError, ValueError, TypeError, RuntimeError):
                continue
        links = _links(
            profile,
            [
                r.id
                for r in items[first:]
                if not r.parent
                and r.title.casefold().startswith(
                    ("продолжи сесси", "продолжи работу сесси", "continue session")
                )
            ],
        )
        for i in range(first, len(items)):
            row = items[i]
            if row.id in links:
                items[i] = row._replace(parent=links[row.id])

    # If a local backup contains a second copy, prefer the most recently updated one.
    # A manually selected account still gets its own copy.
    items.sort(key=lambda row: row.timestamp)
    by_id = {row.id: row for row in items}
    items = list({row.id: row for row in items if not only or row.account == only}.values())
    for i, row in enumerate(items):
        if not row.parent:
            continue
        seen = {row.id}
        origin = row
        while origin.parent in by_id and origin.parent not in seen:
            seen.add(origin.parent)
            origin = by_id[origin.parent]
        title = origin.title if not origin.parent else f"Conversation {row.parent[:8]}"
        items[i] = row._replace(title=title)
    return sorted(items, key=lambda row: (-row.timestamp, row.id))


def open_sessions(locks_dir):
    ids = set()
    for row in live_locks(locks_dir):
        for key in ("session_id", "source_session_id", "requested_session_id"):
            if row.get(key):
                ids.add(str(row[key]).lower())
    return ids


def _layout(rows, project, opened, index, query, search, columns, height, color, note=""):
    width = max(1, columns - 1)

    def fit(s):
        return clip(s, width)

    def paint(s, code):
        return f"\033[{code}m{s}\033[0m" if color else s

    count = len(rows)
    label = "Conversations" if width >= 45 else "Resume"
    all_projects = project == "all projects"
    heading = fit(f"{label}  ·  {clean(project)}  ·  {index + 1 if count else 0}/{count}")
    output = [paint(heading, "1")]
    if query or search:
        output.append(fit(f"Search  {query}" + ("_" if search else "")))
    last = (
        "Enter apply  Esc clear" if search else "↑↓ choose  Enter resume  / search  r refresh  q quit"
    )
    if not search and width < cells(last):
        last = "↑↓  Enter  / search  r  q quit"
    if height < 5:
        title = rows[index].title if count else "No conversations"
        return [fit(s) for s in [heading, title, last][: max(1, height)]]

    wide = width >= 58
    detail = []
    if rows and height >= 9:
        row = rows[index]
        day = dt.datetime.fromtimestamp(row.timestamp).strftime("%Y-%m-%d %H:%M")
        meta = f"Acc {row.account}  ·  {day}  ·  {row.id[:8]}"
        if all_projects:
            meta += "  ·  " + clean(row.cwd)
        if row.parent:
            meta += "  ·  continued"
        if row.id in opened:
            meta = "OPEN  ·  " + meta
        detail = ["", fit(meta)]
        if height >= 13:
            rest = row.title
            for _ in range(2 if height >= 15 else 1):
                if not rest:
                    break
                short = clip(rest, width)
                if short.endswith("…") and len(detail) == 2 and height >= 15 and len(rest) > len(short):
                    short = short[:-1]
                detail.append(short)
                rest = rest[len(short) :].lstrip()
    if note:
        detail.append(fit(note))
    head = "  UPDATED       ACC  TITLE" if wide else "  WHEN   ACC  TITLE"
    if height >= 7:
        output.append(paint(fit(head), "2"))
    room = max(1, height - len(output) - len(detail) - 1)
    start = max(0, min(index - room // 2, count - room))
    today = dt.date.today()
    for i in range(start, min(count, start + room)):
        row = rows[i]
        clock = dt.datetime.fromtimestamp(row.timestamp)
        stamp = clock.strftime(
            "%d %b %H:%M" if wide else ("%H:%M" if clock.date() == today else "%d/%m")
        )
        acc = clip(row.account, 3).rjust(3)
        tag = "OPEN  " if row.id in opened else ""
        title = ("↳ " if row.parent else "") + row.title
        if all_projects:
            title = f"{clean(short_project_name(str(row.cwd)))}  ·  {title}"
        line = fit(f"{'> ' if i == index else '  '}{stamp}  {acc}  {tag}{title}")
        output.append(
            paint(line.ljust(len(line) + max(0, width - cells(line))), "7") if i == index else line
        )
    if not rows:
        output.append(fit("No conversations match." if query else "No conversations in this project."))
    output += detail
    return output[: height - 1] + [paint(fit(last), "2")]


def pick(load, project, locks_dir):
    """Browse local titles before checking quotas or changing terminal/power settings."""
    if not (sys.stdin.isatty() and sys.stdout.isatty()) or os.getenv("TERM") == "dumb":
        raise ValueError("Open the conversation picker in a terminal, or use resume <ID>.")
    all_rows = load()
    if not all_rows:
        raise ValueError(f"No local conversations for {project}.")
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    index, query, search, note = 0, "", False, ""
    decoder = codecs.getincrementaldecoder("utf-8")("ignore")
    previous = None
    color = "NO_COLOR" not in os.environ
    opened = open_sessions(locks_dir)
    recheck = time.monotonic() + 1
    try:
        tty.setcbreak(fd)
        sys.stdout.write("\033[?1049h\033[?25l")
        while True:
            if time.monotonic() >= recheck:
                opened = open_sessions(locks_dir)
                recheck = time.monotonic() + 1
            rows = [
                r
                for r in all_rows
                if not query or query.casefold() in f"{r.title} {r.id} {r.account}".casefold()
            ]
            index = min(index, max(0, len(rows) - 1))
            cols, height = size()
            frame = _layout(rows, project, opened, index, query, search, cols, height, color, note)
            if frame != previous:
                sys.stdout.write("\033[H\033[2J" + "\r\n".join(frame))
                sys.stdout.flush()
                previous = frame
            if not select.select([fd], [], [], 0.2)[0]:
                continue
            key = _key(fd)
            note = ""
            if key in (b"", b"\x04", b"\x03"):
                return None
            if search:
                if key in (b"\r", b"\n"):
                    search = False
                elif key == b"\x1b":
                    search, query = False, ""
                elif key in (b"\x7f", b"\x08"):
                    query = query[:-1]
                elif len(key) == 1 and key[0] >= 32:
                    query = (query + clean(decoder.decode(key)))[:160]
                index = 0
                continue
            if key in (b"q", b"Q", b"\x1b"):
                if query and key == b"\x1b":
                    query = ""
                    index = 0
                    continue
                return None
            if key == b"/":
                search = True
                decoder.reset()
            elif key == b"r":
                sid = rows[index].id if rows else None
                all_rows = load()
                opened = open_sessions(locks_dir)
                index = next((i for i, r in enumerate(all_rows) if r.id == sid), 0) if not query else 0
            elif not rows:
                continue
            elif key in (b"\x1b[A", b"\x1bOA", b"k"):
                index = (index - 1) % len(rows)
            elif key in (b"\x1b[B", b"\x1bOB", b"j"):
                index = (index + 1) % len(rows)
            elif key in (b"\x1b[5~", b"\x1b[6~"):
                step = max(1, height - 8) * (-1 if key == b"\x1b[5~" else 1)
                index = min(len(rows) - 1, max(0, index + step))
            elif key in (b"\r", b"\n"):
                if rows[index].id in open_sessions(locks_dir):
                    note = "Already open. Return to that window."
                else:
                    return rows[index]
    finally:
        termios.tcsetattr(fd, termios.TCSAFLUSH, saved)
        sys.stdout.write("\033[?25h\033[?1049l")
        sys.stdout.flush()
