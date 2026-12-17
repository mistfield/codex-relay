"""Acceptance tests for the issues found in the local audit. All profiles and clients are synthetic."""

import contextlib
import fcntl
import io
import json
import os
import subprocess
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bin"))

import codex_activity as activity
import codex_arguments as arguments
import codex_profiles as profiles
import codex_selection as choice
from test_resume import lab_setup


def profile(number, primary=0, week=0, pr=None, wr=None):
    return dict(
        name=str(number),
        status="WEEK LIMIT" if week >= 100 else "5H LIMIT" if primary >= 100 else "OK",
        primary={"usedPercent": primary, "resetsAt": pr},
        secondary={"usedPercent": week, "resetsAt": wr},
    )


class Profiles(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)
        self.cache = self.lab.profiles / ".relay-cache/profiles.json"

    def test_01_never_shadows_normal_id(self):
        (self.lab.profiles / "01").mkdir()
        self.assertEqual(len(self.lab.call("acc", "list").stdout.splitlines()), 4)
        for args in [("acc", "add", "00"), ("acc", "add", "01"), ("01", "web"), ("99", "web")]:
            self.lab.call(*args, rc=2)
        self.assertFalse((self.lab.home / "launches").exists())

    def test_admin_pass_through_help_and_version(self):
        self.assertEqual(self.lab.launch("--help")["argv"], ["--help"])
        self.assertEqual(self.lab.launch("web", "resume", "--help")["argv"], ["resume", "--help"])
        self.assertEqual(self.lab.launch("3", "--version")["account"], "3")
        self.assertEqual(self.lab.launch("2", "login", "status")["argv"], ["login", "status"])
        self.assertFalse((self.lab.home / "probes").exists())

    def test_login_reports_failure_and_home_default_cleared(self):
        self.lab.call("acc", "list")
        self.assertTrue(self.cache.exists())
        self.lab.call("acc", "login", "1", CODEX_HOME=str(self.lab.profiles / "2"), FAKE_EXIT="7", rc=7)
        self.assertFalse(self.cache.exists())
        row = json.loads((self.lab.home / "launches").read_text().strip())
        self.assertEqual(row["account"], "1")
        self.assertEqual(row["argv"], ["login"])
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_login_restarts_correct_daemon_and_reports_restart_failure(self):
        contents = self.lab.cli.read_text()
        self.lab.cli.write_text(
            contents.replace(
                "sys.exit(int(os.getenv('FAKE_EXIT',0)))",
                "sys.exit(8 if sys.argv[1:] == ['app-server','daemon','restart'] else 0)",
            )
        )
        p = self.lab.call("acc", "login", "3", rc=8)
        self.assertIn("daemon restart failed", p.stderr)
        rows = [json.loads(x) for x in (self.lab.home / "launches").read_text().splitlines()]
        self.assertEqual([row["account"] for row in rows], ["3", "3"])
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_failed_add_keeps_backup_and_allows_retry(self):
        home = self.lab.home
        (home / ".codex/config.toml").write_text("")
        p = self.lab.call("acc", "add", "work", FAKE_EXIT="130", rc=130)
        self.assertIn("retry", p.stderr)
        self.assertFalse((self.lab.profiles / "work").exists())
        self.assertEqual(len(list(self.lab.profiles.glob(".archive/unfinished-*/work"))), 1)
        self.lab.call("acc", "add", "work")
        self.assertEqual(
            (self.lab.profiles / "work/config.toml").resolve(), home / ".codex/config.toml"
        )
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_archive_blocks_busy_uses_no_recursive_delete(self):
        record = self.lab.profiles / "1/example"
        record.write_text("keep this")
        lock = self.lab.lock("2")
        for action in [("rm", "--force", "2"), ("login", "2")]:
            self.assertIn("busy", self.lab.call("acc", *action, rc=2).stderr)
        self.assertTrue(record.exists())
        lock.unlink()
        self.lab.call("acc", "list")
        self.assertTrue(self.cache.exists())
        result = self.lab.call("acc", "rm", "-f", "2")
        self.assertIn("Archived profile 2", result.stdout)
        self.assertFalse(record.exists())
        [copy] = list(self.lab.profiles.glob(".archive/2-*/1/example"))
        self.assertEqual(copy.read_text(), "keep this")
        self.assertFalse(self.cache.exists())
        self.assertEqual(
            [name for name, _, _ in profiles.discover_profiles(self.lab.profiles)], ["1", "3"]
        )
        for invalid in ["1", "0", "../../x", "web", "3/../2"]:
            self.lab.call("acc", "rm", "--force", invalid, rc=2)

    def test_archive_never_moves_target_of_link(self):
        d = self.lab.profiles / "linked"
        d.symlink_to(self.lab.cwd, target_is_directory=True)
        self.lab.call("acc", "rm", "-f", "linked", rc=2)
        self.assertTrue(d.is_symlink())
        self.assertTrue(self.lab.cwd.is_dir())

    def test_archive_confirmation_and_failed_move(self):
        dest = self.lab.profiles / "1"
        with patch("builtins.input", return_value=""), contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(profiles.manage(["rm", "2"], self.lab.profiles, self.lab.cli), 0)
        self.assertTrue(dest.is_dir())

        def swap(prompt):
            dest.rename(self.lab.profiles / "old")
            dest.mkdir()
            return "y"

        with patch("builtins.input", swap), self.assertRaisesRegex(ValueError, "changed"):
            profiles.manage(["rm", "2"], self.lab.profiles, self.lab.cli)
        self.assertTrue(dest.is_dir())
        with (
            patch.object(Path, "rename", side_effect=OSError("test failure")),
            self.assertRaises(OSError),
        ):
            profiles.manage(["rm", "-f", "2"], self.lab.profiles, self.lab.cli)
        self.assertTrue(dest.is_dir())
        self.assertEqual(list(self.lab.profiles.glob(".archive/2-*")), [])

    def test_cache_private_stale_replacement_never_trusted(self):
        self.lab.call("acc", "list")
        self.assertEqual(self.cache.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.cache.parent.stat().st_mode & 0o777, 0o700)
        self.assertNotIn("email", self.cache.read_text())
        self.assertNotIn("example.com", self.cache.read_text())
        self.assertEqual(len(profiles._read_cache(self.lab.profiles, 60)), 3)
        folder = self.lab.profiles / "1"
        folder.rename(self.lab.profiles / ".renamed")
        folder.mkdir()
        self.assertIsNone(profiles._read_cache(self.lab.profiles, 60))
        self.cache.write_text('{"invalid":false}')
        self.assertIsNone(profiles._read_cache(self.lab.profiles, 60))

    def test_clear_missing_or_relative_cd(self):
        sub = self.lab.home / "Projects/website/sub folder"
        sub.mkdir()
        for flags in [("-C", "sub folder"), ("--cd=sub folder",)]:
            r = self.lab.launch("web", *flags, "request")
            self.assertEqual(r["cwd"], str(sub))
            self.assertTrue(any(str(sub) in token for token in r["argv"]))
        bad = self.lab.call("web", "-C", "impossible", rc=2)
        self.assertIn("Folder not found", bad.stderr)
        self.assertNotIn("Traceback", bad.stderr)

    def test_check_in_progress_no_global_lock(self):
        gate = self.lab.home / "hold-refresh"
        gate.touch()
        proc = subprocess.Popen(
            [str(self.lab.bin / "codex-relay"), "--", "web"],
            env=self.lab.env,
            cwd=self.lab.cwd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            end = time.monotonic() + 6
            while time.monotonic() < end and not (self.lab.home / "probes").exists():
                time.sleep(0.02)
            self.assertTrue((self.lab.home / "probes").exists())
            with (self.lab.locks / ".select.lock").open("a+") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        finally:
            gate.unlink()
            out, err = proc.communicate(timeout=8)
        self.assertEqual(proc.returncode, 0, err)

    def test_lock_failure_blocks_launch(self):
        def refuse(*a, **kw):
            raise OSError("Reservation unavailable")

        with (
            patch.object(choice, "publish_lock", refuse),
            self.assertRaisesRegex(OSError, "Reservation"),
        ):
            choice.choose(self.lab.profiles, self.lab.cli, self.lab.cwd)
        self.assertFalse((self.lab.home / "launches").exists())


class Ordering(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)

    def test_two_windows_require_last_reset_and_earliest_first(self):
        rows = [profile(1, 100, 0, 7500), profile(2, 0, 100, None, 130), profile(3, 100, 100, 300, 250)]
        self.assertEqual(
            choice.list_upcoming_resets(rows, now_ts=100), [(130, "2"), (300, "3"), (7500, "1")]
        )
        self.assertEqual(
            choice.list_upcoming_resets(rows, now_ts=100, locked_counts={"2": 1}),
            [(300, "3"), (7500, "1")],
        )
        self.assertEqual(choice.list_upcoming_resets([profile(1, 100, 100, 300, None)], now_ts=100), [])
        self.assertEqual(choice.list_upcoming_resets([profile(1, 100, 100, 300, 99)], now_ts=100), [])
        self.assertEqual(
            choice.list_upcoming_resets([profile(1, 100, 0, 500)], {"1": 900}, now_ts=100), [(900, "1")]
        )

    def test_ranking_comfortable_before_last_percent(self):
        rows = [profile(1, 99, 0, 150), profile(2, 0, 0, 18100), profile(3, 20, 20, 600)]
        self.assertEqual([r["name"] for r in activity.verified_ranking(rows, now=100)], ["3", "2", "1"])
        self.assertEqual(activity.verified_ranking([profile(1, 100)]), [])
        self.assertTrue(activity.valid_windows({"secondary": {"usedPercent": 0}}))
        self.assertFalse(activity.valid_windows({}))
        self.assertFalse(activity.valid_windows({"primary": {"usedPercent": False}}))

    def test_pinned_waiter_blocks_one_not_all(self):
        self.lab.lock("", pid=os.getppid(), pinned_account="2", queued_at=time.time() - 3)
        rows = [profile(i) for i in (1, 2, 3)]
        state = activity.availability(rows, self.lab.locks, external={})
        self.assertEqual(state.reserved, {"2"})
        self.assertEqual([r["name"] for r in state.ready], ["1", "3"])
        self.lab.call("2", "web", rc=1)
        self.assertFalse((self.lab.home / "launches").exists())

    def test_unsupported_modes_never_replayed(self):
        for args in [
            ["review"],
            ["exec", "test"],
            ["fork"],
            ["--worktree"],
            ["--remote", "ws://localhost:0"],
            ["--cloud"],
            ["--new-flag"],
        ]:
            with self.assertRaises(ValueError):
                arguments.check_copy_mode(arguments.parse_codex_args(args))

    def test_explicit_policies_win_and_last_literal(self):
        for args in [
            ["-p", "test"],
            ["--approve-for-me"],
            ["-c", 'sandbox_mode="read-only"', "-c", 'approval_policy="on-request"'],
        ]:
            parsed = arguments.parse_codex_args(args)
            self.assertEqual(arguments.apply_launch_defaults(args, parsed), args)
        parsed = arguments.parse_codex_args(["-c", "--last", "resume", "--last", "--", "--last"])
        self.assertEqual(
            arguments.native_resume(parsed, "id"), ["-c", "--last", "resume", "id", "--", "--last"]
        )

    def test_busy_accounts_never_turn_incomplete_cache_into_status(self):
        self.lab.lock("1", pid=os.getppid())
        self.assertEqual(self.lab.launch()["account"], "2")
        self.assertIsNone(profiles._read_cache(self.lab.profiles, 120))
        self.assertEqual(len(profiles._read_cache(self.lab.profiles, 120, hints_only=True)), 3)
        (self.lab.home / "probes").unlink()
        self.assertEqual(self.lab.launch()["account"], "2")
        self.assertEqual((self.lab.home / "probes").read_text().splitlines(), ["2"])
        self.lab.set_status("OK", "week", "OK")
        self.assertEqual(self.lab.launch()["account"], "3")

    def test_old_relay_can_reload_helpers(self):
        code = """
import runpy
import sys
from pathlib import Path
folder = Path.home() / '.local/bin'
sys.path.insert(0, str(folder))
import codex_activity
del codex_activity.valid_windows
loader = runpy.run_path(str(folder / 'codex-acc-ls'))
assert hasattr(codex_activity, 'valid_windows')
assert len(loader['discover_profiles']()) == 3
assert len(loader['quick_profiles'](Path.home()/'.codex-accounts',str(folder/'codex'))) == 3
"""
        proc = subprocess.run(
            [sys.executable, "-c", code],
            env=self.lab.env,
            cwd=self.lab.cwd,
            capture_output=True,
            text=True,
            timeout=8,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
