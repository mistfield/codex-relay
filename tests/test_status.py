"""Drive the actual launcher on a small pseudo-terminal, with synthetic client output."""

import contextlib
import io
import json
import os
import re
import select
import signal
import sys
import termios
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bin"))

import codex_accounts_ui as ui
import test_tabs as terminal
from codex_status import LaunchStatus, hud_font, status_lines
from test_resume import make_log

ENTER, EXIT = b"\033[?1049h", b"\033[?1049l"
TITLE = re.compile(rb"\033\][^\x07]*\x07")
CSI = re.compile(rb"\033\[[?0-9;]*[A-Za-z]")

# Return a usage event twice, then exit normally. The alternate screen emulates a TUI.
CLIENT = r"""
import uuid
sid = str(uuid.uuid4())
sessions = Path(folder or home / '.codex') / 'sessions'
sessions.mkdir(exist_ok=True)
path = sessions / ('rollout-test-' + sid + '.jsonl')
rows = [
    dict(type='session_meta', payload=dict(id=sid, cwd=os.getcwd(), source='cli')),
    dict(type='event_msg', payload=dict(type='user_message', message='Test message')),
]
if label != '3':
    rows.append(dict(type='event_msg', payload=dict(type='task_complete',
        error=dict(codex_error_info='usage_limit_exceeded', message='test'))))
path.write_text(''.join(json.dumps(item)+'\n' for item in rows))
print('\033[?1049h\033[HCLIENT ' + label + '\033[?1049l', end='', flush=True)
"""


class Style(unittest.TestCase):
    def test_small_panes_and_colors(self):
        for icons in (False, True):
            for width in (2, 8, 12, 18, 29, 85):
                for height in (1, 2, 22):
                    for action in ("checking accounts", "switching  1 → " + "x" * 100, ""):
                        kw = dict(width=width, height=height, icons=icons, awake=True)
                        plain = status_lines(action, color=False, **kw)
                        full = status_lines(action, color=True, **kw)
                        self.assertLessEqual(len(plain), min(height, 2))
                        self.assertEqual([ui.ANSI_RE.sub("", row) for row in full], plain)
                        for row in plain:
                            self.assertLess(ui.cells(row), width)
                            self.assertNotIn("\033", row)
        lines = status_lines("checking accounts", awake=False, width=60, height=10)
        self.assertEqual(len(lines), 1)
        self.assertNotIn("no-sleep", lines[0])

    def test_icons_advance_and_no_missing_font_required(self):
        with patch.dict(os.environ, CODEX_HUD_FONT="0", TERM="xterm-kitty"):
            self.assertFalse(hud_font())
        kw = dict(awake=True, width=80, height=10, color=False, icons=True)
        frames = [status_lines("checking accounts", tick=t, **kw) for t in range(289)]
        self.assertEqual(frames[0], frames[-1])
        self.assertEqual(len({f[0][0] for f in frames}), 12)
        self.assertEqual(len({f[1][0] for f in frames}), 288)

    def test_pipes_get_no_control_sequences(self):
        out = io.StringIO()
        with contextlib.redirect_stderr(out):
            status = LaunchStatus()
            status.awake = True
            status.checking()
            status.switching("1", "2")
            status.launch()
            status.close()
        self.assertEqual(out.getvalue(), "")


class Display(unittest.TestCase):
    start = terminal.Terminal.start
    resize = terminal.Terminal.resize
    terminate = terminal.Terminal.terminate
    until = terminal.Terminal.until

    def setUp(self):
        terminal.Terminal.setUp(self)
        self.cmd[3] = self.cmd[3].replace("codex acc list", "codex")
        (self.lab.locks / "live.json").unlink()
        self.lab.set_status()
        self.env.update(
            CODEX_NOSLEEP_FAKE_STATE="1",
            CODEX_HUD_FONT="0",
            CODEX_RELAY_DRAIN_SEC="0",
            CODEX_RELAY_GRACE_SEC="0.08",
        )

    def finish(self, code=0, deadline=12):
        stop = time.monotonic() + deadline
        while time.monotonic() < stop:
            if select.select([self.master], [], [], 0.05)[0]:
                self.seen += os.read(self.master, 65536)
            elif self.p.poll() is not None:
                break
        self.assertIn(
            self.p.poll(), (130, -signal.SIGINT) if code == 130 else (code,), self.seen[-350:]
        )
        self.assertEqual(termios.tcgetattr(self.slave), self.saved)
        self.assertNotIn(b"\033[3J", self.seen)
        self.assertNotIn(b"Traceback", self.seen)
        self.assertEqual(self.seen.count(b"\033[?25l"), self.seen.count(b"\033[?25h"))
        self.assertFalse(list(self.lab.locks.glob("*.json")))

    def test_two_switches_show_only_the_current_status(self):
        fake = self.lab.cli.read_text().replace("print(json.dumps(result),flush=True)", CLIENT)
        self.lab.cli.write_text(
            fake.replace("    for ln in sys.stdin:", "    time.sleep(.28)\n    for ln in sys.stdin:")
        )
        self.start("web")
        self.finish()
        text = CSI.sub(b"", TITLE.sub(b"", self.seen)).decode()
        for msg in ("checking accounts", "no-sleep active", "switching  1 → 2", "switching  2 → 3"):
            self.assertIn(msg, text)
        for msg in (
            "Usage limit",
            "New chat",
            "codex ·",
            "source",
            "session",
            "Full Access",
            "Resumed",
            "ready",
            "launching",
        ):
            self.assertNotIn(msg, text)
        self.assertNotIn("\n", text)
        self.assertIn("codex · 3 · web", self.seen.decode())
        self.assertEqual(
            [json.loads(s)["account"] for s in (self.lab.home / "launches").read_text().splitlines()],
            ["1", "2", "3"],
        )
        spans = self.seen.split(ENTER)
        self.assertEqual(len(spans), 7)
        for span in spans[1:]:
            self.assertIn(EXIT, span)
            if span.startswith(b"\033[?25l"):
                self.assertNotIn(b"CLIENT", span.split(EXIT)[0])
            else:
                self.assertIn(b"CLIENT", span)
        self.assertNotIn(b"\033[3", self.seen)  # NO_COLOR, no absolute row beyond row two.
        self.assertNotIn(b"\033[?2026l", self.seen)
        self.assertEqual(self.seen.count(ENTER), self.seen.count(EXIT))

    def test_interrupted_client_still_resets_modes(self):
        # Simulate a client holding an alternate buffer and a hidden cursor at termination.
        client = CLIENT.replace(
            "print('\\033[?1049h",
            "if label == '1':\n"
            "    print('\\033[?1049h\\033[?25l\\033[?2026h', end='', flush=True)\n"
            "    time.sleep(5)\n"
            "print('\\033[?1049h",
        )
        self.lab.cli.write_text(
            self.lab.cli.read_text().replace("print(json.dumps(result),flush=True)", client)
        )
        self.start("web")
        self.until(b"\033[?2026l")
        self.finish()
        self.assertIn(b"\033[?1049l\033[?25h", self.seen)
        self.assertIn(b"CLIENT 3", self.seen)

    def test_failure_appears_after_restoring_the_screen(self):
        self.lab.set_status("missing", "login", "api")
        gate = self.lab.home / "hold-refresh"
        gate.touch()
        self.start("web")
        self.until(b"checking accounts")
        gate.unlink()
        self.finish(1)
        self.assertIn(b"No verified usage data", self.seen.rsplit(EXIT, 1)[-1])
        self.assertNotIn(b"checking", self.seen.rsplit(EXIT, 1)[-1])

    def test_control_c_while_checking_restores_the_screen(self):
        self.lab.set_status("slow", "slow", "slow")
        self.start("web")
        self.until(b"checking accounts")
        os.killpg(self.p.pid, signal.SIGINT)
        self.finish(130, deadline=3)
        self.assertIn(EXIT, self.seen)
        self.assertIn(b"Cancelled", self.seen.split(EXIT)[-1])

    def test_no_alt_screen_with_sleep_off(self):
        self.env["CODEX_NOSLEEP_FAKE_STATE"] = "0"
        gate = self.lab.home / "hold-refresh"
        gate.touch()
        self.start("web", "--no-alt-screen")
        self.until(b"checking accounts")
        gate.unlink()
        self.finish()
        self.assertNotIn(ENTER, self.seen)
        self.assertNotIn(b"no-sleep", self.seen)
        self.assertIn(b"\r\033[2K", self.seen)
        self.assertNotIn(b"\033[H", self.seen)

    def test_native_resume_is_quiet(self):
        sid, _ = make_log(self.lab)
        self.start("web", "resume", sid)
        self.finish()
        before_client = self.seen.partition(b'{"account":')[0]
        self.assertNotIn(b"Resumed", before_client)
        self.assertNotIn(sid.encode(), before_client)
        self.assertNotIn(b"switching", before_client)
        self.assertNotIn("codex ·".encode(), TITLE.sub(b"", before_client))
