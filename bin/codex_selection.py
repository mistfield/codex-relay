"""Only the final local check and reservation take the selection lock."""

from __future__ import annotations

import concurrent.futures
import datetime as dt
import os
import sys
import termios
import threading
import time
import tty
from functools import partial
from pathlib import Path

from codex_activity import (
    _outside_relay,
    availability,
    live_locks,
    mutex,
    natural_key,
    poll_interval,
    publish_lock,
    valid_number,
    waiting_ahead,
)
from codex_profiles import (
    _read_cache,
    _signature,
    collect_profiles,
    discover_profiles,
    generation,
    inspect_profile,
)
from codex_sessions import open_sessions


def list_upcoming_resets(profiles, exhausted_until=None, now_ts=None, locked_counts=None):
    """A profile can only be used after every known blocking window clears."""
    now = time.time() if now_ts is None else now_ts
    results = []
    for row in profiles:
        name = row["name"]
        if (locked_counts or {}).get(name):
            continue
        status = row.get("status", "")
        if status not in ("OK", "5H LIMIT", "WEEK LIMIT", "LIMIT"):
            continue
        deadlines = []
        for key, label in (("primary", "5H LIMIT"), ("secondary", "WEEK LIMIT")):
            win = row.get(key) or {}
            if not isinstance(win, dict):
                continue
            used = win.get("usedPercent")
            if status == label or (valid_number(used) and used >= 100):
                reset = win.get("resetsAt")
                if not valid_number(reset) or not now < reset < 253402214400:
                    deadlines = []
                    break
                deadlines.append(reset)
        if status != "OK" and not deadlines:
            continue
        local = (exhausted_until or {}).get(name, 0)
        if local > now:
            deadlines.append(local)
        if deadlines:
            results.append((max(deadlines), name))
    return sorted(results, key=lambda item: (item[0], natural_key(item[1])))


def _catalog(base):
    return [
        {"name": name, "profile_dir": str(folder), "is_default": default}
        for name, folder, default in discover_profiles(base)
    ]


def _retry_unknown(rows, binary, cancel):
    unknown = [p for p in rows if p["status"] == "UNKNOWN" or p["status"].startswith("ERR")]
    if not unknown or any(p["status"] == "OK" for p in rows):
        return

    def retry(row):
        if cancel.is_set():
            return
        try:
            checked = inspect_profile(
                binary,
                row["name"],
                Path(row["profile_dir"]),
                row.get("is_default", False),
                quick=True,
                cancel=cancel,
            )
            row.update(checked)
        except (OSError, ValueError, TypeError, concurrent.futures.CancelledError):
            return

    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        list(pool.map(retry, unknown[:3]))


def probe(base, binary, catalog, busy, exclude, pin, preferred, ahead, cancel):
    """Refresh the requested profile or a recent hint. Never launch from cached data."""
    omitted = set(busy) | set(exclude)
    if pin and not ahead:
        omitted.update(p["name"] for p in catalog if p["name"] != pin)
    remaining = [p for p in catalog if p["name"] not in omitted]
    if not remaining:
        return [dict(p, status="SKIPPED") for p in catalog]
    use_first = pin or preferred
    if not use_first and not ahead:
        cached = _read_cache(base, 120, hints_only=True) or []
        if cached:
            from codex_activity import verified_ranking

            hints = verified_ranking([p for p in cached if p["name"] not in omitted])
            if hints:
                use_first = hints[0]["name"]
    one = next((p for p in remaining if p["name"] == use_first), None)
    if one and not ahead:
        try:
            result = inspect_profile(
                binary,
                one["name"],
                Path(one["profile_dir"]),
                one["is_default"],
                quick=True,
                cancel=cancel,
            )
        except (OSError, TypeError, ValueError):
            result = dict(one, status="UNKNOWN")
        if result["status"] == "OK" or len(remaining) == 1:
            rows = [result if p["name"] == one["name"] else dict(p, status="SKIPPED") for p in catalog]
            _retry_unknown(rows, binary, cancel)
            return rows
    rows = collect_profiles(base, binary, quick=True, cancel=cancel, omit=omitted)
    _retry_unknown(rows, binary, cancel)
    return rows


def _run_probe(call, hud):
    cancel = threading.Event()
    if not hud or not hud.enabled:
        return call(cancel)
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=1)
    job = pool.submit(call, cancel)
    try:
        # Skip the flash for a fast first check. Refresh one row during slower checks.
        if hud.visible:
            hud.checking()
        timeout = 0.125 if hud.visible else 0.18
        while not concurrent.futures.wait([job], timeout=timeout).done:
            hud.checking()
            timeout = 0.125
        return job.result()
    finally:
        cancel.set()
        pool.shutdown(wait=True, cancel_futures=True)


def ask_wait(pin=""):
    message = f"Account {pin} unavailable." if pin else "No accounts available."
    if not (sys.stdin.isatty() and sys.stderr.isatty()):
        print(message + " Run codex acc list.", file=sys.stderr)
        return False
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        tty.setcbreak(fd)
        print(message + " Wait? [y/N] ", end="", file=sys.stderr, flush=True)
        key = os.read(fd, 1)
        return key in (b"y", b"Y")
    finally:
        termios.tcsetattr(fd, termios.TCSAFLUSH, saved)
        print(file=sys.stderr, flush=True)


def _local_key(locks_dir):
    return sorted(
        (row.get("pid"), str(row.get("account") or ""), str(row.get("queued_at") or ""))
        for row in live_locks(locks_dir)
    )


def _wait(locks, seconds, position, estimate, busy, inventory, hud):
    if not hud or not hud.enabled:
        when = ""
        if estimate is not None:
            when = "  ·  limit reset " + dt.datetime.fromtimestamp(estimate).strftime("%d %b %H:%M")
        check_at = dt.datetime.fromtimestamp(time.time() + seconds).strftime("%H:%M:%S")
        print(
            f"Waiting #{position}  ·  next check {check_at}{when}  ·  Ctrl+C cancels",
            file=sys.stderr,
            flush=True,
        )
    deadline = time.monotonic() + seconds
    local = _local_key(locks)
    while time.monotonic() < deadline:
        if hud and hud.enabled:
            left = max(1, round(deadline - time.monotonic()))
            hud.show(f"checking in {left}s")
        time.sleep(min(1.0, max(0, deadline - time.monotonic())))
        if (
            _local_key(locks) != local
            or (generation(locks.parent), _signature(locks.parent)) != inventory
        ):
            return
        if busy and availability(_catalog(locks.parent), locks).busy != busy:
            return


def choose(
    base,
    binary,
    cwd,
    *,
    pin="",
    preferred="",
    request_id=None,
    exhausted=None,
    wait_approved=False,
    hud=None,
):
    """The list, normal launch, explicit number and resume share this allocator."""
    locks = base / ".relay-locks"
    queued_at = time.time()
    exhausted = exhausted or {}
    cap = poll_interval()
    power_active = wait_approved
    retries = 0
    while True:
        inventory = generation(base), _signature(base)
        catalog = _catalog(base)
        if pin and not any(p["name"] == pin for p in catalog):
            raise ValueError(f"Account {pin} no longer exists.")
        if request_id and request_id in open_sessions(locks):
            raise ValueError("This conversation is already open. Return to its window.")
        now = time.time()
        excluded = {key for key, end in exhausted.items() if end > now}
        before = availability(catalog, locks, queued_at=queued_at)
        earlier = waiting_ahead(live_locks(locks), queued_at, max(180.0, 2.5 * cap))
        rows = _run_probe(
            partial(probe, base, binary, catalog, before.busy, excluded, pin, preferred, earlier),
            hud,
        )
        # Network and terminal discovery never run while another launcher needs the file lock.
        external = _outside_relay(catalog, {})
        with mutex(locks):
            if inventory != (generation(base), _signature(base)):
                retries += 1
                if retries > 5:
                    raise ValueError("Profiles changed during the check. Please try again.")
                continue
            entries = list(live_locks(locks, prune=True))
            if request_id and request_id in open_sessions(locks):
                raise ValueError("This conversation is already open. Return to its window.")
            local = availability(
                rows, locks, queued_at=queued_at, external=external, excluded=excluded, entries=entries
            )
            ready = [p for p in local.ready if not pin or p["name"] == pin]
            if ready:
                chosen = next((p for p in ready if p["name"] == preferred), ready[0])
                if preferred and chosen["name"] != preferred:
                    state = next((p["status"] for p in rows if p["name"] == preferred), "UNKNOWN")
                    reason = (
                        "busy"
                        if preferred in local.busy
                        else "reserved"
                        if preferred in local.reserved
                        else "limit reached"
                        if state.endswith("LIMIT")
                        else "limits unavailable"
                    )
                    if pin and preferred != pin:
                        reason = "another account selected"
                    chosen = dict(chosen, source_reason=reason)
                publish_lock(
                    locks,
                    account=chosen["name"],
                    profile_dir=chosen["profile_dir"],
                    cwd=str(cwd),
                    session_id=None,
                    requested_session_id=request_id,
                )
                return chosen
            # Another terminal may have taken a freshly verified candidate during the probe.
            # Check remaining profiles before showing the user a no-account prompt.
            untested = [
                r
                for r in rows
                if r.get("status") == "SKIPPED"
                and r["name"] not in local.busy
                and r["name"] not in excluded
                and (not pin or pin == r["name"])
            ]
            if untested and retries < 4:
                retries += 1
                continue
            eligible = [p for p in rows if not pin or p["name"] == pin]
            ahead = len(waiting_ahead(entries, queued_at, max(180.0, 2.5 * cap)))
            upcoming = list_upcoming_resets(eligible, exhausted, locked_counts=local.busy)
            timed = [exhausted[p["name"]] for p in eligible if p["name"] in excluded]
            estimate = min([t for t, _ in upcoming] + timed, default=None)
            possible = any(
                p["name"] in local.busy
                or p["name"] in local.reserved
                or p.get("status", "").endswith("LIMIT")
                or p["name"] in excluded
                for p in eligible
            )
            if wait_approved and possible:
                publish_lock(
                    locks,
                    account="",
                    cwd=str(cwd),
                    queued_at=queued_at,
                    pinned_account=pin,
                    requested_session_id=request_id,
                    power_active=power_active,
                    reserved_account=upcoming[ahead][1] if ahead < len(upcoming) else None,
                )
        if not possible:
            if hud:
                hud.close()
            print(
                "No verified usage data for an available account. Run codex acc list.", file=sys.stderr
            )
            return None
        if not wait_approved:
            if hud:
                hud.close()
            if not ask_wait(pin):
                return None
            wait_approved = True
            queued_at = time.time()
            continue
        delay = min(cap, 30) if estimate is None else min(cap, max(1, int(estimate - time.time()) + 1))
        _wait(locks, delay, ahead + 1, estimate, local.busy, inventory, hud)
        retries = 0
