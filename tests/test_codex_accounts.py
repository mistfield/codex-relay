"""Isolated tests for the local zsh launcher, using a fake Codex CLI, no network."""

import json
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
BIN = HERE.parent / "bin"
SHELL = HERE.parent / "shell/codex-relay.zsh"
LEGACY_SHELL = HERE / "fixtures/legacy.zsh"
FAKE = r"""#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
home=Path.home()
folder = os.getenv('CODEX_HOME')
label = '1' if not folder else Path(folder).name
if folder and label.isdigit(): label = str(int(label)+1)
if sys.argv[1:3] == ['app-server','--stdio']:
    with (home/'probes').open('a') as f: print(label,file=f)
    status=json.loads((home/'statuses').read_text()).get(label,'OK')
    # Let the terminal test observe a pending refresh before the final output.
    until_refresh = time.monotonic() + 6
    while (home/'hold-refresh').exists() and time.monotonic() < until_refresh:
        time.sleep(.02)
    if status=='slow': time.sleep(8.0)
    if status=='transient' and (home/'probes').read_text().splitlines().count(label)==1:
        status='err'
    for ln in sys.stdin:
        msg=json.loads(ln)
        if 'id' not in msg: continue
        out={'id':msg['id'],'result':{}}
        if msg['method']=='account/read':
            acct={'type':'chatgpt','email':f'test{label}@example.com','planType':'plus'}
            if status == 'api': acct['type']='apiKey'
            out['result']['account']=None if status=='login' else acct
        if msg['method']=='account/rateLimits/read':
            out['result']['rateLimits']={'planType':'plus','primary':{'usedPercent':100 if status=='5h' else 0},'secondary':{'usedPercent':100 if status=='week' else 1}}
            if status=='deny':out['result']['ordinaryUsageAllowed']=False
            if status=='missing':out['result']['rateLimits']={}
            if status=='err':out={'id':msg['id'],'error':{'message':'offline'}}
        print(json.dumps(out),flush=True)
    sys.exit(0)
result={'account': label,'cwd':os.getcwd(),'argv':sys.argv[1:]}
with (home/'launches').open('a') as f: print(json.dumps(result),file=f)
print(json.dumps(result),flush=True)
until=time.monotonic()+float(os.getenv('FAKE_HOLD',0))
while time.monotonic()<until and not (home/'release').exists(): time.sleep(0.05)
sys.exit(int(os.getenv('FAKE_EXIT',0)))
"""


class Launcher(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name).resolve()
        self.bin = self.home / ".local/bin"
        self.bin.mkdir(parents=True)
        self.profiles = self.home / ".codex-accounts"
        self.locks = self.profiles / ".relay-locks"
        self.locks.mkdir(parents=True)
        for name in (
            ".codex",
            ".codex-accounts/1",
            ".codex-accounts/2",
            "Projects/website",
            "Projects/service",
            "Projects/docs",
            "Directory with spaces",
        ):
            (self.home / name).mkdir(parents=True)
        self.cwd = self.home / "Directory with spaces"
        self.config = self.home / ".config/codex-relay/config.json"
        self.config.parent.mkdir(parents=True)
        self.config.write_text(
            json.dumps(
                {
                    "projects": {
                        "web": "~/Projects/website",
                        "api": "~/Projects/service",
                        "docs": "~/Projects/docs",
                    },
                    "share_history": True,
                    "share_config": True,
                    "sandbox": "workspace-write",
                    "approval": "on-request",
                }
            )
        )
        self.cli = self.bin / "codex"
        self.cli.write_text(FAKE)
        self.cli.chmod(0o700)
        for src in BIN.glob("codex*"):
            if src.name != "codex-tile" and src.is_file():
                shutil.copy2(src, self.bin / src.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("CODEX_")}
        self.env.update(
            HOME=str(self.home),
            CODEX_RELAY_SKIP_POWER="1",
            CODEX_NOSLEEP_FAKE_STATE="0",
            CODEX_RELAY_SKIP_TILE="1",
            CODEX_RELAY_CODEX_BIN=str(self.cli),
            NO_COLOR="1",
            PYTHONDONTWRITEBYTECODE="1",
        )
        self.set_status()

    def set_status(self, *statuses):
        (self.home / "statuses").write_text(json.dumps({str(i): s for i, s in enumerate(statuses, 1)}))

    def call(self, *args, old=False, rc=0, **env):
        rcfile = LEGACY_SHELL if old else SHELL
        p = subprocess.run(
            [
                "/bin/zsh",
                "-f",
                "-c",
                'source "$1"; shift; export PATH="$HOME/.local/bin:$PATH"; codex "$@"',
                "test",
                str(rcfile),
                *args,
            ],
            env={**self.env, **env},
            cwd=self.cwd,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(p.returncode, rc, (p.stderr, p.stdout))
        return p

    def launch(self, *args, **kw):
        return json.loads(self.call(*args, **kw).stdout)

    def lock(self, account="", pid=None, filename="live", **kw):
        data = {
            "account": account,
            "pid": os.getpid() if pid is None else pid,
            "updated_at": time.time(),
            "cwd": str(self.home / "Projects/website"),
            **kw,
        }
        path = self.locks / (filename + ".json")
        path.write_text(json.dumps(data))
        return path

    def test_list_current_busy_ready_limited(self):
        self.set_status("OK", "5h", "OK")
        self.lock("1", session_id="this-one")
        listing = self.call("acc", "list", CODEX_THREAD_ID="this-one").stdout
        self.assertRegex(listing, r"\*1 +BUSY +web")
        self.assertRegex(listing, r"2 +5H LIMIT")
        self.assertRegex(listing, r"3 +READY")
        self.assertNotIn("\033", listing)
        self.assertNotIn("*", self.call("acc", "list").stdout)
        self.assertRegex(
            self.call("acc", "list", CODEX_HOME=str(self.profiles / "2")).stdout, r"\*3 +READY"
        )

    def test_only_one_browser_command(self):
        self.set_status("5h", "err", "OK")
        self.lock("2")
        redirected = self.call("acc", "list").stdout
        self.assertNotIn("example.com", redirected)
        self.assertNotIn("offline", redirected)
        self.assertEqual(len(redirected.splitlines()), 4)
        self.assertRegex(redirected, r"2 +BUSY +web")
        self.assertNotRegex(redirected, r"[А-Яа-яЁё]")
        self.assertNotIn("\033", redirected)
        self.assertIn("Unknown account command 'ls'", self.call("acc", "ls", rc=2).stderr)
        self.assertEqual(self.call("acc", "list", old=True).stdout, redirected)
        for flag in ["-i", "-e", "-w", "--email", "--tabs", "--wide", "2"]:
            err = self.call("acc", "list", flag, rc=2).stderr
            self.assertIn("usage: codex acc list [-h]", err)
        for args in [("acc", "help"), ("acc", "list", "--help")]:
            out = self.call(*args).stdout
            self.assertNotRegex(out, r"[А-Яа-яЁё]")
            self.assertNotIn("codex acc ls", out)
            self.assertNotIn("codex acc list -", out)
        self.assertEqual(self.call("acc", "help").stdout.count("codex acc list"), 1)

    def test_auto_checks_limits_and_skips_busy(self):
        self.lock("1")
        self.set_status("OK", "week", "OK")
        res = self.launch("web", "-m", "example", "мой текст")
        self.assertEqual(res["account"], "3")
        self.assertEqual(Path(res["cwd"]), self.home / "Projects/website")
        self.assertEqual(res["argv"][-3:], ["-m", "example", "мой текст"])
        self.assertNotIn("1", (self.home / "probes").read_text().splitlines())
        self.assertEqual(len(list(self.locks.glob("*.json"))), 1)

    def test_no_queue_busy(self):
        for i in range(1, 4):
            self.lock(str(i), filename=str(i))
        p = self.call(rc=1)
        self.assertIn("No accounts available.", p.stderr)
        self.assertIn("codex acc list", p.stderr)
        self.assertFalse((self.home / "launches").exists())
        self.assertFalse((self.home / "probes").exists())
        self.assertEqual(len(list(self.locks.glob("*.json"))), 3)

    def test_no_guess_when_limits_unavailable(self):
        for values in [("week", "5h", "deny"), ("login", "api", "err"), ("missing", "err", "5h")]:
            self.set_status(*values)
            self.assertIn("codex acc list", self.call(rc=1).stderr)
        self.assertFalse((self.home / "launches").exists())
        self.assertEqual(list(self.locks.glob("*.json")), [])

    def test_connection_error_retry_and_diagnostic(self):
        self.set_status("week", "transient", "5h")
        self.assertEqual(self.launch()["account"], "2")
        probes = (self.home / "probes").read_text().splitlines()
        self.assertEqual({x: probes.count(x) for x in probes}, {"1": 1, "2": 2, "3": 1})
        self.set_status("week", "err", "5h")
        self.assertIn("codex acc list", self.call(rc=1).stderr)

    def test_validates_cache_before_launch(self):
        self.set_status("OK", "5h", "week")
        self.assertIn("READY", self.call("acc", "list").stdout)
        self.set_status("week", "5h", "OK")
        self.assertEqual(self.launch()["account"], "3")

    def test_stale_and_malformed(self):
        stale = self.lock("1", pid=2147483647, filename="2147483647")
        self.lock("1", pid="oops", filename="oops")
        self.lock("1", pid=10**50, filename="huge")
        (self.locks / "broken.json").write_text('{"a":')
        (self.locks / "array.json").write_text("[]")
        self.assertNotIn("BUSY", self.call("acc", "list").stdout)
        self.assertTrue(stale.exists())
        self.assertEqual(self.launch()["account"], "1")

    def test_existing_queue(self):
        self.lock(queued_at=time.time() - 1, reserved_account="1")
        self.assertRegex(self.call("acc", "list").stdout, r"1 +RESERVED")
        self.assertEqual(self.launch()["account"], "2")
        self.set_status("OK", "5h", "week")
        self.call(rc=1)
        self.lock(queued_at=time.time() - 1000, updated_at=time.time() - 1000, reserved_account="1")
        self.assertEqual(self.launch()["account"], "1")

    def test_shell_current_dir_alias_and_preexisting_tab(self):
        self.assertEqual(self.launch()["cwd"], str(self.cwd))
        self.assertEqual(self.launch("docs", old=True)["cwd"], str(self.home / "Projects/docs"))
        self.assertEqual(self.launch("api")["cwd"], str(self.home / "Projects/service"))
        self.assertNotIn("free", self.call("acc", "help").stdout)
        for words in [
            ("free",),
            ("acc", "free"),
            ("free", "web"),
            ("free", "logout"),
            ("free", "--help"),
        ]:
            self.assertEqual(self.call(*words, rc=2).returncode, 2)
        self.assertIn("automatically", self.call("free", "web", old=True, rc=2).stderr)

    def test_manual_normal_and_exit(self):
        r = self.launch("2", "web", "--sandbox", "read-only", "test")
        self.assertEqual(r["account"], "2")
        self.assertIn("read-only", r["argv"])
        self.assertNotIn("danger-full-access", r["argv"])
        self.assertEqual(self.launch("docs", "hello")["account"], "1")
        self.assertEqual(
            self.launch("exec", "hello", FAKE_EXIT="7", rc=7)["argv"][-2:], ["exec", "hello"]
        )
        self.assertFalse(list(self.locks.glob("*.json")))

    def test_named_account(self):
        (self.profiles / "work").mkdir()
        self.set_status("week", "5h", "login")
        self.assertEqual(self.launch()["account"], "work")

    def test_stale_writer_is_not_a_terminal(self):
        folder = self.home / ".codex/thread-writer-locks"
        folder.mkdir()
        path = folder / "01010101-abcd.lock"
        with path.open("w"):
            self.assertRegex(self.call("acc", "list").stdout, r"1 +READY")
            self.assertEqual(self.launch()["account"], "1")
        self.assertRegex(self.call("acc", "list").stdout, r"1 +READY")
        self.assertEqual(self.launch()["account"], "1")

    def test_simultaneous_launches(self):
        with ThreadPoolExecutor(max_workers=3) as pool:
            try:
                jobs = [pool.submit(self.launch, "web", FAKE_HOLD="7") for _ in range(3)]
                limit = time.monotonic() + 5
                launches = self.home / "launches"
                while time.monotonic() < limit:
                    if launches.exists() and len(launches.read_text().splitlines()) == 3:
                        break
                    time.sleep(0.03)
                self.assertEqual(self.call("acc", "list").stdout.count("BUSY"), 3)
                self.call(rc=1)
            finally:
                (self.home / "release").touch()
            self.assertEqual({j.result()["account"] for j in jobs}, {"1", "2", "3"})
        self.assertFalse(list(self.locks.glob("*.json")))
        self.assertEqual(self.call("acc", "list").stdout.count("READY"), 3)


if __name__ == "__main__":
    unittest.main(verbosity=2)
