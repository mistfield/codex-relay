"""Check transitions without touching macOS settings, daemons or windows."""

import contextlib
import io
import json
import os
import runpy
import unittest
from unittest.mock import Mock

from test_resume import lab_setup


class Power(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)
        self.locks = self.lab.locks
        self.ns = runpy.run_path(str(self.lab.bin / "codex-nosleep"))["main"].__globals__
        self.state = False
        self.transitions = []

        def change(value, **kwargs):
            self.transitions.append(value)
            self.state = value
            return True

        self.ns.update(is_sleep_disabled=lambda: self.state, set_disablesleep=change)
        for key in [
            "ensure_lid_watcher",
            "ensure_bg_caffeinate",
            "stop_lid_watcher",
            "stop_bg_caffeinate",
            "is_bg_caffeinate_alive",
            "is_lid_watcher_alive",
        ]:
            self.ns[key] = Mock(return_value=False)
        self.auto = self.ns["managed_marker"](self.locks)
        self.manual = self.ns["manual_marker"](self.locks)
        self.out = io.StringIO()
        with_out = contextlib.redirect_stdout(self.out)
        with_err = contextlib.redirect_stderr(self.out)
        with_out.__enter__()
        with_err.__enter__()
        self.addCleanup(with_out.__exit__, None, None, None)
        self.addCleanup(with_err.__exit__, None, None, None)

    def start(self):
        return self.ns["relay_started"](self.locks, True)

    def finish(self):
        self.ns["relay_finished"](self.locks, True)

    def test_manual_takes_precedence_over_auto(self):
        self.start()
        self.assertTrue(self.auto.is_file())
        self.assertEqual(self.ns["cmd_on"](self.locks), 0)
        self.assertFalse(self.auto.exists())
        self.assertTrue(self.manual.exists())
        self.finish()
        self.assertEqual(self.transitions, [True])
        self.assertEqual(self.ns["cmd_off"](self.locks), 0)
        self.assertEqual(self.transitions, [True, False])
        self.assertFalse(self.manual.exists())

    def test_off_failure_keeps_marker(self):
        self.ns["cmd_on"](self.locks)
        self.ns["set_disablesleep"] = Mock(return_value=False)
        self.assertEqual(self.ns["cmd_off"](self.locks), 1)
        self.assertTrue(self.manual.exists())
        self.ns["stop_lid_watcher"].assert_not_called()

    def test_failure_during_last_exit_does_not_clear_marker(self):
        self.start()
        self.ns["set_disablesleep"] = Mock(return_value=False)
        self.finish()
        self.assertTrue(self.auto.exists())
        self.assertIn("codex nosleep off", self.out.getvalue())

    def test_external_settings_are_preserved(self):
        self.state = True
        self.assertTrue(self.start())
        self.assertFalse(self.auto.exists())
        self.finish()
        self.assertTrue(self.state)
        self.assertEqual(self.transitions, [])

    def test_only_last_worker_restores(self):
        self.assertTrue(self.start())
        busy = self.lab.lock("2", pid=os.getppid())
        self.finish()
        self.assertTrue(self.state)
        busy.unlink()
        self.finish()
        self.assertFalse(self.state)
        self.assertFalse(self.auto.exists())
        self.assertEqual(self.transitions, [True, False])

    def test_waiting_job_vs_passive_waiter(self):
        self.start()
        active = self.lab.lock("", pid=os.getppid(), power_active=True)
        self.finish()
        self.assertTrue(self.state)
        active.unlink()
        self.lab.lock("", pid=os.getppid(), power_active=False)
        self.finish()
        self.assertFalse(self.state)

    def test_malformed_entries_ignored(self):
        for i, obj in enumerate(
            [[], None, {"pid": "oops"}, {"pid": True}, {"pid": 1.9}, {"pid": 10**100}]
        ):
            (self.locks / f"bad-{i}.json").write_text(json.dumps(obj))
        self.lab.lock("2", pid=os.getppid(), operation="login")
        self.assertEqual(self.ns["count_active_relay_sessions"](self.locks), [])

    def test_cancelled_selection_never_touches_power_or_positioning(self):
        main = runpy.run_path(str(self.lab.bin / "codex-relay"))["main"]
        start = Mock(side_effect=AssertionError("Unexpected sleep settings call"))
        tile = Mock(side_effect=AssertionError("Unexpected window movement"))
        main.__globals__.update(choose=Mock(return_value=None), _tile=tile, _start_power=start)
        self.assertEqual(main(["--"]), 1)
        start.assert_not_called()
        tile.assert_not_called()

    def test_no_prompt_no_system_change(self):
        self.assertFalse(self.ns["relay_started"](self.locks, False))
        self.assertFalse(self.state)
        self.assertFalse(self.auto.exists())
