use super::*;
use std::{
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::Child,
    ptr,
};

const ENTER: &str = "\x1b[?1049h";
const EXIT: &str = "\x1b[?1049l";
const CHECK: &str = "Checking accounts";
const AWAKE: &str = "no-sleep active";
const CLEAN: &str = "\x1b[0m\x1b[H\x1b[2J";

// Fresh frames and incremental updates must both leave the terminal theme
// visible, even between two dots belonging to the same Braille glyph.
fn assert_default_background(output: &str) {
    let sgr = regex::Regex::new(r"\x1b\[([0-9;:]*)m").unwrap();
    let allowed = regex::Regex::new(r"^(0|38;2;[0-9]+;[0-9]+;[0-9]+|38;5;[0-9]+)$").unwrap();
    for action in sgr.captures_iter(output) {
        assert!(
            allowed.is_match(&action[1]),
            "unexpected SGR {:?}",
            &action[1]
        );
    }
    assert!(!output.contains("\x1b]11;") && !output.contains("\x1b]111"));
}

struct Pty {
    master: File,
    slave: File,
    initial: libc::termios,
    process: Child,
    bytes: Vec<u8>,
    seen: usize,
}
fn attributes(file: &File) -> libc::termios {
    let mut term = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr succeeds before we read the initialized structure.
    unsafe {
        assert_eq!(libc::tcgetattr(file.as_raw_fd(), term.as_mut_ptr()), 0);
        term.assume_init()
    }
}
impl Pty {
    fn start(cmd: &mut Command) -> Self {
        let (mut m, mut s) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 20,
            ws_col: 88,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: both FDs belong to this test. Only stdio goes to the child.
        let (master, slave) = unsafe {
            assert_eq!(
                libc::openpty(&mut m, &mut s, ptr::null_mut(), ptr::null_mut(), &mut size),
                0
            );
            for fd in [m, s] {
                assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
            }
            (File::from_raw_fd(m), File::from_raw_fd(s))
        };
        let initial = attributes(&slave);
        let process = cmd
            .process_group(0)
            .env("TERMINAL_CLIENT", "yes")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        Self {
            master,
            slave,
            initial,
            process,
            bytes: vec![],
            seen: 0,
        }
    }
    fn resize(&self, cols: u16, rows: u16) {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            assert_eq!(
                libc::ioctl(self.slave.as_raw_fd(), libc::TIOCSWINSZ, &size),
                0
            );
        }
    }
    fn pump(&mut self) -> bool {
        let mut fd = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut fd, 1, 50) } <= 0 {
            return false;
        }
        let mut buf = [0u8; 16384];
        let n = self.master.read(&mut buf).unwrap();
        self.bytes.extend_from_slice(&buf[..n]);
        n > 0
    }
    fn until(&mut self, needle: &str) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            let frame = String::from_utf8_lossy(&self.bytes[self.seen..]);
            if frame.contains(needle) {
                self.seen = self.bytes.len();
                return frame.into_owned();
            }
            assert!(
                Instant::now() < end && self.process.try_wait().unwrap().is_none(),
                "Expected {needle:?}, received {} bytes",
                frame.len()
            );
        }
    }
    fn key(&mut self, keys: &str) {
        self.master.write_all(keys.as_bytes()).unwrap();
    }
    fn interrupt(&mut self) {
        unsafe {
            libc::kill(self.process.id() as i32, libc::SIGINT);
        }
    }
    fn finish(mut self, code: i32) -> String {
        let end = Instant::now() + Duration::from_secs(10);
        while self.process.try_wait().unwrap().is_none() {
            self.pump();
            assert!(
                Instant::now() < end,
                "hung client after {} bytes",
                self.bytes.len()
            );
        }
        while self.pump() {}
        let text = String::from_utf8_lossy(&self.bytes).into_owned();
        assert_eq!(self.process.wait().unwrap().code(), Some(code), "{text:?}");
        let final_state = attributes(&self.slave);
        assert_eq!(self.initial.c_lflag, final_state.c_lflag);
        assert_eq!(self.initial.c_iflag, final_state.c_iflag);
        assert_eq!(self.initial.c_cc, final_state.c_cc);
        assert!(!text.contains("\x1b[3J"));
        assert_eq!(
            text.matches("\x1b[?25h").count(),
            text.matches("\x1b[?25l").count(),
            "{text:?}"
        );
        text
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        if self.process.try_wait().ok().flatten().is_none() {
            unsafe {
                libc::kill(-(self.process.id() as i32), libc::SIGKILL);
            }
            let _ = self.process.wait();
        }
    }
}
fn active(mut cmd: Command) -> Command {
    cmd.env("CODEX_NOSLEEP_FAKE_STATE", "1");
    cmd
}

#[test]
fn clear_only_after_a_successful_full_screen_chat() {
    let l = Lab::new();
    let fixture = l.bin.join("codex");
    let script = read(&fixture).replace(
        r#"exit "${CLIENT_EXIT:-0}""#,
        "print 'pToken usage: total=123'\nprint '  codex resume --all'\nexit \"${CLIENT_EXIT:-0}\"",
    );
    executable(&fixture, &script);
    let terminal = |args: &[&str], exit: i32| {
        let output = Pty::start(
            active(l.cmd(args))
                .env("TERM_PROGRAM", "Apple_Terminal")
                .env("CLIENT_EXIT", exit.to_string()),
        )
        .finish(exit);
        // The animation clears its own alternate screen, independently of
        // whether the user opted into clearing the regular screen on exit.
        if let Some((before, rest)) = output.split_once(ENTER) {
            assert!(!before.contains(CLEAN));
            return rest.split_once(EXIT).unwrap().1.to_owned();
        }
        output
    };
    assert!(!terminal(&[], 0).contains(CLEAN));
    l.settings(json!({"clean_exit":true}));
    let out = terminal(&[], 0);
    assert!(
        out.contains("pToken usage:") && out.ends_with(CLEAN),
        "{out:?}"
    );
    assert!(!terminal(&[], 7).contains(CLEAN));
    assert!(!terminal(&["--no-alt-screen"], 0).contains(CLEAN));
    assert!(!terminal(&["exec", "hello"], 0).contains(CLEAN));
    assert!(!terminal(&["--version"], 0).contains(CLEAN));
    let piped = l.run(&[], 0);
    assert!(piped.contains("codex resume --all") && !piped.contains(CLEAN));
}

#[test]
fn clean_exit_leaves_a_failed_sleep_restore_visible() {
    for success in [true, false] {
        let l = power::setup();
        l.settings(json!({"clean_exit":true, "auto_no_sleep":true}));
        executable(
            &l.home.join("toggle"),
            r#"#!/bin/zsh -f
if [[ $1 == 0 ]]; then
  [[ $2 != --non-interactive ]] || exit 1
  print 'simulated authentication' >&2
  [[ ! -f "$HOME/fail" ]] || exit 1
fi
print "$1" > "$HOME/state"
"#,
        );
        if !success {
            l.put("fail", "");
        }
        let out = Pty::start(&mut power::command(&l, &[])).finish(0);
        let (before, after) = out.split_once("simulated authentication").unwrap();
        assert!(before.ends_with(CLEAN) && !out.contains("Restore normal sleep?"));
        assert_eq!(after.ends_with(CLEAN), success, "{out:?}");
        assert_eq!(after.contains("codex-relay nosleep off"), !success);
        assert_eq!(read(l.home.join("state")).trim() == "0", success);
    }
}

#[test]
fn interrupting_archive_confirmation_needs_no_extra_keystroke() {
    let l = Lab::new();
    let mut p = Pty::start(&mut l.cmd(&["account", "archive", "2"]));
    p.until("[y/N]");
    p.interrupt();
    p.finish(130);
    assert!(l.profile(2).is_dir());
    assert!(l.activity("launches").is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn cancelling_incognito_sign_in_releases_the_profile() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["account", "add", "work"]).env("LOGIN_MODE", "hold"));
    p.until("Press Ctrl+C to cancel");
    p.interrupt();
    p.finish(130);
    assert_eq!(l.count(), 0);
    assert!(!l.base.join("work").exists());
    l.run(&["account", "add", "work"], 0);
}
#[test]
fn every_switch_uses_a_single_temporary_screen() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.limited(2, SID2);
    let out = Pty::start(active(l.cmd(&[])).env("PROBE_DELAY", "0.36")).finish(0);
    for value in [
        CHECK,
        "Switching accounts · 1 → 2",
        "Switching accounts · 2 → 3",
        "codex-relay · 2 → 3 · web",
        "CLIENT 3",
    ] {
        assert!(out.contains(value), "{out:?}");
    }
    for hidden in [
        "Waiting",
        "Usage limit",
        "session",
        "Full Access",
        "checking in",
        "New chat",
        "\n",
        SID1,
        SID2,
        AWAKE,
    ] {
        assert!(!out.contains(hidden), "{out:?}");
    }
    assert_eq!(
        out.matches("\x1b[?2026h").count(),
        out.matches("\x1b[?2026l").count()
    );
    assert_eq!(out.matches(ENTER).count(), 6);
    assert_eq!(out.matches(EXIT).count(), 6);
    assert_eq!(l.activity("launches"), ["1", "2", "3"]);
    assert_eq!(l.count(), 0);
}
#[test]
fn repeated_queue_cycles_keep_the_same_hud() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.status(["ok", "five", "weekly"]);
    let mut p = Pty::start(active(l.cmd(&[])).env("CODEX_RELAY_WAIT_POLL_SEC", "1"));
    p.until("CLIENT 1");
    let end = Instant::now() + Duration::from_secs(10);
    while l.activity("probes").iter().filter(|s| *s == "2").count() < 4 {
        p.pump();
        assert!(Instant::now() < end);
    }
    assert_eq!(l.count(), 1);
    l.put("probe-2", "ok");
    let out = p.finish(0);
    let wait = out
        .split_once("CLIENT 1")
        .unwrap()
        .1
        .split_once("CLIENT 2")
        .unwrap()
        .0;
    assert_eq!(wait.matches(ENTER).count(), 2);
    let (_, queued) = wait.split_once("Waiting for an account").unwrap();
    assert!(!queued.contains(CHECK));
    assert!(wait.contains("Waiting for an account · 00:"));
    assert!(!wait.contains(AWAKE) && wait.contains("Switching accounts · 1 → 2"));
    for s in [
        "\r",
        "\n",
        "no-sleep",
        "checking in",
        "next check",
        "reset",
        "limit",
        SID1,
    ] {
        assert!(!wait.contains(s));
    }
    assert_eq!(l.count(), 0);
}
#[test]
fn queue_keeps_turning_between_account_checks() {
    let l = Lab::new();
    l.status(["five", "weekly", "weekly"]);
    let mut p = Pty::start(
        active(l.cmd(&[]))
            .env("TERM_PROGRAM", "ghostty")
            .env("CODEX_RELAY_WAIT_POLL_SEC", "30"),
    );
    p.until("Wait? [y/N]");
    p.key("y");
    p.until("Waiting for an account · 00:00");
    let probes = l.activity("probes");
    let cycle = p.until("Waiting for an account · 00:02");
    let poses = cycle
        .split("\x1b[?2026l")
        .filter(|s| s.chars().filter(|c| ('⠁'..='⣿').contains(c)).count() > 20)
        .count();
    assert!(poses >= 15, "{poses} distinct updates while waiting");
    assert!(!cycle.contains("Switching") && !cycle.contains(EXIT));
    assert_eq!(l.activity("probes"), probes);
    p.interrupt();
    p.finish(130);
    assert!(l.activity("launches").is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn queue_shows_distinct_reservations_and_updates_when_the_first_window_leaves() {
    let l = Lab::new();
    l.status(["timed", "timed", "weekly"]);
    let reset = (chrono::Local::now() + chrono::Duration::minutes(15)).timestamp();
    let join = || {
        let mut p = Pty::start(active(l.cmd(&[])).env("TEST_RESET_AT", reset.to_string()));
        p.until("Wait? [y/N]");
        p.key("y");
        p
    };
    let check = |p: &mut Pty, account: &str| {
        let frame = p.until(&format!("account {account}"));
        let file = l.locks.join(format!("{}.json", p.process.id()));
        let lease: Value = serde_json::from_str(&read(file)).unwrap();
        assert_eq!(lease["reserved_account"], account);
        assert!(
            frame.contains("Waiting for an account · next reset"),
            "{frame:?}"
        );
    };
    let mut first = join();
    check(&mut first, "1");
    let mut second = join();
    check(&mut second, "2");
    first.interrupt();
    first.finish(130);
    check(&mut second, "1");
    second.interrupt();
    second.finish(130);
    assert_eq!(l.count(), 0);
}
#[test]
fn queue_forecast_respects_pins_and_pending_reservations() {
    let reset = (chrono::Local::now() + chrono::Duration::minutes(15)).timestamp();
    for (earlier, expected) in [
        (
            json!({"queued_at":1,"pinned_account":"2","reserved_account":"2"}),
            "account 1",
        ),
        (json!({"queued_at":1,"pinned_account":"2"}), "account 1"),
        (json!({"queued_at":1}), "Waiting for an account · 00:"),
    ] {
        let l = Lab::new();
        l.status(["timed", "timed", "weekly"]);
        l.lock("", earlier);
        let mut p = Pty::start(active(l.pinned("1", &[])).env("TEST_RESET_AT", reset.to_string()));
        p.until("Wait? [y/N]");
        p.key("y");
        let frame = p.until(expected);
        assert!(frame.contains("Waiting for an account · "));
        p.interrupt();
        p.finish(130);
    }
}
#[test]
fn queued_handoff_shows_a_real_reset_and_resumes_in_the_same_screen() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.status(["ok", "timed", "weekly"]);
    let reset = chrono::Local::now() + chrono::Duration::minutes(15);
    let mut p = Pty::start(
        active(l.cmd(&[]))
            .env("TEST_RESET_AT", reset.timestamp().to_string())
            .env("CODEX_RELAY_WAIT_POLL_SEC", "4"),
    );
    p.until("CLIENT 1");
    let waiting = p.until(" · account 2");
    assert!(
        waiting.contains(&reset.format("%H:%M:%S").to_string()),
        "{waiting}"
    );
    assert!(waiting.contains("Waiting for an account · next reset"));
    p.resize(26, 2);
    p.until("Waiting · 14:");
    p.resize(88, 20);
    p.until("Waiting for an account · next reset");
    l.put("probe-2", "ok");
    let out = p.finish(0);
    assert!(out.contains("Switching accounts · 1 → 2") && out.contains("CLIENT 2"));
    assert_eq!(out.matches(ENTER).count(), out.matches(EXIT).count());
    assert_eq!(l.count(), 0);
}
#[test]
fn long_transfer_shares_the_unused_balance_and_wakes_on_an_earlier_release() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[meta(SID1, &l.web), user(&"x".repeat(228_005)), denial()],
    );
    let reset = chrono::Local::now() + chrono::Duration::minutes(20);
    l.remaining(2, 4, 22, reset.timestamp());
    let busy = l.lock("3", json!({}));
    let mut p = Pty::start(&mut active(l.pinned("1", &[])));
    let frame = p.until("need >5% (5h)");
    assert!(frame.contains("account 2") && frame.contains(&reset.format("%H:%M:%S").to_string()));
    assert!(frame.contains("Waiting for an account · next reset"));
    assert_eq!(l.activity("launches"), ["1"]);
    let lease: Value =
        serde_json::from_str(&read(l.locks.join(format!("{}.json", p.process.id())))).unwrap();
    assert_eq!(lease["reserved_account"], "2");
    assert_eq!(lease["long_history"], true);
    assert_eq!(lease["requested_session_id"], SID1);

    // A manual client can use the balance now. The waiter keeps its place
    // for an eligible account even if its forecast was for a different one.
    l.put("probe-1", "five");
    assert!(
        l.run(&["account", "list"], 0)
            .lines()
            .any(|line| line.trim_start().starts_with('2') && line.contains("READY"))
    );
    l.run_pinned("2", &["quick question"], 0);
    assert_eq!(l.activity("launches"), ["1", "2"]);
    fs::remove_file(busy).unwrap();
    let out = p.finish(0);
    assert!(
        out.contains("Switching accounts · 1 → 3") && !out.contains("Switching accounts · 1 → 2")
    );
    assert_eq!(l.activity("launches"), ["1", "2", "3"]);
    assert_eq!(l.notes().len(), 1);
    assert!(l.argv("3").last().unwrap().contains("part-0020.md"));
    assert_eq!(l.count(), 0);
}

#[test]
fn a_queued_transfer_can_return_to_the_owner_without_leaving_a_snapshot() {
    let l = Lab::new();
    l.shared();
    let source = l.log(1, SID1, "Long", &l.web);
    fs::write(
        source,
        records(&[meta(SID1, &l.web), user(&"q".repeat(180_000))]),
    )
    .unwrap();
    let busy = l.lock("1", json!({}));
    l.remaining(1, 3, 16, 0);
    l.remaining(2, 5, 80, 0);
    l.put("probe-3", "weekly");
    let mut p = Pty::start(&mut active(l.cmd(&["resume", SID1, "extra"])));
    assert!(p.until("Wait? [y/N]").contains("Auto-switch needs >5%"));
    p.key("y");
    p.until("Waiting for an account");
    fs::remove_file(busy).unwrap();
    let out = p.finish(0);
    assert!(!out.contains("Switching"));
    assert_eq!(l.activity("launches"), ["1"]);
    assert_eq!(&l.argv("1")[1..], ["resume", SID1, "extra"]);
    assert!(l.notes().is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn a_long_transfer_rechecks_the_balance_and_cleans_up_on_cancel() {
    for cancel in [false, true] {
        let l = Lab::new();
        l.shared();
        l.emit(
            1,
            SID1,
            &[meta(SID1, &l.web), user(&"q".repeat(180_000)), denial()],
        );
        l.remaining(2, 5, 30, 0);
        l.put("probe-3", "weekly");
        let mut p = Pty::start(active(l.pinned("1", &[])).env("CODEX_RELAY_WAIT_POLL_SEC", "1"));
        p.until("Waiting for an account · need >5% (5h)");
        assert_eq!(l.activity("launches"), ["1"]);
        if cancel {
            p.interrupt();
            p.finish(130);
            assert!(l.notes().is_empty());
        } else {
            let mut source = fs::OpenOptions::new()
                .append(true)
                .open(l.rollout(1, SID1))
                .unwrap();
            writeln!(source, "{}", user("Late correction while waiting")).unwrap();
            l.remaining(2, 80, 30, 0);
            p.finish(0);
            assert_eq!(l.activity("launches"), ["1", "2"]);
            assert_eq!(l.notes().len(), 1);
            assert_eq!(
                read(&l.notes()[0])
                    .matches("Late correction while waiting")
                    .count(),
                1
            );
        }
        assert_eq!(l.count(), 0);
    }
}

#[test]
fn client_left_in_synchronized_output_gets_reset() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.put("interrupt-1", "");
    let out = Pty::start(&mut active(l.cmd(&[]))).finish(0);
    assert!(out.contains("\x1b[?2026l") && out.contains("\x1b[?1049l\x1b[?25h"));
    assert!(out.contains("CLIENT 2"));
}
#[test]
fn interrupted_probe_closes_hud_and_leaves_no_lease() {
    let l = Lab::new();
    l.status(["slow"; 3]);
    let mut p = Pty::start(&mut active(l.cmd(&[])));
    p.until(CHECK);
    p.interrupt();
    let out = p.finish(130);
    assert!(out.rsplit_once(EXIT).unwrap().1.contains("Cancelled"));
    assert_eq!(l.count(), 0);
}
#[test]
fn errors_appear_after_terminal_is_restored() {
    let l = Lab::new();
    l.status(["guest", "api", "missing"]);
    let out = Pty::start(active(l.cmd(&[])).env("PROBE_DELAY", "0.3")).finish(1);
    let err = out.rsplit_once(EXIT).unwrap().1;
    assert!(err.contains("No verified usage data") && !err.contains(CHECK));
}
#[test]
fn no_alt_screen_is_a_single_inline_status() {
    let l = Lab::new();
    let out = Pty::start(
        l.cmd(&["--no-alt-screen"])
            .env("PROBE_DELAY", "0.35")
            .env("INLINE_CLIENT", "yes"),
    )
    .finish(0);
    let before = out.split_once("CLIENT").unwrap().0;
    assert!(before.contains(CHECK) && before.contains("\r\x1b[2K"));
    assert!(!before.contains(AWAKE) && !before.contains("\x1b[H") && !before.contains(ENTER));
}
#[test]
fn no_sleep_off_never_shows_the_active_label() {
    let l = Lab::new();
    let out = Pty::start(l.cmd(&[]).env("PROBE_DELAY", "0.36")).finish(0);
    assert!(out.contains(CHECK) && !out.contains(AWAKE));
}
#[test]
fn queue_consent_is_erased_and_cancellation_releases_the_slot() {
    let l = Lab::new();
    for id in ["1", "2", "3"] {
        l.lock(id, json!({}));
    }
    let mut p = Pty::start(&mut active(l.cmd(&[])));
    p.until("Wait? [y/N]");
    p.key("Y");
    p.until("Waiting for an account · 00:");
    assert_eq!(l.count(), 4);
    p.interrupt();
    let text = p.finish(130);
    assert!(text.contains("\r\x1b[2K") && !text.contains("Waiting #"));
    assert_eq!(l.count(), 3);
}
#[test]
fn decline_wait_does_not_launch_another_profile() {
    let l = Lab::new();
    l.lock("2", json!({}));
    let mut p = Pty::start(&mut active(l.pinned("2", &[])));
    p.until("Account 2 unavailable. Wait? [y/N]");
    p.key("\r");
    p.finish(1);
    assert!(l.activity("launches").is_empty() && l.activity("probes").is_empty());
}
#[test]
fn account_tabs_show_emails_only_on_request() {
    let l = Lab::new();
    l.status(["ok", "error", "weekly"]);
    l.lock("2", json!({}));
    let mut p = Pty::start(&mut l.cmd(&["account", "list"]));
    let first = p.until("Limits unavailable for 2");
    assert!(
        first.contains("[Limits]") && first.contains("WEEK LEFT") && !first.contains("@example")
    );
    p.key("\t");
    p.until("test2@example.org");
    p.key("\x1b[B");
    p.until(">  2");
    p.key("\r");
    p.until("Could not fetch rate limits.");
    p.key("\x1b");
    p.until("[Accounts]");
    p.key("w");
    p.until("RESET AT");
    p.resize(47, 12);
    p.until("w timers");
    p.key("q");
    p.finish(0);
    assert_eq!(l.activity("probes").len(), 3);
}
#[test]
fn accounts_can_be_closed_while_a_probe_is_blocked() {
    let l = Lab::new();
    l.status(["slow"; 3]);
    let mut p = Pty::start(&mut l.cmd(&["account", "list"]));
    p.until("CHECKING");
    p.key("\t");
    p.until("[Accounts]");
    p.key("q");
    p.finish(0);
    assert!(!l.base.join(".relay-cache/profiles.json").exists());
}
#[test]
fn account_refresh_does_not_move_selection() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["account", "list"]).env("PROBE_DELAY", "0.2"));
    p.until("Next → 1");
    p.key("j");
    p.until(">  2");
    l.status(["ok", "ok", "weekly"]);
    p.key("r");
    p.until("Checking accounts");
    let result = p.until("Next → 1");
    assert!(result.contains(">  2") && result.contains("WEEK LIMIT"));
    p.key("q");
    p.finish(0);
    assert_eq!(l.activity("probes").len(), 6);
}
#[test]
fn local_occupancy_changes_without_extra_network_requests() {
    let l = Lab::new();
    let mut p = Pty::start(&mut l.cmd(&["account", "list"]));
    p.until("Next → 1");
    l.lock("1", json!({}));
    let active = p.until("BUSY");
    assert!(active.contains("Next → 2"));
    p.key("q");
    p.finish(0);
    assert_eq!(l.activity("probes").len(), 3);
}
#[test]
fn picker_handles_unicode_search() {
    let l = Lab::new();
    l.log(1, SID1, "Первая серия", &l.web);
    l.log(2, SID2, "Вторая серия", &l.web);
    let mut p = Pty::start(&mut l.cmd(&["resume"]));
    p.until("1/2");
    p.key("/ВТОрая\r");
    p.until("1/1");
    p.key("\r");
    p.finish(0);
    assert_eq!(l.argv("2")[2], SID2);
}
#[test]
fn picker_resize_quit_needs_no_network() {
    let l = Lab::new();
    l.log(1, SID1, "One", &l.web);
    l.log(2, SID2, "Two", &l.web);
    let mut p = Pty::start(&mut l.pinned("2", &["resume"]));
    let frame = p.until("1/1");
    assert!(!frame.contains("One"));
    p.resize(38, 10);
    p.until("Resume");
    p.key("q");
    p.finish(0);
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}
#[test]
fn picker_includes_exec_only_when_requested_even_with_all_projects() {
    let l = Lab::new();
    l.log(1, SID1, "Interactive", &l.web);
    let job = l.log(2, SID2, "Batch job", &l.web);
    let mut header = meta(SID2, &l.web);
    header["payload"]["source"] = json!("exec");
    fs::write(job, records(&[header, user("Build")])).unwrap();
    let mut picker = Pty::start(&mut l.cmd(&["resume", "--all"]));
    picker.until("1/1");
    picker.key("q");
    let output = picker.finish(0);
    assert!(output.contains("Interactive") && !output.contains("Batch job"));
    let mut picker = Pty::start(&mut l.cmd(&["resume", "--all", "--include-non-interactive"]));
    picker.until("1/2");
    picker.key("/Batch job\r");
    picker.until("1/1");
    picker.key("\r");
    picker.finish(0);
    assert_eq!(&l.argv("2")[1..], ["resume", SID2]);
}
#[test]
fn open_rows_are_visible_but_cannot_be_selected() {
    let l = Lab::new();
    l.log(1, SID1, "One", &l.web);
    l.lock("1", json!({"session_id":SID1}));
    let mut p = Pty::start(&mut l.cmd(&["resume"]));
    p.until("OPEN");
    p.key("\r");
    p.until("Already open");
    p.key("q");
    p.finish(0);
    assert!(l.activity("probes").is_empty());
}
#[test]
fn parent_folder_picker_finds_projects_and_restores_the_saved_subdirectory() {
    let l = Lab::new();
    let projects = l.home.join("Projects");
    let nested = projects.join("amanita/kit");
    fs::create_dir_all(&nested).unwrap();
    l.log(1, SID1, "Build", &l.web);
    l.log(2, SID2, "Build", &nested);
    l.log(3, SID3, "Outside", &l.home);
    let mut p = Pty::start(l.cmd(&["resume"]).current_dir(&projects));
    let frame = p.until("q quit");
    assert!(frame.contains("amanita  ·  Build") && frame.contains("website  ·  Build"));
    assert!(!frame.contains("Outside"));
    p.key("/AMANITA\r");
    p.until("1/1");
    p.key("\r");
    p.finish(0);
    assert_eq!(l.argv("2"), [nested.to_str().unwrap(), "resume", SID2]);
}

#[test]
fn missing_projects_are_marked_and_stay_in_the_picker_until_the_folder_returns() {
    let l = Lab::new();
    let projects = l.home.join("Projects");
    let old = projects.join("flow");
    let log = l.log(1, SID1, "Original", &old);
    let before = read(&log);
    let mut p = Pty::start(l.cmd(&["resume"]).current_dir(&projects));
    let frame = p.until("q quit");
    assert!(frame.contains("MISSING  flow  ·  Original"));
    p.key("\r");
    p.until("Folder unavailable");
    assert!(!old.exists() && l.activity("probes").is_empty() && l.activity("launches").is_empty());
    assert_eq!(read(&log), before);
    fs::create_dir(&old).unwrap();
    p.key("r");
    let frame = p.until("q quit");
    assert!(!frame.contains("MISSING"));
    p.key("\r");
    p.finish(0);
    assert_eq!(l.argv("1"), [old.to_str().unwrap(), "resume", SID1]);
}

#[test]
fn all_projects_picker_opens_the_saved_directory() {
    let l = Lab::new();
    let service = l.web.with_file_name("service");
    l.log(1, SID1, "One", &service);
    let mut p = Pty::start(&mut l.cmd(&["resume", "--all"]));
    p.until("service  ·  One");
    p.key("\r");
    p.finish(0);
    assert_eq!(l.argv("1"), [service.to_str().unwrap(), "resume", SID1]);
}
#[test]
fn preview_never_reads_settings_or_starts_the_client() {
    let l = Lab::new();
    l.put(SETTINGS, "invalid");
    let mut p = Pty::start(l.cmd(&["demo", "queue"]).env("TERM", "xterm-ghostty"));
    let first = p.until(CHECK);
    assert!(first.contains("\x1b[22;0t") && first.contains("codex-relay · web"));
    p.until("Waiting for an account · next reset");
    p.until("Switching accounts · 2 → 3");
    let out = p.finish(0);
    assert_default_background(&out);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert_eq!(out.matches(EXIT).count(), 1);
    assert!(out.ends_with("\x1b[23;0t") && !out.contains("no-sleep"));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn resizing_the_preview_preserves_the_transition_and_restores_the_title() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["demo"]).env("TERM_PROGRAM", "ghostty"));
    let check = p.until(CHECK);
    assert!(check.contains("\x1b[22;0t") && check.contains("codex-relay · web"));
    let switched = p.until("Switching accounts · 2 → 3");
    assert!(switched.contains("codex-relay · 2 → 3 · web\x07"));
    p.resize(12, 2);
    let small = p.until("\x1b[2;4H2 → 3");
    assert!(!small.contains("no-sleep") && !small.contains('…'));
    p.resize(1, 1);
    p.until("\x1b[H\x1b[2J");
    p.resize(88, 20);
    p.until("Switching accounts · 2 → 3");
    let out = p.finish(0);
    assert_default_background(&out);
    assert!(out.matches(CLEAN).count() >= 4);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert_eq!(out.matches(EXIT).count(), 1);
    assert!(out.ends_with("\x1b[23;0t"));
    assert!(!out.contains("Waiting") && !out.contains(['\r', '\n']));
}

#[test]
fn cancelling_the_preview_restores_the_title_and_cursor() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["demo"]).env("TERM", "xterm-ghostty"));
    p.until(CHECK);
    p.interrupt();
    let out = p.finish(130);
    assert_eq!(out.matches("\x1b[22;0t").count(), 1);
    assert_eq!(out.matches("\x1b[23;0t").count(), 1);
    assert!(out.contains("\x1b[?1049l\x1b[23;0t"));
    assert_eq!(
        out.matches("\x1b[?2026h").count(),
        out.matches("\x1b[?2026l").count()
    );
}

#[test]
fn picker_reads_legacy_names_and_preserves_original_titles_and_logs() {
    let l = Lab::new();
    let a = l.log(1, SID1, "Старый заголовок", &l.web);
    let b = l.log(2, SID2, "Continue session", &l.web);
    fs::write(
        &b,
        records(&[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
        ]),
    )
    .unwrap();
    let before = (read(&a), read(&b));
    let labels = l.base.join(".relay-titles");
    fs::create_dir(&labels).unwrap();
    let label = labels.join(format!("{SID1}.json"));
    let saved = r#"{"name":"Night Pilot"}"#;
    fs::write(&label, saved).unwrap();
    let mut p = Pty::start(&mut l.cmd(&["resume"]));
    let frame = p.until("q quit");
    assert!(!frame.contains("rename"));
    assert!(frame.contains("Night Pilot #1") && frame.contains("Night Pilot #2"));
    assert!(frame.contains("Accounts  1 → 2"));
    p.key("/СТАРЫЙ\r");
    p.until("Search  СТАРЫЙ\r");
    p.key("q");
    p.finish(0);
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
    let mut p = Pty::start(&mut l.pinned("2", &["resume"]));
    let only = p.until("Night Pilot #2");
    assert!(only.contains("Chat 2 of 2") && !only.contains("Night Pilot #1"));
    p.key("q");
    p.finish(0);
    assert_eq!(read(label), saved);
    assert_eq!((read(a), read(b)), before);
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn picker_ignores_the_retired_rename_key_and_narrow_panes_keep_the_number() {
    let l = Lab::new();
    l.log(
        1,
        SID1,
        "A particularly long series name with an extra subtitle",
        &l.web,
    );
    let mut p = Pty::start(&mut l.cmd(&["resume"]));
    p.until("q quit");
    p.key("n");
    p.resize(38, 10);
    let frame = p.until("Resume");
    assert!(frame.contains("… #1") && !frame.contains("n name") && !frame.contains("Name  "));
    p.key("q");
    p.finish(0);
    assert!(!l.base.join(".relay-titles").exists());
}

#[test]
fn picker_search_by_number_and_id_excludes_other_parts_and_old_title_references() {
    let l = Lab::new();
    l.log(1, SID1, "Night Pilot #1", &l.web);
    let b = l.log(2, SID2, &format!("Continue session {SID1}"), &l.web);
    fs::write(
        b,
        records(&[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
        ]),
    )
    .unwrap();
    for q in ["Night Pilot #1", "11111111"] {
        let mut p = Pty::start(&mut l.cmd(&["resume"]));
        p.until("1/2");
        p.key(&format!("/{q}\r"));
        p.until("1/1");
        p.key("\r");
        p.finish(0);
        assert_eq!(l.argv("1")[2], SID1);
    }
}

#[test]
fn transferred_resume_uses_the_actual_route_and_returns_the_title_before_start() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Night Train", &l.web);
    let out = Pty::start(
        active(l.pinned("2", &["resume", SID1]))
            .env("PROBE_DELAY", "0.45")
            .env("TERM", "xterm-ghostty"),
    )
    .finish(0);
    let (before, after) = out.split_once("CLIENT 2").unwrap();
    let (checking, transition) = before.split_once("Switching accounts · 1 → 2").unwrap();
    assert!(checking.contains(CHECK));
    assert!(checking.contains("codex-relay · 1 → 2 · website\x07"));
    assert!(!transition.contains(CHECK) && !before.contains("selected"));
    assert!(transition.contains("\x1b[23;0t"));
    assert!(!after.contains("Switching") && !after.contains("\x1b]0;"));
    assert!(!out.contains("\x1b[38;"));
}

#[test]
fn ghostty_launch_keeps_power_in_the_background_and_hands_off_a_blank_frame() {
    let l = power::setup();
    l.settings(json!({"auto_no_sleep":true,"cmd_v_images":true}));
    l.status(["weekly", "ok", "weekly"]);
    let out = Pty::start(
        power::command(&l, &[])
            .env("TERM", "xterm-ghostty")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let sgr = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    let visible = sgr.replace_all(&out, "");
    let (before, after) = visible.split_once("CLIENT 2").unwrap();
    let (opening, checking) = before.split_once(CHECK).unwrap();
    assert!(opening.starts_with("\x1b[22;0t\x1b[?1049h\x1b[?25l"));
    let (progress, selected) = checking.split_once("Account 2 selected").unwrap();
    assert!(progress.contains("codex-relay · website\x07"));
    assert!(selected.contains("codex-relay · 2 · website\x07"));
    assert!(out.contains("\x1b[38;2;255;255;255m"));
    assert_default_background(&out);
    assert!(!out.contains("no-sleep") && !out.contains('☾'));
    assert!(!selected.contains(CHECK) && !before.contains("Switching"));
    let dark = selected.rsplit_once("\x1b]0;codex-relay\x07").unwrap().1;
    assert!(!dark.chars().any(|c| ('⠁'..='⣿').contains(&c)));
    assert!(dark.contains("\x1b[2K") && !dark.contains("selected"));
    assert!(dark.contains("\x1b[?2026h\x1b[?25h\x1b[?1049l\x1b[23;0t\x1b[?1049h"));
    assert_eq!(before.matches("\x1b[H").count(), 2); // Relay then the client
    assert!(!after.contains("\x1b]0;") && !after.contains("selected"));
    assert!(after.ends_with("\x1b[?2026l"));
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn failed_power_request_is_reported_without_claiming_success() {
    let l = power::setup();
    l.put("fail-1", "");
    let out = Pty::start(power::command(&l, &[]).env("TERM_PROGRAM", "ghostty")).finish(0);
    assert!(out.contains("Could not set sleep protection: Closed-lid mode is off."));
    assert!(!out.contains(AWAKE));
    assert!(out.contains("Account 1 selected") && out.contains("CLIENT 1"));
    assert!(l.activity("transitions").is_empty());
}

#[test]
fn a_regular_truecolor_terminal_gets_the_same_disk_without_special_fonts() {
    let l = Lab::new();
    let out = Pty::start(
        l.cmd(&["demo"])
            .env("COLORTERM", "truecolor")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let (check, switch) = out.split_once("codex-relay · 2 → 3 · web").unwrap();
    for phase in [check, switch] {
        assert!(phase.contains("\x1b[38;2;"));
        assert_default_background(phase);
        assert!(phase.chars().filter(|c| ('⠁'..='⣿').contains(c)).count() > 100);
        assert!(
            !phase
                .chars()
                .any(|c| ('\u{e900}'..='\u{ea87}').contains(&c))
        );
    }
    let text = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(&out, "");
    assert!(text.contains("Switching accounts · 2 → 3"));
    assert_eq!(text.matches(ENTER).count(), 1);
    assert_eq!(text.matches(EXIT).count(), 1);
    assert!(out.ends_with("\x1b[23;0t"));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn indexed_terminal_uses_grayscale_and_balances_synchronized_updates() {
    let l = Lab::new();
    let out = Pty::start(l.cmd(&[]).env_remove("NO_COLOR")).finish(0);
    assert!(out.contains("\x1b[38;5;"));
    assert_default_background(&out);
    assert!(!out.contains("\x1b[38;2;") && !out.contains(AWAKE));
    assert_eq!(
        out.matches("\x1b[?2026h").count(),
        out.matches("\x1b[?2026l").count()
    );
    assert_eq!(out.matches("\x1b[22;0t").count(), 1);
    assert_eq!(out.matches("\x1b[23;0t").count(), 1);
}

#[test]
fn multiplexers_and_inline_clients_skip_the_intro() {
    let l = Lab::new();
    for cmd in [
        active(l.cmd(&[])).env("TMUX", "1"),
        active(l.cmd(&[])).env("STY", "1"),
        active(l.cmd(&[])).env("TERM", "screen-256color"),
        &mut active(l.cmd(&["--no-alt-screen"])),
    ] {
        let out = Pty::start(cmd.env("TERM_PROGRAM", "ghostty")).finish(0);
        assert!(out.contains("CLIENT 1"));
        assert!(
            !out.contains("selected") && !out.contains("\x1b[?2026h") && !out.contains("\x1b]0;")
        );
    }
}

#[test]
fn braille_motion_still_works_without_color() {
    let l = Lab::new();
    let out = Pty::start(active(l.cmd(&[])).env("TERM", "xterm-ghostty")).finish(0);
    let visible = out.split_once("CLIENT 1").unwrap().0;
    let (_, selected) = visible.split_once("Account 1 selected").unwrap();
    assert!(selected.chars().filter(|c| ('⠁'..='⣿').contains(c)).count() > 100);
    assert!(!visible.contains("\x1b[38;") && !visible.contains("\x1b[48;"));
    assert_default_background(visible);
    assert!(!visible.contains(AWAKE));
}

#[test]
fn a_pinned_account_is_selected_once_without_a_power_label() {
    let l = Lab::new();
    let out = Pty::start(l.pinned("3", &[]).env("TERM", "xterm-ghostty")).finish(0);
    assert!(!out.contains("no-sleep") && !out.contains('☾'));
    assert!(out.contains("Account 3 selected") && out.contains("codex-relay · 3 · website\x07"));
    assert!(out.find(CHECK).unwrap() < out.find("Account 3 selected").unwrap());
    assert_eq!(out.matches("Account 3 selected").count(), 1);
}

#[test]
fn start_preview_is_offline_and_cancellable_with_no_system_changes() {
    let l = power::setup();
    l.put(SETTINGS, "invalid");
    let mut p = Pty::start(&mut power::simulated(&l, l.cmd(&["demo", "start"])));
    p.until(CHECK);
    p.until("Account 12 selected");
    p.interrupt();
    let out = p.finish(130);
    assert_default_background(&out);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert_eq!(out.matches(EXIT).count(), 1);
    assert_eq!(
        out.matches("\x1b[22;0t").count(),
        out.matches("\x1b[23;0t").count()
    );
    assert_eq!(
        out.matches("\x1b[?2026h").count(),
        out.matches("\x1b[?2026l").count()
    );
    for f in ["probes", "launches", "transitions"] {
        assert!(l.activity(f).is_empty());
    }
}

#[test]
fn cancel_during_selection_restores_power_before_the_client_starts() {
    let l = power::setup();
    let mut p = Pty::start(power::command(&l, &[]).env("TERM_PROGRAM", "ghostty"));
    p.until("Account 1 selected");
    p.interrupt();
    let out = p.finish(130);
    assert!(out.contains(EXIT));
    assert_eq!(
        out.matches("\x1b[?2026h").count(),
        out.matches("\x1b[?2026l").count()
    );
    assert_eq!(l.count(), 0);
    assert!(l.activity("launches").is_empty());
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}

#[test]
fn animated_handoff_uses_the_grace_and_does_not_repaint_the_client() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    let out = Pty::start(
        active(l.cmd(&[]))
            .env("TERM_PROGRAM", "ghostty")
            .env_remove("NO_COLOR")
            .env("CODEX_RELAY_GRACE_SEC", "2"),
    )
    .finish(0);
    let (_, handoff) = out.split_once("CLIENT 1").unwrap();
    let (screen, after) = handoff.split_once("CLIENT 2").unwrap();
    assert!(screen.contains("\x1b[38;2;"));
    assert_default_background(screen);
    let plain = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(screen, "");
    let (check, switching) = plain.split_once("Switching accounts · 1 → 2").unwrap();
    assert!(check.contains(CHECK) && !switching.contains(CHECK));
    assert!(switching.contains("Switching accounts · 1 → 2"));
    assert!(!screen.contains(AWAKE));
    assert!(screen.contains("codex-relay · 1 → 2 · web"));
    assert!(switching.contains("\x1b[23;0t"));
    assert!(
        !after.contains("Switching") && !after.contains("\x1b[38;2;") && !after.contains("\x1b]0;")
    );
    assert_eq!(out.matches(ENTER).count(), out.matches(EXIT).count());
}

#[test]
fn long_probe_keeps_the_actual_switch_in_place() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    let mut p = Pty::start(
        active(l.cmd(&[]))
            .env("TERM", "xterm-ghostty")
            .env("PROBE_DELAY", "0.93")
            .env("CODEX_RELAY_GRACE_SEC", "0.35"),
    );
    p.until("CLIENT 1");
    let before = p.until("Switching accounts · 1 → 2");
    assert!(before.contains(CHECK));
    let result = Instant::now();
    let after = p.until("CLIENT 2");
    assert!(result.elapsed() >= Duration::from_millis(550));
    assert!(!after.contains(CHECK) && after.contains("codex-relay · 1 → 2"));
    assert!(after.contains("\x1b[23;0t"));
    p.finish(0);
}

#[test]
fn rejected_destination_is_the_next_source_for_the_transition() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.emit(2, SID2, &[meta(SID2, &l.web), denial()]);
    let out = Pty::start(active(l.cmd(&[])).env("CODEX_RELAY_GRACE_SEC", "1.6")).finish(0);
    assert!(out.contains("codex-relay · 1 → 2 · web") && out.contains("codex-relay · 2 → 3 · web"));
    assert!(!out.contains("codex-relay · 1 → 3 · web"));
    assert!(l.argv("3").last().unwrap().contains(SID1));
}

#[test]
fn interrupting_the_command_wait_releases_the_profile_and_restores_the_terminal() {
    let l = drain::setup();
    l.put("interrupt-1", "");
    let mut p = Pty::start(&mut active(l.pinned("1", &[])));
    let frame = p.until("waiting for commands");
    assert!(frame.contains("\x1b]0;codex-relay · 1 · limit · 5:00 max · waiting for commands"));
    assert!(!frame.contains("private-"));
    assert_eq!(l.count(), 1);
    p.interrupt();
    p.finish(130);
    assert_eq!(l.count(), 0);
    assert!(l.notes().is_empty());
    assert_eq!(l.activity("launches"), ["1"]);
}

#[test]
fn unconfirmed_scripts_show_the_short_countdown_and_release_on_collection() {
    let l = drain::scripts(false);
    let mut p = Pty::start(&mut active(l.pinned("1", &[])));
    let frame = p.until("awaiting confirmation");
    assert!(frame.contains("\x1b]0;codex-relay · 1 · limit · 0:30 max · awaiting confirmation"));
    assert!(!frame.contains("private-"));
    drain::collect_scripts(&l);
    p.finish(0);
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert!(!read(&l.notes()[0]).contains("без подтверждённого завершения"));
    assert_eq!(l.count(), 0);
}

#[test]
fn finishing_a_process_updates_the_reason_in_the_title_only() {
    let l = drain::scripts(true);
    let mut p = Pty::start(&mut active(l.pinned("1", &[])));
    p.until("waiting for commands");
    drain::append(&l, drain::end("83921", false));
    let changed = p.until("awaiting confirmation");
    assert!(changed.contains("limit · 0:") && !changed.contains("private-"));
    assert!(!changed.contains(ENTER) && !changed.contains(EXIT));
    drain::collect_scripts(&l);
    p.finish(0);
    let note = read(&l.notes()[0]);
    assert!(note.contains("с ошибкой — 1"));
    assert!(!note.contains("без подтверждённого завершения"));
}

#[test]
fn changing_turns_or_threads_during_the_wait_keeps_the_live_client() {
    for another_thread in [false, true] {
        let l = drain::setup();
        let mut p = Pty::start(active(l.pinned("1", &[])).env("HOLD", "yes"));
        p.until("waiting for commands");
        if another_thread {
            l.log(1, SID2, "Other", &l.web);
        } else {
            drain::append(&l, user("New turn"));
        }
        p.until("\x1b[23;0t");
        assert_eq!(l.count(), 1);
        assert!(l.notes().is_empty());
        l.put("release", "");
        p.finish(0);
        assert_eq!(l.count(), 0);
        assert_eq!(l.activity("launches"), ["1"]);
    }
}
