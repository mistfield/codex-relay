"""One snapshot for the launcher, account list and conversation picker."""

from __future__ import annotations

import contextlib
import fcntl
import json
import math
import os
import re
import subprocess
import tempfile
import time
from pathlib import Path
from typing import NamedTuple

from codex_settings import settings


def short_project_name(path_str: str) -> str:
    path = Path(path_str)
    for label, project in sorted(settings().projects.items(), key=lambda pair: -len(pair[1].parts)):
        if path == project or project in path.parents:
            return label
    if path == Path.home():
        return "~"
    return path.name or path_str


def natural_key(name: str):
    parts = re.split(r"(\d+)", str(name))
    return [int(p) if p.isdigit() else p.lower() for p in parts]


def private_dir(folder: Path) -> Path:
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    if folder.is_symlink() or not folder.is_dir() or folder.stat().st_uid != os.getuid():
        raise OSError(f"Expected a private directory at {folder}")
    if folder.stat().st_mode & 0o077:
        folder.chmod(0o700)
    return folder


def write_private(path: Path, value: str) -> None:
    """Privately publish a complete file. A failed write never replaces a good one."""
    private_dir(path.parent)
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="w", encoding="utf-8", delete=False) as temp:
        try:
            temp.write(value)
            temp.flush()
            os.replace(temp.name, path)
        finally:
            Path(temp.name).unlink(missing_ok=True)


@contextlib.contextmanager
def mutex(folder: Path, name: str = ".select.lock"):
    private_dir(folder)
    fd = os.open(folder / name, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "r+") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        yield


def publish_lock(locks_dir: Path, **entry) -> None:
    pid = os.getpid()
    entry.update(pid=pid, updated_at=time.time())
    write_private(locks_dir / f"{pid}.json", json.dumps(entry, ensure_ascii=False))


def release_lock(locks_dir: Path) -> None:
    (locks_dir / f"{os.getpid()}.json").unlink(missing_ok=True)


def _pid_alive(pid: int) -> bool:
    if not 0 < pid <= 2**31 - 1:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except OSError:
        return False


def live_locks(locks_dir: Path, *, prune: bool = False):
    """Ignore incomplete, orphaned and self-owned relay entries. Listing is read-only."""
    for path in locks_dir.glob("*.json"):
        if path.name.startswith("."):
            continue
        try:
            entry = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(entry, dict):
                continue
            raw_pid = entry.get("pid")
            if type(raw_pid) is not int and not (isinstance(raw_pid, str) and raw_pid.isdecimal()):
                continue
            pid = int(raw_pid)
            entry["pid"] = pid
        except (OSError, TypeError, ValueError, OverflowError):
            continue
        if pid == os.getpid():
            continue
        if not _pid_alive(pid):
            if prune and path.stem == str(pid):
                try:
                    path.unlink(missing_ok=True)
                except OSError:
                    pass
            continue
        yield entry


def waiting_ahead(entries, queued_at: float, max_age: float = 300.0) -> list[dict]:
    now = time.time()
    ahead = []
    for entry in entries:
        if entry.get("account") or entry.get("operation"):
            continue
        try:
            updated = float(entry.get("updated_at") or 0)
            queued = float(entry.get("queued_at") or updated)
            pid = int(entry["pid"])
        except (TypeError, ValueError, OverflowError):
            continue
        if not math.isfinite(updated) or not math.isfinite(queued):
            continue
        if updated > 0 and now - updated > max_age:
            continue
        if (queued, pid) < (queued_at, os.getpid()):
            ahead.append(entry)
    return ahead


def valid_number(value) -> bool:
    return type(value) in (float, int) and abs(value) <= 1e15 and math.isfinite(value)


def valid_windows(prof: dict) -> bool:
    """One-window subscriptions are valid. An empty or malformed response is unknown."""
    windows = [prof[k] for k in ("primary", "secondary") if prof.get(k) is not None]
    if not windows:
        return False
    for win in windows:
        if not isinstance(win, dict):
            return False
        used = win.get("usedPercent")
        if not valid_number(used) or not 0 <= used <= 100:
            return False
        for key in ("resetsAt", "windowDurationMins"):
            value = win.get(key)
            if value is not None and (not valid_number(value) or value < 0):
                return False
    return True


def _verified(prof: dict) -> bool:
    return (
        prof.get("status") == "OK"
        and valid_windows(prof)
        and all(w["usedPercent"] < 100 for w in (prof.get("primary"), prof.get("secondary")) if w)
    )


def _window_left(win: dict | None) -> float:
    # Only used for ordering after valid_windows has excluded missing data.
    return 100 - win["usedPercent"] if win else 100


def verified_ranking(profiles: list[dict], now=None) -> list[dict]:
    now = time.time() if now is None else now

    def rank(prof):
        p, s = prof.get("primary") or {}, prof.get("secondary") or {}
        left, week = _window_left(p), _window_left(s)
        low = left < 3 or week < 2
        reset = p.get("resetsAt") or math.inf
        ticking = left < 100 or reset - now < ((p.get("windowDurationMins") or 300) - 2) * 60
        detail = (0, reset, -week) if ticking else (1, -week, s.get("resetsAt") or math.inf)
        return low, detail, natural_key(prof["name"])

    return sorted((p for p in profiles if _verified(p)), key=rank)


def _project_label(cwd: str) -> str:
    return re.sub(r"[^\w.~-]", "", short_project_name(cwd))[:14]


def _outside_relay(profiles: list[dict], busy: dict[str, str], *, required=False) -> dict[str, str]:
    """Recognize direct CLI windows, without counting probes or lingering daemons."""
    paths = {
        str(Path(p["profile_dir"]).resolve()): str(p["name"])
        for p in profiles
        if p.get("profile_dir") and str(p["name"]) not in busy
    }
    if not paths:
        return {}
    try:
        proc = subprocess.run(
            ["/usr/sbin/lsof", "-nP", "-a", "-c", "/^codex$/", "-u", str(os.getuid()), "-Fpfn"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=1.5,
            text=True,
            errors="replace",
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        if required:
            raise OSError("Could not check open terminal windows. Try again.") from exc
        return {}
    if required and proc.returncode not in (0, 1):
        raise OSError("Could not check open terminal windows. Try again.")

    # A detached app-server can retain the writer lock and a spare tty fd for
    # a while. Only a client with terminal stdin or stdout occupies a window.
    active = {}
    for files in re.split(r"(?m)^p\d+\n", proc.stdout):
        if not re.search(r"(?m)^f[01]\nn/dev/tty", files):
            continue
        profile = re.search(
            r"(?m)^n(.+)/(?:tmp/arg0-[^/]+/codex-arg0[^/]+/\.lock|logs_\d+\.sqlite)$", files
        )
        if profile and profile[1] in paths:
            cwd = re.search(r"(?m)^fcwd\nn(.+)$", files)
            active[paths[profile[1]]] = _project_label(cwd[1]) if cwd else ""
    return active


class Availability(NamedTuple):
    busy: dict[str, str]
    current: str
    reserved: set[str]
    ready: list[dict]


def availability(
    profiles: list[dict],
    locks_dir: Path,
    *,
    queued_at=None,
    external=None,
    excluded=(),
    entries=None,
    now=None,
) -> Availability:
    """Apply the same local occupancy and FIFO policy to every route."""
    now = time.time() if now is None else now
    entries = list(live_locks(locks_dir)) if entries is None else entries
    busy: dict[str, str] = {}
    current = ""
    thread_id = os.getenv("CODEX_THREAD_ID") or os.getenv("CODEX_SESSION_ID")
    for entry in entries:
        name = str(entry.get("account") or "")
        if not name:
            continue
        busy[name] = _project_label(str(entry.get("cwd") or ""))
        if thread_id and entry.get("session_id") == thread_id:
            current = name

    home = os.getenv("CODEX_HOME") or (str(Path.home() / ".codex") if thread_id else "")
    if not current and home:
        for prof in profiles:
            if prof.get("profile_dir") and Path(prof["profile_dir"]).resolve() == Path(home).resolve():
                current = str(prof["name"])
                break
    if current and thread_id:
        busy.setdefault(current, "")
    if external is None:
        external = _outside_relay(profiles, busy)
    for name, label in external.items():
        busy.setdefault(name, label)

    # Existing FIFO waiters get first choice, just as in the normal relay.
    max_age = max(180.0, 2.5 * poll_interval())
    waiting = waiting_ahead(entries, now if queued_at is None else queued_at, max_age)
    blocked = set(busy) | set(excluded)
    ranked = verified_ranking([p for p in profiles if str(p["name"]) not in blocked], now=now)
    reserved = set()
    for waiter in sorted(
        waiting, key=lambda e: (float(e.get("queued_at") or e.get("updated_at") or 0), int(e["pid"]))
    ):
        preferred = waiter.get("pinned_account")
        candidate = next((p for p in ranked if not preferred or str(p["name"]) == preferred), None)
        if candidate is not None:
            reserved.add(str(candidate["name"]))
            ranked.remove(candidate)
        elif waiter.get("reserved_account"):
            reserved.add(str(waiter["reserved_account"]))
    return Availability(busy, current, reserved, ranked)


def poll_interval():
    try:
        return max(1, min(3600, int(os.getenv("CODEX_RELAY_WAIT_POLL_SEC", "120"))))
    except ValueError:
        return 120
