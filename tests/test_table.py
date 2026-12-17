import datetime as dt
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

base = Path(__file__).resolve().parents[1] / "bin"
sys.path.insert(0, str(base))

import codex_accounts_ui as ui
import codex_activity as activity


class Table(unittest.TestCase):
    def screenshot(self, colors=False):
        # Fully synthetic windows relative to a fixed local morning in every timezone.
        stamp = dt.datetime(2030, 12, 18, 8).timestamp()
        profiles = []
        for number in range(1, 11):
            status = {1: "5H LIMIT", 2: "5H LIMIT", 3: "WEEK LIMIT", 4: "ERR (offline)"}.get(
                number, "OK"
            )
            profiles.append(
                dict(
                    name=str(number),
                    email=f"test{number}@example.com",
                    status=status,
                    plan="plus",
                    primary=None
                    if number == 4
                    else {
                        "usedPercent": 100 if number in (1, 2) else 0,
                        "resetsAt": stamp + 6900,
                    },
                    secondary=None
                    if number == 4
                    else {
                        "usedPercent": 100 if number == 3 else 50,
                        "resetsAt": stamp + (71 if number == 3 else 141) * 3600,
                    },
                )
            )
        live = activity.Availability(
            {"4": "web", "7": "web", "10": "web"},
            "",
            set(),
            [r for r in profiles if r["name"] in ("5", "6")],
        )
        return ui.View(profiles, live, color=colors, now=stamp)

    def test_screenshot(self):
        v = self.screenshot()
        lines = v.table(95)
        self.assertLessEqual(max(map(len, lines)), 64)
        self.assertEqual(len(lines), 11)
        txt = "\n".join(lines)
        for hidden in ["EMAIL", "PLAN", "plus", "ERR", " OK ", "example.com", "failed"]:
            self.assertNotIn(hidden, txt)
        for key in [
            "5H LIMIT",
            "WEEK LIMIT",
            "1h 55m",
            "2d 23h",
            "5d 21h",
            "BUSY",
            "READY",
            "web",
            "100%",
        ]:
            self.assertIn(key, txt)
        self.assertIn("BUSY", lines[4])
        self.assertNotIn("0%", lines[4])
        self.assertIn("Next → 5", v.footer(90)[0])
        self.assertIn("Limits unavailable for 4", v.footer(90)[1])
        self.assertNotIn("codex acc ls", v.footer(90)[1])
        self.assertNotRegex(txt, r"[А-Яа-яЁё]")
        self.assertEqual(sum("@example.com" in s for s in v.table(65, emails=True)), 10)
        self.assertIn("18 Dec", v.table(80, wide=True)[1])
        details = "\n".join(v.details(3, 55))
        self.assertIn("BUSY", details)
        self.assertIn("Could not fetch rate limits.", details)

    def test_panes_and_long_values(self):
        for color in [True, False]:
            v = self.screenshot(colors=color)
            v.rows[1]["email"] = "w" * 155 + "@example.com"
            v.rows[0]["id"] = "long-account-name" * 4
            v.rows[7]["project"] = "東京-very-long"
            for width in [*range(12, 100), 110, 140, 180, 260]:
                for emails, wide in [(False, False), (False, True), (True, False)]:
                    lines = v.table(width, emails=emails, wide=wide)
                    self.assertEqual(len(lines), 11)
                    for line in lines + v.footer(width) + v.details(1, width):
                        self.assertLessEqual(ui.cells(ui.ANSI_RE.sub("", line)), width, (line, width))
                        if not color:
                            self.assertNotIn("\033", line)

    def test_interactive_frames(self):
        v = self.screenshot(colors=True)
        for width in [32, 41, 60, 80, 96, 120]:
            for height in (4, 7, 9, 14, 23, 36):
                for detail, emails in [(False, False), (False, True), (True, True)]:
                    frame = ui._frame(v, width, height, 9, emails, False, detail)
                    self.assertLessEqual(len(frame), height)
                    self.assertLessEqual(max(ui.cells(ui.ANSI_RE.sub("", ln)) for ln in frame), width)
                    if not detail and height >= 7:
                        self.assertIn("> 10", ui.ANSI_RE.sub("", "\n".join(frame)))

    def test_bad_limit_data(self):
        for bad in (None, True, "?", -1, 107):
            self.assertEqual(ui.window({"usedPercent": bad}, False, 0).left, "-")
        self.assertEqual(ui.window({"usedPercent": 0, "resetsAt": 18000}, False, 0).relative, "")
        self.assertEqual(ui.window({"usedPercent": 100, "resetsAt": 600}, False, 0).relative, "10m")
        self.assertEqual(ui.duration(0), "now")
        self.assertEqual(ui.duration(7300), "2h 2m")

    def test_only_real_terminal_clients(self):
        profiles = [{"name": str(i), "profile_dir": f"/tmp/profile-{i}"} for i in range(1, 5)]
        paths = [Path(p["profile_dir"]).resolve() for p in profiles]
        logs = "".join(
            f"p{n + 1000}\nfcwd\nn{Path.home()}/Projects/docs\nf{fd}\nn{device}\nf3\nn{paths[n]}/tmp/arg0-macos/codex-arg0abc/.lock\n"
            for n, (fd, device) in enumerate(
                [(0, "/dev/ttys002"), (10, "/dev/ttys003"), (1, "/dev/null"), (1, "/dev/ttys004")]
            )
        )
        with patch("codex_activity.subprocess.run") as run:
            run.return_value.stdout = logs
            self.assertEqual(activity._outside_relay(profiles, {}), {"1": "docs", "4": "docs"})
            run.return_value.stdout = (
                "p1000\nfcwd\nn/opt/example\nf0\nn/dev/ttys004\nf11\nn"
                + str(paths[1])
                + "/logs_2.sqlite\n"
            )
            self.assertEqual(activity._outside_relay(profiles, {}), {"2": "example"})

    def test_partial_results(self):
        invalid = [
            None,
            {},
            False,
            {"usedPercent": None},
            {"usedPercent": True},
            {"usedPercent": "1"},
            {"usedPercent": 100},
            {"usedPercent": -1},
            {"usedPercent": 1, "resetsAt": "xx"},
        ]
        profiles = [{"name": str(i), "status": "OK", "primary": w} for i, w in enumerate(invalid)]
        self.assertFalse(activity.verified_ranking(profiles))
        good = {"name": "p", "status": "OK", "primary": {"usedPercent": 99}}
        self.assertEqual(activity.verified_ranking([good]), [good])

    def test_rank_and_project(self):
        with patch("codex_activity.settings") as config:
            config.return_value.projects = {"web": Path.home() / "Projects/website"}
            self.assertEqual(
                activity.short_project_name(str(Path.home() / "Projects/website/dir")), "web"
            )
        self.assertEqual(
            activity.short_project_name(str(Path.home() / "Projects/docs-other")), "docs-other"
        )
        a = {"name": "1", "status": "OK", "primary": {"usedPercent": 0}}
        b = {"name": "2", "status": "OK", "primary": {"usedPercent": 12}}
        c = {"name": "3", "status": "OK", "primary": {"usedPercent": 99}}
        self.assertEqual(activity.verified_ranking([a, b, c]), [b, a, c])


if __name__ == "__main__":
    unittest.main(verbosity=2)
