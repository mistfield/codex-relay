"""Defaults and privacy boundaries in an unconfigured home."""

import json
import runpy
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bin"))

from codex_settings import settings
from test_resume import lab_setup, make_log


class Settings(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)

    def test_no_implicit_permissions_power_or_history_transfer(self):
        self.lab.config.unlink()
        config = settings()
        self.assertFalse(config.share_history or config.auto_tile or config.auto_no_sleep)
        self.assertEqual(self.lab.launch("request")["argv"], ["request"])
        (self.lab.home / ".codex/config.toml").write_text("# private\n")
        self.lab.launch("2", "request")
        self.assertFalse((self.lab.profiles / "1/config.toml").exists())
        sid, _ = make_log(self.lab, 2, cwd=self.lab.cwd)
        self.lab.set_status("OK", "week", "OK")
        self.assertIn("unavailable", self.lab.call("resume", sid, rc=1).stderr)
        self.assertIn("Cross-account", self.lab.call("1", "resume", sid, rc=2).stderr)
        self.assertFalse((self.lab.profiles / ".relay-history").exists())

    def test_limit_without_permission_keeps_original_conversation(self):
        self.lab.config.unlink()
        sid, path = make_log(self.lab, cwd=self.lab.cwd)
        main = runpy.run_path(str(self.lab.bin / "codex-relay"))["main"]
        fake = Mock(return_value=dict(limit_triggered=True, session_id=sid, rollout_path=path))
        with patch.dict(main.__globals__, run_supervised_hop=fake), patch("sys.stderr"):
            self.assertEqual(main(["--cwd", str(self.lab.cwd), "--", "request"]), 1)
        fake.assert_called_once()
        self.assertTrue(path.exists())
        self.assertFalse((self.lab.profiles / ".relay-history").exists())

    def test_config_is_local_and_explicit_flags_win(self):
        (self.lab.cwd / "config.json").write_text('{"approval": "never"}')
        self.assertEqual(self.lab.launch("web")["argv"], ["-a", "on-request", "-s", "workspace-write"])
        args = ["--sandbox", "read-only", "-a", "untrusted", "demo"]
        self.assertEqual(self.lab.launch("api", *args)["argv"], args)
        self.assertEqual(self.lab.launch("-p", "dev")["argv"], ["-p", "dev"])
        self.assertEqual(self.lab.launch("review")["argv"][-1], "review")

    def test_invalid_settings_are_rejected_before_launch(self):
        for value in (
            None,
            {"auto_no_sleep": "no"},
            {"unknown": True},
            {"share_history": 1},
            {"projects": {"login": "/tmp"}},
            {"projects": {"app": "~/project"}},
            {"projects": {"abc": "../untrusted"}},
            {"approval": "-y"},
            {"sandbox": "all"},
        ):
            self.lab.config.write_text(json.dumps(value))
            self.lab.call("request", rc=2)
            self.assertFalse((self.lab.home / "probes").exists())
            self.assertFalse((self.lab.home / "launches").exists())

    def test_bad_config_never_blocks_the_sleep_control(self):
        self.lab.config.write_text("{")
        self.assertIn("SleepDisabled", self.lab.call("nosleep", "status").stdout)
