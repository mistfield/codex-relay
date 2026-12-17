"""Exercise actual zsh routing and terminal menus in isolated home directories."""

import json
import os
import sqlite3
import sys
import termios
import time
import unittest
import uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

import test_codex_accounts as setup
import test_tabs as terminals

sys.path.insert(0, str(setup.BIN))
import codex_accounts_ui as ui
import codex_profiles as profiles
import codex_sessions as sessions


def event(kind, text, phase=""):
    return dict(
        type="event_msg",
        payload=dict(
            type="item_completed",
            item=dict(type=kind, content=[{"type": "text", "text": text}], phase=phase),
        ),
    )


def make_log(lab, account=1, title="Talk", cwd=None, age=0, messages=None, sid=None, **metadata):
    sid = sid or str(uuid.uuid4())
    cwd = cwd or lab.home / "Projects/website"
    profile = lab.home / ".codex" if account == 1 else lab.profiles / str(account - 1)
    folder = profile / "sessions/2026/12/15"
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / f"rollout-2026-12-15T09-10-20-{sid}.jsonl"
    meta = {"id": sid, "cwd": str(cwd), "source": "cli", "thread_source": "user", **metadata}
    rows = [dict(type="session_meta", payload=meta)]
    if messages is None:
        messages = [
            event("UserMessage", "Original request"),
            event("AgentMessage", "Original answer", "final_answer"),
        ]
    rows.extend(messages)
    path.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows))
    stamp = time.time() - age
    os.utime(path, (stamp, stamp))
    if title:
        with (profile / "session_index.jsonl").open("a") as out:
            print(json.dumps({"id": sid, "thread_name": title}), file=out)
    return sid, path


def lab_setup(scene):
    lab = setup.Launcher()
    lab.setUp()
    scene.addCleanup(lab.doCleanups)
    isolate = patch.dict(os.environ, lab.env, clear=True)
    isolate.start()
    scene.addCleanup(isolate.stop)
    return lab


class Resume(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)
        self.web = self.lab.home / "Projects/website"
        self.api = self.lab.home / "Projects/service"

    def titles(self, **kw):
        return sessions.conversations(profiles.discover_profiles(self.lab.profiles), **kw)

    def test_across_profiles_and_subfolders_no_internal_rows(self):
        a, p = make_log(self.lab, 1, "Older", age=100)
        b, _ = make_log(self.lab, 3, "Newer", age=10, cwd=self.web / "nested")
        c, _ = make_log(self.lab, 2, "Last", age=5)
        make_log(self.lab, 2, "Elsewhere", cwd=self.api)
        make_log(self.lab, 2, "Wrong", cwd=Path(str(self.web) + "-demo"))
        make_log(self.lab, 1, "Helper", parent_thread_id=a)
        make_log(self.lab, 2, "Review", source={"subagent": "review"})
        make_log(self.lab, 1, "Background", thread_source="system")
        p.with_name("rollout-stale-" + str(uuid.uuid4()) + ".jsonl").write_bytes(p.read_bytes())
        p.with_name("rollout-broken-" + str(uuid.uuid4()) + ".jsonl").write_text('{"bad":')
        self.assertEqual([r.id for r in self.titles(project=self.web)], [c, b, a])
        self.assertEqual([r.id for r in self.titles(project=self.web, only="3")], [b])
        self.assertEqual(len(self.titles()), 5)

    def test_follow_titles_across_accounts_with_truncated_id(self):
        a, _ = make_log(self.lab, 1, "Начало проекта", age=100)
        b, p = make_log(self.lab, 3, "Продолжи сессию " + a[:13], age=10)
        with closing(sqlite3.connect(self.lab.profiles / "2/state_5.sqlite")) as db, db:
            db.execute("CREATE TABLE threads (id TEXT,first_user_message TEXT)")
            db.execute("INSERT INTO threads VALUES (?,?)", (b, "Продолжи сессию " + a + " (диалог)"))
        c, _ = make_log(self.lab, 2, "Продолжи сессию " + b, age=5)
        rows = self.titles(project=self.web)
        self.assertEqual([r.title for r in rows], ["Начало проекта"] * 3)
        self.assertEqual([r.parent for r in rows], [b, a, ""])
        self.assertEqual(self.titles(only="2")[0].id, c)
        self.assertEqual(self.titles(only="2")[0].title, "Начало проекта")

    def test_same_profile_native_and_named(self):
        sid, _ = make_log(self.lab, 3, "Thread title")
        result = self.lab.launch(
            "web", "-m", "example", "resume", sid, "--sandbox", "read-only", "проверь титры"
        )
        self.assertEqual(result["account"], "3")
        self.assertEqual(result["cwd"], str(self.web))
        self.assertEqual(
            result["argv"],
            [
                "-a",
                "on-request",
                "-m",
                "example",
                "resume",
                sid,
                "--sandbox",
                "read-only",
                "проверь титры",
            ],
        )
        self.assertEqual((self.lab.home / "probes").read_text().splitlines(), ["3"])
        self.assertEqual(self.lab.launch("web", "resume", "Thread title")["argv"][-2:], ["resume", sid])
        self.assertFalse((self.lab.profiles / ".relay-history").exists())
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_last_filtered_by_folder_and_optional_number(self):
        a, _ = make_log(self.lab, 1, "Oldest", age=100)
        b, _ = make_log(self.lab, 2, "Second", age=40)
        c, _ = make_log(self.lab, 3, "Last", cwd=self.api, age=5)
        self.assertEqual(self.lab.launch("web", "resume", "--last")["argv"][-2:], ["resume", b])
        self.assertEqual(self.lab.launch("1", "web", "resume", "--last")["argv"][-2:], ["resume", a])
        self.assertEqual(self.lab.launch("web", "resume", "--last", "--all")["argv"][-1], c)
        self.assertEqual(
            self.lab.launch("api", "resume", "--last", "new task")["argv"][-3:],
            ["resume", c, "new task"],
        )

    def test_folder_recovered_or_wrong_project_blocked(self):
        sid, _ = make_log(self.lab, 2, cwd=self.api)
        self.lab.set_status("OK", "week", "5h")
        err = self.lab.call("web", "resume", sid, rc=2).stderr
        self.assertIn("not found in web", err)
        self.assertFalse((self.lab.home / "probes").exists())
        self.assertEqual(self.lab.launch("resume", sid)["cwd"], str(self.api))

    def test_transfer_preserves_text_and_flags_on_either_side(self):
        sid, p = make_log(self.lab, 2)
        self.lab.set_status("5h", "week", "OK")
        user = "Добавь дождь\nСохрани тишину"
        result = self.lab.call(
            "web",
            "-m",
            "example",
            "resume",
            sid,
            "--sandbox",
            "read-only",
            "-a",
            "on-request",
            "--search",
            user,
        )
        self.assertIn("New chat from local history", result.stderr)
        r = json.loads(result.stdout)
        self.assertEqual(r["account"], "3")
        self.assertEqual(r["cwd"], str(self.web))
        self.assertEqual(
            r["argv"][:-1], ["-m", "example", "--sandbox", "read-only", "-a", "on-request", "--search"]
        )
        self.assertIn(sid, r["argv"][-1])
        self.assertIn(str(p), r["argv"][-1])
        self.assertTrue(r["argv"][-1].endswith(user))
        self.assertEqual(r["argv"][-1].count(user), 1)
        (dest,) = list((self.lab.profiles / ".relay-history").glob("*/conversation.md"))
        self.assertIn(str(dest), r["argv"][-1])
        self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
        self.assertEqual(dest.parent.stat().st_mode & 0o777, 0o700)
        self.assertIn("Original answer", dest.read_text())
        self.assertNotIn(user, dest.read_text())
        self.assertNotIn("/tmp/codex-session-", r["argv"][-1])

    def test_blocked_worktree_and_extra_args(self):
        sid, p = make_log(self.lab, 2)
        self.lab.set_status("OK", "week", "5h")
        for args in [("--worktree",), ("--unknown-thing",), ("first", "second")]:
            error = self.lab.call("web", "resume", sid, *args, rc=2).stderr
            self.assertNotIn("Traceback", error)
        self.assertFalse((self.lab.home / "launches").exists())
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_busy_owner_another_session_uses_history(self):
        sid, _ = make_log(self.lab, 2)
        self.lab.lock("2", session_id=str(uuid.uuid4()))
        result = self.lab.launch("web", "resume", sid)
        self.assertEqual(result["account"], "1")
        self.assertIn(sid, result["argv"][-1])
        self.assertNotIn("2", (self.lab.home / "probes").read_text().splitlines())

    def test_live_session_blocked_and_no_network(self):
        sid, _ = make_log(self.lab, 2)
        for field in ("session_id", "source_session_id", "requested_session_id"):
            self.lab.lock("3", **{field: sid})
            self.assertIn("already open", self.lab.call("web", "resume", sid, rc=2).stderr)
        self.assertFalse((self.lab.home / "probes").exists())

    def test_simultaneous_same_session_cannot_duplicate(self):
        sid, _ = make_log(self.lab, 2)
        with ThreadPoolExecutor(max_workers=2) as pool:
            try:

                def run():
                    import subprocess

                    return subprocess.run(
                        [str(self.lab.bin / "codex-relay"), "--", "web", "resume", sid],
                        env={**self.lab.env, "FAKE_HOLD": "10"},
                        cwd=self.lab.cwd,
                        capture_output=True,
                        text=True,
                        timeout=15,
                    )

                jobs = [pool.submit(run) for _ in range(2)]
                limit = time.monotonic() + 8
                while time.monotonic() < limit and (
                    not any(j.done() for j in jobs) or not (self.lab.home / "launches").exists()
                ):
                    time.sleep(0.02)
                self.assertEqual(sum(j.done() for j in jobs), 1)
                self.assertEqual(len((self.lab.home / "launches").read_text().splitlines()), 1)
                self.assertEqual(len(list(self.lab.locks.glob("*.json"))), 1)
            finally:
                (self.lab.home / "release").touch()
            results = [j.result() for j in jobs]
        self.assertEqual(sorted(r.returncode for r in results), [0, 2])
        self.assertIn("already open", "".join(r.stderr for r in results))
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_render_sizes_and_escape_codes(self):
        sid, _ = make_log(self.lab, 1, "Привет 🌻 титры " + "漢" * 45 + "\x1b[31m")
        rows = self.titles()
        for width in (15, 24, 33, 48, 60, 89, 140):
            for height in (3, 5, 7, 9, 13, 17, 25):
                out = sessions._layout(rows, "web", {sid}, 0, "", "", width, height, False)
                self.assertLessEqual(len(out), height)
                self.assertNotIn("\x1b", "".join(out))
                self.assertLess(max(ui.cells(line) for line in out), width)


class Picker(unittest.TestCase):
    # Reuse only the terminal driver, not the account table cases.
    start = terminals.Terminal.start
    resize = terminals.Terminal.resize
    terminate = terminals.Terminal.terminate
    frame = terminals.Terminal.frame
    until = terminals.Terminal.until

    def setUp(self):
        terminals.Terminal.setUp(self)
        self.cmd[3] = self.cmd[3].replace("codex acc list", "codex")
        (self.lab.locks / "live.json").unlink()
        self.lab.set_status()
        self.env.update(CODEX_RELAY_WAIT_POLL_SEC="10")
        self.first, _ = make_log(self.lab, 1, "Начало выпуска", age=100)
        self.second, _ = make_log(self.lab, 2, "Вторая серия", age=30)
        self.third, _ = make_log(self.lab, 3, "Third episode", age=10)
        self.other, _ = make_log(self.lab, 2, "Flow chat", cwd=self.lab.home / "Projects/service")

    def check_exit(self, code=0):
        # A SIGINT delivered to the shell group can reach zsh itself as well.
        self.assertIn(self.p.wait(9), (130, -2) if code == 130 else (code,))
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)

    def test_picker_no_requests_on_quit(self):
        self.start("web", "resume")
        raw = self.frame(b"Conversations")
        txt = raw.decode()
        self.assertIn("1/3", txt)
        self.assertLess(txt.index("Third episode"), txt.index("Вторая серия"))
        self.assertLess(txt.index("Вторая серия"), txt.index("Начало выпуска"))
        self.assertNotIn("Flow chat", txt)
        self.resize(38, 10)
        self.assertIn("Resume", self.frame(b"Resume").decode())
        os.write(self.master, b"q")
        self.until(b"\033[?1049l")
        self.check_exit()
        self.assertFalse((self.lab.home / "probes").exists())
        self.assertFalse((self.lab.home / "launches").exists())
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_arrows_and_enter(self):
        self.start("web", "resume")
        self.frame(b"1/3")
        os.write(self.master, b"\033[B")
        self.frame(b"2/3")
        os.write(self.master, b"\r")
        self.until(b"\033[?1049l")
        self.check_exit()
        row = json.loads((self.lab.home / "launches").read_text())
        self.assertEqual(row["account"], "2")
        self.assertEqual(row["argv"][-2:], ["resume", self.second])

    def test_search_unicode(self):
        self.start("web", "resume")
        self.frame(b"1/3")
        os.write(self.master, "/выПУСка\r".encode())
        self.assertIn("Начало выпуска", self.frame(b"1/1").decode())
        os.write(self.master, b"\r")
        self.until(b"\033[?1049l")
        self.check_exit()
        self.assertEqual(json.loads((self.lab.home / "launches").read_text())["account"], "1")

    def test_open_not_selectable_but_visible(self):
        self.lab.lock("2", session_id=self.third)
        self.start("web", "resume")
        self.assertIn("Third episode", self.frame(b"OPEN").decode())
        os.write(self.master, b"\r")
        self.frame(b"Already open")
        os.write(self.master, b"\033[6~")
        self.frame(b"3/3")
        os.write(self.master, b"\033[5~")
        self.frame(b"1/3")
        os.write(self.master, b"q")
        self.check_exit()
        self.assertFalse((self.lab.home / "probes").exists())

    def test_manual_account_filter(self):
        self.start("2", "web", "resume")
        frame = self.frame(b"1/1").decode()
        self.assertIn("Вторая серия", frame)
        self.assertNotIn("Third episode", frame)
        self.assertNotIn("Flow chat", frame)
        os.write(self.master, b"q")
        self.check_exit()

    def test_all_projects(self):
        self.start("web", "resume", "--all")
        frame = self.frame(b"1/4").decode()
        self.assertIn("api  ·  Flow chat", frame)
        os.write(self.master, b"\r")
        self.check_exit()
        r = json.loads((self.lab.home / "launches").read_text())
        self.assertEqual(r["argv"][-1], self.other)
        self.assertEqual(r["cwd"], str(self.lab.home / "Projects/service"))

    def occupy(self):
        for i in range(1, 4):
            self.lab.lock(str(i), filename="simulated" + str(i))

    def test_all_busy_enter_quits(self):
        self.occupy()
        self.start("web")
        self.until(b"No accounts available. Wait? [y/N]")
        os.write(self.master, b"\r")
        self.check_exit(1)
        self.assertFalse((self.lab.home / "launches").exists())
        self.assertFalse((self.lab.home / "probes").exists())
        self.assertEqual(len(list(self.lab.locks.glob("*.json"))), 3)

    def test_y_then_release(self):
        self.occupy()
        self.start("web")
        self.until(b"No accounts available. Wait? [y/N]")
        os.write(self.master, b"y")
        self.until(b"checking in ")
        self.assertEqual(len(list(self.lab.locks.glob("*.json"))), 4)
        (self.lab.locks / "simulated2.json").unlink()
        self.until(b'"account": "2"', deadline=7)
        self.check_exit()
        self.assertEqual(len(list(self.lab.locks.glob("*.json"))), 2)

    def test_queue_cancel_no_leak(self):
        import signal

        self.occupy()
        self.start("web", "resume", self.second)
        self.until(b"No accounts available. Wait? [y/N]")
        os.write(self.master, b"Y")
        self.until(b"checking in ")
        os.killpg(self.p.pid, signal.SIGINT)
        self.until(b"Cancelled")
        self.check_exit(130)
        self.assertEqual(len(list(self.lab.locks.glob("*.json"))), 3)

    def test_pin_never_silently_replaced(self):
        self.lab.lock("3")
        self.start("3", "web", "resume", self.third)
        self.until(b"Account 3 unavailable. Wait? [y/N]")
        os.write(self.master, b"n")
        self.check_exit(1)
        self.assertFalse((self.lab.home / "launches").exists())

    def test_live_occupancy_refresh_no_reprobe(self):
        self.start("acc", "list")
        self.frame(b"Next ")
        self.lab.lock("2")
        fresh = self.frame(b"BUSY", deadline=5)
        self.assertIn("Checked ", fresh.decode())
        self.assertEqual(len((self.lab.home / "probes").read_text().splitlines()), 3)
        os.write(self.master, b"q")
        self.check_exit()
