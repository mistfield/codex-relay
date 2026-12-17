"""Check installation from a checkout with a clean home and an unrelated native client."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from test_codex_accounts import BIN, FAKE

ROOT = BIN.parent


class Install(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="relay home ")
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name).resolve()
        self.bin = self.home / ".local/bin"
        self.bin.mkdir(parents=True)
        self.cli = self.bin / "codex"
        self.cli.write_text(FAKE)
        self.cli.chmod(0o700)
        self.env = dict(
            HOME=str(self.home),
            PATH=f"{self.bin}:{os.path.dirname(sys.executable)}:{os.environ['PATH']}",
            PYTHONDONTWRITEBYTECODE="1",
            LANG="en_US.UTF-8",
        )
        (self.home / ".codex").mkdir()
        (self.home / "statuses").write_text("{}")

    def execute(self, *args, rc=0):
        result = subprocess.run(
            args, cwd=self.home, env=self.env, timeout=12, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, rc, result.stderr + result.stdout)
        return result

    def install(self, *args, rc=0):
        return self.execute(sys.executable, ROOT / "install.py", *args, rc=rc)

    def test_readme_in_a_clean_home_and_safe_uninstall(self):
        self.install()
        self.install()
        self.install("check")
        self.assertTrue((self.bin / "codex-relay").is_symlink())
        self.assertFalse((self.home / ".zshrc").exists())
        cmd = 'source "$HOME/.local/bin/codex-relay.zsh"; codex "$@"'
        self.assertIn("READY", self.execute("/bin/zsh", "-fc", cmd, "zsh", "acc", "list").stdout)
        self.assertEqual(
            json.loads(self.execute("/bin/zsh", "-fc", cmd, "zsh", "hello").stdout)["argv"], ["hello"]
        )
        self.assertIn("Codex Relay", self.execute("codex-relay", "acc", "help").stdout)
        self.assertIn("READY", self.execute("codex-acc-ls").stdout)
        self.assertIn("closed", self.execute("codex-nosleep", "--help").stdout.lower())
        (self.bin / "codex-tile").unlink()
        (self.bin / "codex-tile").write_text("keep")
        self.install("uninstall")
        self.install("uninstall")
        self.assertTrue((self.home / ".codex").is_dir())
        self.assertEqual(self.cli.read_text(), FAKE)
        self.assertEqual((self.bin / "codex-tile").read_text(), "keep")
        self.assertFalse((self.bin / "codex-relay").is_symlink())

    def test_conflicts_leave_existing_files_and_links_untouched(self):
        conflict = self.bin / "codex-relay.zsh"
        conflict.symlink_to("missing")
        result = self.install(rc=2)
        self.assertIn("Already exists", result.stderr)
        self.assertEqual(conflict.readlink(), Path("missing"))
        self.assertFalse((self.bin / "codex-relay").exists())
        self.install("check", rc=2)
