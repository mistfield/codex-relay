import fcntl
import os
import pty
import re
import select
import signal
import struct
import subprocess
import termios
import time
import unittest

import test_codex_accounts as setup


class Terminal(unittest.TestCase):
    def setUp(self):
        self.lab = setup.Launcher()
        self.lab.setUp()
        self.addCleanup(self.lab.doCleanups)
        self.lab.set_status("OK", "err", "week")
        self.lab.lock("2")
        self.master, self.slave = pty.openpty()
        self.addCleanup(os.close, self.master)
        self.addCleanup(os.close, self.slave)
        self.saved = termios.tcgetattr(self.slave)
        self.resize(95, 23)
        self.env = {**self.lab.env, "COLUMNS": "29", "TERM": "xterm-256color"}
        self.cmd = [
            "/bin/zsh",
            "-f",
            "-c",
            'source "$1"; shift; export PATH="$HOME/.local/bin:$PATH"; codex acc list "$@"',
            "test",
            str(setup.SHELL),
        ]

    def start(self, *args):
        self.p = subprocess.Popen(
            self.cmd + list(args),
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            env=self.env,
            cwd=self.lab.cwd,
            start_new_session=True,
        )
        self.addCleanup(self.terminate)
        self.seen = b""

    def terminate(self):
        if self.p.poll() is None:
            os.killpg(self.p.pid, signal.SIGTERM)
            self.p.wait(4)

    def resize(self, cols, rows):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

    def until(self, needle, deadline=12):
        end = time.monotonic() + deadline
        data = b""
        while time.monotonic() < end:
            if select.select([self.master], [], [], 0.12)[0]:
                part = os.read(self.master, 65536)
                data += part
                self.seen += part
                if needle in data:
                    return data
            elif self.p.poll() is not None:
                break
        self.fail((needle, data[-250:]))

    def frame(self, needle=b"q quit", deadline=12):
        end = time.monotonic() + deadline
        out = b""
        while time.monotonic() < end:
            if select.select([self.master], [], [], 0.06)[0]:
                part = os.read(self.master, 65536)
                self.seen += part
                out += part
            elif self.p.poll() is not None:
                break
            else:
                visible = out.split(b"\033[2J")[-1]
                if needle in visible and b"q quit" in visible:
                    return visible
        self.fail((needle, out[-220:]))

    def test_tabs(self):
        self.start()
        first = self.frame(b"Limits unavailable for 2")
        self.assertIn(b"[Limits]", first)
        self.assertIn(b"WEEK LEFT", first)
        self.assertIn(b"w dates", first)
        self.assertNotIn(b"@example", first)
        self.assertNotIn(b"ERR", first)
        self.assertNotIn(b"codex acc ls", first)
        os.write(self.master, b"\t")
        second = self.frame(b"[Accounts]")
        self.assertIn(b"test2@example.com", second)
        os.write(self.master, b"\x1b[B")
        self.assertRegex(self.frame(), rb"> +2 +BUSY")
        os.write(self.master, b"\r")
        details = self.frame(b"Account 2")
        self.assertIn(b"Could not fetch rate limits", details)
        self.assertIn(b"test2@example.com", details)
        os.write(self.master, b"\x1b")
        self.frame(b"[Accounts]")
        os.write(self.master, b"\x1b[D")
        self.frame(b"[Limits]")
        os.write(self.master, b"w")
        self.assertIn(b"w timers", self.frame(b"RESET AT"))
        self.assertEqual(len((self.lab.home / "probes").read_text().splitlines()), 3)
        self.lab.set_status("OK", "OK", "week")
        gate = self.lab.home / "hold-refresh"
        gate.touch()
        try:
            os.write(self.master, b"r")
            self.frame(b"Checking accounts")
        finally:
            gate.unlink(missing_ok=True)
        final = self.frame(b"Next ")
        self.assertNotIn(b"Limits unavailable", final)
        self.assertRegex(final, rb"> +2 +BUSY")
        self.assertEqual(len((self.lab.home / "probes").read_text().splitlines()), 6)
        self.resize(47, 12)
        smaller = self.frame(b"w timers")
        clean = re.sub(rb"\033\[[?0-9;]*[A-Za-z]", b"", smaller).decode()
        self.assertLessEqual(max(map(len, clean.splitlines())), 47)
        os.write(self.master, b"q")
        self.assertIn(b"\033[?25h", self.until(b"\033[?1049l"))
        self.assertEqual(self.p.wait(4), 0)
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)
        self.assertNotRegex(self.seen.decode(errors="ignore"), r"[а-яА-ЯёЁ]")

    def test_interrupt(self):
        self.start()
        self.frame(b"[Limits]")
        os.killpg(self.p.pid, signal.SIGINT)
        self.assertIn(b"\033[?25h", self.until(b"\033[?1049l"))
        self.assertIn(self.p.wait(4), (130, -signal.SIGINT))
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)

    def test_slow_client_quit(self):
        self.lab.set_status("OK", "slow", "week")
        self.start()
        self.frame(b"CHECKING")
        os.write(self.master, b"\t")
        self.frame(b"[Accounts]")
        os.write(self.master, b"\x1b[B")
        self.assertIn(b"[Accounts]", self.frame())
        os.write(self.master, b"q")
        self.assertIn(b"\033[?25h", self.until(b"\033[?1049l", 2))
        self.assertEqual(self.p.wait(2), 0)
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)
        self.assertFalse((self.lab.profiles / ".relay-cache/profiles.json").exists())

    def test_existing_shell(self):
        self.cmd[-1] = str(setup.LEGACY_SHELL)
        self.start()
        first = self.frame(b"Next ")
        self.assertIn(b"[Limits]", first)
        self.assertEqual(len([ln for ln in first.splitlines() if re.match(b"^[> ] *[0-9]", ln)]), 3)
        os.write(self.master, b"\x1b")
        self.until(b"\033[?1049l")
        self.assertEqual(self.p.wait(4), 0)
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)


if __name__ == "__main__":
    unittest.main(verbosity=2)
