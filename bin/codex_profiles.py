"""Local account catalog, public app-server responses and reversible profile operations."""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from codex_activity import (
    _outside_relay,
    availability,
    mutex,
    natural_key,
    private_dir,
    publish_lock,
    release_lock,
    valid_windows,
    write_private,
)
from codex_settings import NAME, RESERVED, settings


def find_codex_bin() -> str:
    override = os.environ.get("CODEX_RELAY_CODEX_BIN")
    if override:
        return override
    for path in (
        Path.home() / ".codex/packages/standalone/current/bin/codex",
        Path.home() / ".local/bin/codex",
    ):
        if path.is_file():
            return str(path)
    return shutil.which("codex") or "codex"


def resolve_profile_dir(name, accounts_dir):
    if name in ("", "1", "default"):
        return "1", Path.home() / ".codex", True
    if not NAME.fullmatch(name) or name in RESERVED or name in settings().projects:
        raise ValueError(f"Invalid or reserved account name: {name!r}.")
    if name.isdigit() and name.startswith("0"):
        raise ValueError("Use an account number starting at 1, without leading zeros.")
    return name, accounts_dir / (str(int(name) - 1) if name.isdigit() else name), False


def discover_profiles(accounts_dir=None):
    base = Path(accounts_dir or Path.home() / ".codex-accounts")
    result = [resolve_profile_dir("1", base)]
    if base.is_dir():
        for d in sorted(base.iterdir(), key=lambda path: natural_key(path.name)):
            if d.name.startswith(".") or d.is_symlink() or not d.is_dir():
                continue
            if not NAME.fullmatch(d.name) or (d.name.isdigit() and d.name.startswith("0")):
                continue
            name = str(int(d.name) + 1) if d.name.isdigit() else d.name
            if name not in RESERVED and name not in settings().projects:
                result.append((name, d, False))
    return result


def ensure_config_symlink(profile_dir):
    if not settings().share_config:
        return
    base = Path.home() / ".codex/config.toml"
    dest = profile_dir / "config.toml"
    if profile_dir != base.parent and base.is_file() and not dest.exists() and not dest.is_symlink():
        try:
            dest.symlink_to(base)
        except FileExistsError:
            if not dest.is_file():
                raise


def client_env(profile_dir, is_default):
    env = os.environ.copy()
    if is_default:
        env.pop("CODEX_HOME", None)
    else:
        env["CODEX_HOME"] = str(profile_dir)
    return env


def query_profile_via_app_server(
    codex_bin: str,
    profile_dir: Path | None,
    timeout_sec: float = 12.0,
    cancel: threading.Event | None = None,
) -> dict:
    env = os.environ.copy()
    if profile_dir is not None:
        env["CODEX_HOME"] = str(profile_dir)
    else:
        env.pop("CODEX_HOME", None)

    proc = subprocess.Popen(
        [codex_bin, "app-server", "--stdio"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env=env,
        bufsize=0,
    )

    def send(msg: dict):
        assert proc.stdin is not None
        payload = (json.dumps(msg) + "\n").encode("utf-8")
        proc.stdin.write(payload)
        proc.stdin.flush()

    account_resp = None
    limits_resp = None
    error_msg = None
    deadline = time.monotonic() + timeout_sec

    try:
        send(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {"name": "codex-acc-ls", "version": "1.0.0"},
                },
            }
        )

        initialized = False
        buf = b""
        assert proc.stdout is not None
        fd = proc.stdout.fileno()

        while time.monotonic() < deadline:
            if cancel is not None and cancel.is_set():
                break
            remaining = max(0.05, deadline - time.monotonic())
            ready, _, _ = select.select([fd], [], [], min(0.1 if cancel else 0.5, remaining))
            if not ready:
                if proc.poll() is not None:
                    break
                continue

            chunk = os.read(fd, 65536)
            if not chunk:
                break
            buf += chunk

            while b"\n" in buf:
                raw_line, buf = buf.split(b"\n", 1)
                line = raw_line.decode("utf-8", errors="replace").strip()
                if not line:
                    continue
                try:
                    msg = json.loads(line)
                except Exception:
                    continue

                if not isinstance(msg, dict):
                    continue
                msg_id = msg.get("id")
                if msg_id == 1 and not initialized:
                    initialized = True
                    send({"jsonrpc": "2.0", "method": "initialized"})
                    send(
                        {
                            "jsonrpc": "2.0",
                            "id": 2,
                            "method": "account/read",
                            "params": {"refreshToken": False},
                        }
                    )
                    send(
                        {
                            "jsonrpc": "2.0",
                            "id": 3,
                            "method": "account/rateLimits/read",
                            "params": {"excludeResetCreditDetails": True},
                        }
                    )
                elif msg_id == 2:
                    account_resp = msg
                elif msg_id == 3:
                    limits_resp = msg

                if account_resp is not None and limits_resp is not None:
                    break

            if account_resp is not None and limits_resp is not None:
                break

        if account_resp is None or limits_resp is None:
            error_msg = "timeout"
    except Exception as exc:
        error_msg = str(exc)
    finally:
        try:
            proc.terminate()
            proc.wait(timeout=0.25 if cancel and cancel.is_set() else 1.5)
        except (OSError, subprocess.TimeoutExpired):
            try:
                proc.kill()
                proc.wait(timeout=1.0)
            except (OSError, subprocess.TimeoutExpired):
                pass
        finally:
            if proc.stdin is not None:
                proc.stdin.close()
            if proc.stdout is not None:
                proc.stdout.close()

    return {
        "account_resp": account_resp,
        "limits_resp": limits_resp,
        "error": error_msg,
    }


def _cache(base):
    return Path(base) / ".relay-cache" / "profiles.json"


def _signature(base):
    # Directory identity detects additions, renames and replacement under the same number.
    result = []
    for name, folder, _ in discover_profiles(base):
        try:
            st = folder.stat()
        except FileNotFoundError:
            # The default may not yet exist. A concurrent move invalidates this snapshot.
            result.append([name, str(folder), None, None])
            continue
        result.append([name, str(folder), st.st_dev, st.st_ino])
    return result


def generation(base):
    marker = Path(base) / ".relay-cache" / "generation"
    try:
        return marker.stat().st_mtime_ns
    except FileNotFoundError:
        return 0


def _read_cache(base, ttl, *, hints_only=False):
    if ttl <= 0:
        return None
    try:
        data = json.loads(_cache(base).read_text(encoding="utf-8"))
        if (
            not 0 <= time.time() - data["ts"] <= ttl
            or data["inventory"] != _signature(base)
            or data.get("generation") != generation(base)
        ):
            return None
        profiles = discover_profiles(base)
        rows = data["results"]
        if not isinstance(rows, list) or len(rows) != len(profiles):
            return None
        for (name, folder, default), row in zip(profiles, rows):
            if (
                not isinstance(row, dict)
                or name != row.get("name")
                or str(folder) != row.get("profile_dir")
            ):
                return None
            if row.get("status") == "SKIPPED" and not hints_only:
                return None
            row["is_default"] = default
        return rows
    except (ValueError, TypeError, KeyError, OSError):
        return None


def _write_cache(base, rows, inventory, stamp):
    try:
        if not rows or inventory != _signature(base):
            return
        safe = []
        for row in rows:
            item = {key: row.get(key) for key in ("name", "profile_dir", "is_default")}
            item["status"] = "UNKNOWN" if str(row["status"]).startswith("ERR") else row["status"]
            for key in ("primary", "secondary"):
                win = row.get(key)
                item[key] = (
                    {
                        field: win.get(field)
                        for field in ("usedPercent", "resetsAt", "windowDurationMins")
                    }
                    if isinstance(win, dict)
                    else None
                )
            safe.append(item)
        data = {"ts": time.time(), "inventory": inventory, "generation": stamp, "results": safe}
        write_private(_cache(base), json.dumps(data, allow_nan=False))
    except (ValueError, TypeError, OSError):
        pass


def invalidate_cache(base=None):
    path = _cache(base or Path.home() / ".codex-accounts")
    write_private(path.parent / "generation", str(time.time_ns()))
    path.unlink(missing_ok=True)


def inspect_profile(
    codex_bin: str,
    name: str,
    profile_dir: Path,
    is_default: bool,
    *,
    quick: bool = False,
    cancel: threading.Event | None = None,
) -> dict:
    if cancel and cancel.is_set():
        raise concurrent.futures.CancelledError()
    email = ""
    raw = {}
    for backoff in (None,) if quick else (0.5, 1.1, None):
        raw = query_profile_via_app_server(
            codex_bin,
            None if is_default else profile_dir,
            timeout_sec=5.0 if quick else 12.0,
            cancel=cancel,
        )
        if cancel and cancel.is_set():
            raise concurrent.futures.CancelledError()
        lim_err_cur = (
            (raw.get("limits_resp") or {}).get("error")
            if isinstance(raw.get("limits_resp"), dict)
            else None
        )
        msg_l = str(lim_err_cur.get("message", "")).lower() if isinstance(lim_err_cur, dict) else ""
        transient_err = bool(raw.get("error")) or (
            isinstance(lim_err_cur, dict)
            and ("failed to fetch" in msg_l or "error sending request" in msg_l or "timeout" in msg_l)
        )
        if not transient_err or backoff is None:
            break
        if cancel is None:
            time.sleep(backoff)
        elif cancel.wait(backoff):
            raise concurrent.futures.CancelledError()

    acc_res = (raw.get("account_resp") or {}).get("result") or {}
    acc = acc_res.get("account") if isinstance(acc_res, dict) else None
    lim_resp = raw.get("limits_resp") or {}
    lim_res = lim_resp.get("result") if isinstance(lim_resp, dict) else None
    lim_err = lim_resp.get("error") if isinstance(lim_resp, dict) else None

    if isinstance(acc, dict):
        if acc.get("email"):
            email = acc["email"]

    plan = (acc.get("planType") or "-") if isinstance(acc, dict) else "-"
    status = "OK"
    primary = None
    secondary = None

    if raw.get("error"):
        status = f"ERR ({raw['error']})"
    elif acc is None and (lim_err or (isinstance(acc_res, dict) and "account" in acc_res)):
        status = "NOT LOGGED IN"
    elif not isinstance(acc, dict):
        status = "UNKNOWN"
    elif acc.get("type") == "apiKey":
        plan = "api"
        status = "API KEY"
    elif isinstance(lim_res, dict):
        rl = lim_res.get("rateLimits") or {}
        if not isinstance(rl, dict):
            rl = {}
        plan = rl.get("planType") or plan
        primary = rl.get("primary")
        secondary = rl.get("secondary")

        allowed = lim_res.get("ordinaryUsageAllowed")
        p_used = primary.get("usedPercent", 0) if isinstance(primary, dict) else 0
        s_used = secondary.get("usedPercent", 0) if isinstance(secondary, dict) else 0

        known = valid_windows({"primary": primary, "secondary": secondary})
        if not known:
            status = "LIMIT" if allowed is False else "UNKNOWN"
        elif allowed is False or p_used >= 100 or s_used >= 100:
            if s_used >= 100:
                status = "WEEK LIMIT"
            elif p_used >= 100:
                status = "5H LIMIT"
            else:
                status = "LIMIT"
        else:
            status = "OK"
    elif lim_err:
        msg = str(lim_err.get("message", "error")) if isinstance(lim_err, dict) else "error"
        if "auth" in msg.lower() or "login" in msg.lower() or "unauth" in msg.lower():
            status = "NOT LOGGED IN"
        else:
            status = f"ERR ({msg[:24]})"
    else:
        status = "UNKNOWN"

    return {
        "name": name,
        "profile_dir": str(profile_dir),
        "is_default": is_default,
        "plan": plan,
        "status": status,
        "primary": primary,
        "secondary": secondary,
        "email": email,
    }


def inspect_single_profile(
    account_name: str,
    accounts_dir: str | Path | None = None,
    codex_bin: str | None = None,
    use_cache_ttl: float = 25.0,
) -> dict | None:
    acc_dir = Path(accounts_dir) if accounts_dir is not None else (Path.home() / ".codex-accounts")
    norm = "1" if account_name == "default" else str(account_name)
    cached = _read_cache(acc_dir, use_cache_ttl)
    if cached is not None:
        for r in cached:
            if str(r.get("name")) == norm:
                st = str(r.get("status") or "")
                if st == "OK" or "LIMIT" in st:
                    return r
                break
    binary = codex_bin or find_codex_bin()
    for name, pdir, is_def in discover_profiles(acc_dir):
        if name == norm:
            return inspect_profile(binary, name, pdir, is_def)
    return None


def collect_profiles(
    accounts_dir: str | Path | None = None,
    codex_bin: str | None = None,
    use_cache_ttl: float = 0.0,
    *,
    cancel: threading.Event | None = None,
    progress=None,
    quick: bool = False,
    omit=(),
) -> list[dict]:
    acc_dir = Path(accounts_dir) if accounts_dir is not None else (Path.home() / ".codex-accounts")
    cached = _read_cache(acc_dir, use_cache_ttl)
    if cached is not None:
        return cached

    binary = codex_bin or find_codex_bin()
    stamp = generation(acc_dir)
    inventory = _signature(acc_dir)
    profiles = discover_profiles(acc_dir)
    results = [
        {"name": name, "profile_dir": str(pdir), "status": "SKIPPED" if name in omit else "CHECKING"}
        for name, pdir, _ in profiles
    ]
    max_workers = min(3, max(1, len(profiles)))

    with concurrent.futures.ThreadPoolExecutor(max_workers=max_workers) as pool:
        future_map = {
            pool.submit(inspect_profile, binary, name, pdir, is_def, cancel=cancel, quick=quick): idx
            for idx, (name, pdir, is_def) in enumerate(profiles)
            if name not in omit
        }
        if progress:
            progress(results.copy())
        for fut in concurrent.futures.as_completed(future_map):
            if cancel and cancel.is_set():
                return []
            idx = future_map[fut]
            name, pdir, is_def = profiles[idx]
            try:
                results[idx] = fut.result()
            except Exception as exc:
                results[idx] = {
                    "name": name,
                    "profile_dir": str(pdir),
                    "is_default": is_def,
                    "plan": "-",
                    "status": f"ERR ({exc})",
                    "primary": None,
                    "secondary": None,
                    "email": "",
                    "raw": None,
                }
            if progress and any(r["status"] == "CHECKING" for r in results):
                progress(results.copy())
    # A scan that skipped busy accounts may suggest where to check first next time.
    # No launch is permitted solely on the basis of a cached result.
    if cancel and cancel.is_set():
        return []
    if stamp == generation(acc_dir):
        _write_cache(acc_dir, results, inventory, stamp)
    return results


def list_main(argv=None) -> int:
    from codex_accounts_ui import show

    parser = argparse.ArgumentParser(
        prog="codex acc list",
        description="Browse local Codex accounts, open sessions and remaining usage.",
        epilog="Tab switches views. Use the arrow keys to select an account, Enter for details, "
        "w for reset times, r to refresh and q to quit.",
        allow_abbrev=False,
    )
    parser.add_argument(
        "--accounts-dir", type=Path, default=Path.home() / ".codex-accounts", help=argparse.SUPPRESS
    )
    args = parser.parse_args(argv)
    try:
        return show(collect_profiles, args.accounts_dir)
    except KeyboardInterrupt:
        return 130


HELP = """Codex Relay
  codex                    Start in the current folder
  codex resume             Browse local conversations for this project
  codex resume <ID>        Open a specific conversation
  codex 2                  Start with account 2
  codex <project>          Start in a configured project folder

A ready account is selected automatically. If none is ready, press y to wait
or Enter to exit. Project shortcuts live in ~/.config/codex-relay/config.json.

Accounts
  codex acc list           Show limits and open windows
  codex acc add <name>     Create a local profile and sign in
  codex acc login <name>   Sign in to an existing profile
  codex acc rm <name>      Archive an idle profile and its history

Mac
  codex nosleep            Keep this Mac awake until switched off
  codex nosleep off        Restore normal sleep
  codex nosleep status     Show sleep settings and open windows"""


def archive(profile, root, tag):
    dest = private_dir(root / ".archive")
    folder = Path(tempfile.mkdtemp(dir=dest, prefix=f"{tag}-{time.strftime('%Y%m%d-%H%M%S')}-"))
    try:
        profile.rename(folder / profile.name)
    except OSError:
        folder.rmdir()
        raise
    return folder / profile.name


def manage(args, base, binary):
    if not args or args[0] in ("help", "-h", "--help"):
        print(HELP)
        return 0
    action, rest = args[0], args[1:]
    if action == "list":
        return list_main(["--accounts-dir", str(base), *rest])
    if action not in {"add", "login", "rm"}:
        raise ValueError(f"Unknown account command {action!r}. Run codex acc help.")
    force = action == "rm" and rest[:1] in (["--force"], ["-f"])
    if force:
        rest = rest[1:]
    if not rest or (action == "rm" and len(rest) != 1):
        raise ValueError(f"Usage: codex acc {action} <name>")
    name, profile, default = resolve_profile_dir(rest[0], base)
    if default and action != "login":
        raise ValueError("Account 1 is the default profile. Use codex acc login 1 to sign in.")
    locks = base / ".relay-locks"
    requested = [{"name": name, "profile_dir": str(profile)}]

    def check(external):
        if profile.is_symlink():
            raise ValueError("This profile is a link. No changes were made.")
        if action == "add" and profile.exists():
            raise ValueError(f"Account {name!r} already exists. Use codex acc login {name}.")
        if action != "add" and not profile.is_dir():
            raise ValueError(f"Account {name!r} not found.")
        if name in availability(requested, locks, external=external).busy:
            raise ValueError(f"Account {name} is busy. Close its window first.")

    if action == "rm" and not force:
        check(_outside_relay(requested, {}, required=True))
        original = profile.stat()
        answer = input(f"Archive profile {name} and its local history? [y/N] ")
        if answer.lower().strip() not in ("y", "yes"):
            print("Cancelled.")
            return 0
    external = _outside_relay(requested, {}, required=True)
    with mutex(locks):
        check(external)
        if action == "rm":
            if not force and not os.path.samestat(original, profile.stat()):
                raise ValueError("The profile changed during confirmation. Try again.")
            invalidate_cache(base)
            dest = archive(profile, base, name)
            print(f"Archived profile {name} at {dest}")
            return 0
        publish_lock(locks, account=name, profile_dir=str(profile), cwd="", operation=action)
    created = False
    signed_in = False
    try:
        invalidate_cache(base)
        if action == "add":
            profile.mkdir(mode=0o700)
            created = True
        ensure_config_symlink(profile)
        env = client_env(profile, default)
        rc = subprocess.call([binary, "login", *rest[1:]], env=env)
        if rc:
            print(f"Sign-in failed for account {name}.", file=sys.stderr)
            return rc if rc > 0 else 128 - rc
        signed_in = True
        if action == "login":
            daemon = subprocess.run(
                [binary, "app-server", "daemon", "restart"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            if daemon.returncode:
                print(f"Signed in to account {name}, but the daemon restart failed.", file=sys.stderr)
                return daemon.returncode if daemon.returncode > 0 else 128 - daemon.returncode
        return 0
    finally:
        with mutex(locks):
            try:
                if created and not signed_in and profile.is_dir():
                    backup = archive(profile, base, "unfinished-" + name)
                    print(f"Unfinished profile saved at {backup}. You can retry.", file=sys.stderr)
                invalidate_cache(base)
            finally:
                release_lock(locks)
