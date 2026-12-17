import contextlib
import datetime
import io
import json
import os
import runpy
import sys
import time
import unittest
import uuid
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "bin"))

import codex_history as history
from test_resume import event, lab_setup, make_log


class History(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)
        self.web = self.lab.home / "Projects/website"
        self.base = self.lab.profiles

    def build(self, sid, p, who="1"):
        return history.build_handoff_markdown(p, who, self.base, self.web, sid)

    def test_progress_is_not_final_and_snapshot_immutable(self):
        sid, p = make_log(
            self.lab,
            messages=[
                event("UserMessage", "Check files"),
                event("AgentMessage", "Working", "commentary"),
            ],
        )
        first, info = self.build(sid, p)
        body = first.read_text()
        self.assertIn("Ход работы", body)
        self.assertTrue(info["unanswered"])
        self.assertNotIn("лимит", body)
        with p.open("a") as log:
            print(json.dumps(event("AgentMessage", "Checked", "final_answer")), file=log)
        second, info = self.build(sid, p)
        self.assertNotEqual(first, second)
        self.assertNotIn("Checked", first.read_text())
        self.assertIn("Checked", second.read_text())
        self.assertFalse(info["unanswered"])

    def test_old_fallback_no_duplication_or_tool_data(self):
        def msg(role, text):
            return dict(
                type="response_item", payload=dict(type="message", role=role, content=[{"text": text}])
            )

        rows = [
            msg("developer", "excluded"),
            msg("user", "# AGENTS.md\nexcluded"),
            msg("user", "Q1"),
            msg("assistant", "A1"),
            msg("tool", "excluded"),
            msg("user", "Q2"),
            msg("assistant", "A2"),
        ]
        sid, p = make_log(self.lab, messages=rows)
        dest, info = self.build(sid, p)
        body = dest.read_text()
        self.assertNotIn("excluded", body)
        self.assertFalse(info["unanswered"])
        self.assertLess(body.index("Q1"), body.index("A1"))
        self.assertLess(body.index("A1"), body.index("Q2"))
        self.assertLess(body.index("Q2"), body.index("A2"))
        rows += [event("UserMessage", "Q1"), event("AgentMessage", "A1", "final_answer")]
        sid, p = make_log(self.lab, messages=rows)
        body = self.build(sid, p)[0].read_text()
        self.assertEqual(body.count("Q1"), 1)
        self.assertEqual(body.count("A1"), 1)

    def test_chains_link_only_in_one_project(self):
        root, old = make_log(self.lab, 1, messages=[event("UserMessage", "Project start")])
        txt = history.build_handoff_prompt(root, self.base / "example", old, "Recheck the result")
        another, path = make_log(
            self.lab, 3, messages=[event("UserMessage", txt), event("AgentMessage", "Done", "final")]
        )
        sid, p = make_log(
            self.lab,
            2,
            messages=[
                event("UserMessage", f"Продолжи сессию {another}"),
                event("UserMessage", "One more"),
            ],
        )
        dest, info = self.build(sid, p, "2")
        body = dest.read_text()
        self.assertEqual(info["chain_length"], 3)
        self.assertIn("Project start", body)
        self.assertIn("Recheck the result", body)
        self.assertIn("One more", body)
        self.assertNotIn("Продолжи сессию", body)
        api, log = make_log(
            self.lab,
            3,
            cwd=self.lab.home / "Projects/service",
            messages=[event("UserMessage", "unrelated")],
        )
        child, p = make_log(self.lab, messages=[event("UserMessage", f"Продолжи сессию {api}")])
        dest, info = self.build(child, p)
        self.assertEqual(info["chain_length"], 1)
        self.assertNotIn("unrelated", dest.read_text())

    def test_large_and_untrusted_records(self):
        sid, p = make_log(
            self.lab,
            messages=[
                None,
                [],
                event("UserMessage", "Ё" * 130000),
                event("UserMessage", "Most recent"),
            ],
        )
        dest, info = self.build(sid, p)
        self.assertLessEqual(dest.stat().st_size, 180000)
        self.assertIn("Most recent", dest.read_text())
        self.assertIn("Часть ранней истории", dest.read_text())
        self.assertTrue(info["unanswered"])

    def test_no_snapshot_from_wrong_id_empty_or_other_project(self):
        for sid, path in [make_log(self.lab, messages=[]), make_log(self.lab, cwd=self.lab.cwd)]:
            with self.assertRaises(ValueError):
                self.build(sid, path)
        sid, path = make_log(self.lab)
        with self.assertRaises(ValueError):
            self.build(str(uuid.uuid4()), path)
        self.assertEqual(list((self.base / ".relay-history").iterdir()), [])

    def test_missing_image_private_and_scoped(self):
        raw = {
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{"type": "input_image", "image_url": "data:image/png;base64,dGVzdA=="}],
            },
        }
        item = event("UserMessage", "Look [Image #1]")
        item["payload"]["item"]["content"].append(
            {"type": "local_image", "path": str(self.lab.home / "missing.png")}
        )
        sid, p = make_log(self.lab, messages=[raw, item])
        dest, _ = self.build(sid, p)
        saved = dest.parent / f"image-{sid}-1.png"
        self.assertEqual(saved.read_bytes(), b"test")
        self.assertIn(str(saved), dest.read_text())
        self.assertEqual(saved.stat().st_mode & 0o777, 0o600)


class Supervision(unittest.TestCase):
    def setUp(self):
        self.lab = lab_setup(self)
        self.rel = runpy.run_path(str(self.lab.bin / "codex-relay"))["main"].__globals__
        self.locks = self.lab.locks

    def simulate(
        self,
        days=9,
        explicit=False,
        source="cli",
        trailing=True,
        code="usage_limit_exceeded",
        stale=False,
    ):
        start = time.time() - days * 86400
        stamp = datetime.datetime.fromtimestamp(start, datetime.UTC).isoformat()
        sid, p = make_log(self.lab, cwd=self.lab.cwd, source=source, timestamp=stamp, age=days * 86400)
        program = self.lab.home / "simulated_client"
        program.write_text("""#!/usr/bin/env python3
import json,sys
from pathlib import Path
event=dict(type='event_msg',payload=dict(type='task_complete',error=dict(codex_error_info=sys.argv[3],message='usage limit error')))
if sys.argv[4]: event['timestamp']=sys.argv[4]
with Path(sys.argv[1]).open('a') as out:
    out.write(json.dumps(event))
    if sys.argv[2]=='1':out.write(chr(10))
""")
        program.chmod(0o700)
        result = self.rel["run_supervised_hop"](
            str(program),
            [str(p), "1" if trailing else "0", code, stamp if stale else ""],
            "1",
            self.lab.home / ".codex",
            True,
            str(self.lab.cwd),
            self.locks,
            explicit_resume_path=p if explicit else None,
            allow_existing_growth=True,
        )
        return sid, result

    def test_old_resumed_log_growth_is_seen(self):
        for explicit in [True, False]:
            sid, result = self.simulate(explicit=explicit)
            self.assertEqual(result["session_id"], sid)
            self.assertTrue(result["limit_triggered"])

    def test_last_valid_line_without_newline_is_processed(self):
        sid, result = self.simulate(trailing=False)
        self.assertEqual(result["session_id"], sid)
        self.assertTrue(result["limit_triggered"])

    def test_subagents_stale_events_and_rate_error_do_not_switch(self):
        for args in [dict(source={"subagent": "review"}), dict(stale=True), dict(code="other")]:
            _, result = self.simulate(**args)
            self.assertFalse(result["limit_triggered"])

    def launch(self, *args):
        self.stderr = io.StringIO()
        with contextlib.redirect_stderr(self.stderr):
            return self.rel["main"](["--cwd", str(self.lab.cwd), "--", *args])

    def test_cancelled_automatic_transition_propagates_130(self):
        sid, p = make_log(self.lab, cwd=self.lab.cwd)
        self.rel["run_supervised_hop"] = Mock(
            return_value=dict(limit_triggered=True, session_id=sid, rollout_path=p)
        )
        self.rel["time"] = Mock(wraps=time)
        self.rel["time"].sleep.side_effect = KeyboardInterrupt
        os.environ["CODEX_RELAY_GRACE_SEC"] = "2"
        self.assertEqual(self.launch("test"), 130)
        self.assertEqual(self.rel["run_supervised_hop"].call_count, 1)
        self.assertFalse(list(self.locks.glob("*.json")))

    def test_usage_switch_retains_args_and_fresh_source(self):
        sid, p = make_log(self.lab, cwd=self.lab.cwd)
        os.environ["CODEX_RELAY_GRACE_SEC"] = "0"
        calls = []

        def fake(**kw):
            self.assertTrue((self.locks / f"{os.getpid()}.json").exists())
            calls.append(kw)
            if len(calls) == 1:
                return dict(limit_triggered=True, session_id=sid, rollout_path=p)
            return dict(limit_triggered=False, exit_code=0)

        self.rel["run_supervised_hop"] = fake
        self.assertEqual(self.launch("--sandbox", "read-only", "-m", "demo", "check"), 0)
        first, second = calls
        self.assertEqual(first["account_name"], "1")
        self.assertEqual(second["account_name"], "2")
        self.assertEqual(first["target_dir"], second["target_dir"])
        self.assertIn("read-only", second["cmd_args"])
        self.assertNotIn("danger-full-access", second["cmd_args"])
        self.assertIn("demo", second["cmd_args"])
        self.assertIn(sid, second["cmd_args"][-1])
        self.assertFalse(list(self.locks.glob("*.json")))

    def test_no_replay_for_noninteractive_or_worktree(self):
        sid, p = make_log(self.lab, cwd=self.lab.cwd)
        for mode in ["exec", "review", "--worktree"]:
            mock = Mock(return_value=dict(limit_triggered=True, session_id=sid, rollout_path=p))
            self.rel["run_supervised_hop"] = mock
            self.assertEqual(self.launch(mode, "test"), 2)
            self.assertIn("Cannot preserve", self.stderr.getvalue())
            self.assertEqual(mock.call_count, 1)
            self.assertFalse(list(self.locks.glob("*.json")))

    def test_native_request_survives_early_limit_only_once(self):
        for recorded in [False, True]:
            sid, p = make_log(self.lab, cwd=self.lab.cwd)
            os.environ["CODEX_RELAY_GRACE_SEC"] = "0"
            calls = []
            text = "New request after resume"

            def fake(**kw):
                calls.append(kw)
                if len(calls) == 1:
                    if recorded:
                        with p.open("a") as f:
                            print(json.dumps(event("UserMessage", text)), file=f)
                    return dict(
                        limit_triggered=True, session_id=sid, rollout_path=p, saw_user_message=recorded
                    )
                return dict(limit_triggered=False, exit_code=0)

            self.rel["run_supervised_hop"] = fake
            self.assertEqual(self.launch("resume", sid, text), 0)
            first, second = calls
            prompt = second["cmd_args"][-1]
            note = next(
                f
                for f in (self.lab.profiles / ".relay-history").glob("*/conversation.md")
                if str(f) in prompt
            )
            self.assertEqual((prompt + note.read_text()).count(text), 1)
