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
const CHECK: &str = "checking accounts";
const AWAKE: &str = "no-sleep active";
const GREEN: &str = "\x1b[38;2;158;206;106mno-sleep active\x1b[0m";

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
                "Expected {needle:?}, got {frame:?}"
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
                "hung client: {:?}",
                String::from_utf8_lossy(&self.bytes)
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
fn active(l: &Lab, args: &[&str]) -> Command {
    let mut cmd = l.cmd(args);
    cmd.env("CODEX_NOSLEEP_FAKE_STATE", "1")
        .env("CODEX_HUD_FONT", "0");
    cmd
}

#[test]
fn interrupting_archive_confirmation_needs_no_extra_keystroke() {
    let l = Lab::new();
    let mut p = Pty::start(&mut l.cmd(&["acc", "rm", "2"]));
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
    let mut p = Pty::start(l.cmd(&["acc", "add", "work"]).env("LOGIN_MODE", "hold"));
    p.until("Press Ctrl+C to cancel");
    p.interrupt();
    p.finish(130);
    assert_eq!(l.count(), 0);
    assert!(!l.base.join("work").exists());
    l.run(&["acc", "add", "work"], 0);
}
#[test]
fn every_switch_uses_a_single_temporary_screen() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.limited(2, SID2);
    let out = Pty::start(active(&l, &["web"]).env("PROBE_DELAY", "0.36")).finish(0);
    for value in [
        AWAKE,
        CHECK,
        "switching  1 → 2",
        "switching  2 → 3",
        "codex · 3 · web",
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
        "\x1b[?2026l",
    ] {
        assert!(!out.contains(hidden), "{out:?}");
    }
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
    let mut p = Pty::start(active(&l, &[]).env("CODEX_RELAY_WAIT_POLL_SEC", "1"));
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
    let (before, queued) = wait.split_once("in queue").unwrap();
    assert!(before.contains(CHECK) && !queued.contains(CHECK));
    assert!(wait.contains("in queue · waiting for a free account"));
    assert!(wait.contains(AWAKE) && wait.contains("switching  1 → 2"));
    for s in [
        "\r",
        "\n",
        "Waiting",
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
fn rio_queue_turns_the_hourglass_between_account_checks() {
    let l = Lab::new();
    l.status(["five", "weekly", "weekly"]);
    let mut p = Pty::start(
        active(&l, &[])
            .env("TERM_PROGRAM", "rio")
            .env("CODEX_HUD_FONT", "motion")
            .env("CODEX_RELAY_WAIT_POLL_SEC", "30"),
    );
    p.until("Wait? [y/N]");
    p.key("y");
    p.until("in queue");
    let probes = l.activity("probes");
    // The first turn spans poses 16..48. The next pour starts at U+E940.
    let turn = p.until("\u{e940}");
    let poses: std::collections::HashSet<_> = turn
        .chars()
        .filter(|c| ('\u{e920}'..='\u{e93f}').contains(c))
        .collect();
    assert!(poses.len() >= 24, "queue turn poses: {poses:?}");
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
        let mut p = Pty::start(active(&l, &[]).env("TEST_RESET_AT", reset.to_string()));
        p.until("Wait? [y/N]");
        p.key("y");
        p
    };
    let check = |p: &mut Pty, account: &str| {
        let frame = p.until(&format!("account {account}"));
        let file = l.locks.join(format!("{}.json", p.process.id()));
        let lease: Value = serde_json::from_str(&read(file)).unwrap();
        assert_eq!(lease["reserved_account"], account);
        assert!(frame.contains("in queue · next reset"), "{frame:?}");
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
        (json!({"queued_at":1}), "waiting for a free account"),
    ] {
        let l = Lab::new();
        l.status(["timed", "timed", "weekly"]);
        l.lock("", earlier);
        let mut p = Pty::start(active(&l, &["1"]).env("TEST_RESET_AT", reset.to_string()));
        p.until("Wait? [y/N]");
        p.key("y");
        let frame = p.until("in queue · ");
        assert!(frame.contains(expected), "{frame:?}");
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
        active(&l, &[])
            .env("TEST_RESET_AT", reset.timestamp().to_string())
            .env("CODEX_RELAY_WAIT_POLL_SEC", "4"),
    );
    p.until("CLIENT 1");
    let waiting = p.until("in queue · next reset");
    assert!(
        waiting.contains(&reset.format("%H:%M:%S").to_string()),
        "{waiting}"
    );
    assert!(waiting.contains("account 2"));
    p.resize(26, 2);
    p.until("in queue · 14:");
    p.resize(88, 20);
    p.until("in queue · next reset");
    l.put("probe-2", "ok");
    let out = p.finish(0);
    assert!(out.contains("switching  1 → 2") && out.contains("CLIENT 2"));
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
    let mut p = Pty::start(&mut active(&l, &["1"]));
    let frame = p.until("in queue · next reset");
    assert!(frame.contains("account 2") && frame.contains(&reset.format("%H:%M:%S").to_string()));
    assert!(frame.contains("need >5% (5h)"));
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
        l.run(&["acc", "ls"], 0)
            .lines()
            .any(|line| line.trim_start().starts_with('2') && line.contains("READY"))
    );
    l.run(&["2", "quick question"], 0);
    assert_eq!(l.activity("launches"), ["1", "2"]);
    fs::remove_file(busy).unwrap();
    let out = p.finish(0);
    assert!(out.contains("switching  1 → 3") && !out.contains("switching  1 → 2"));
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
    let mut p = Pty::start(&mut active(&l, &["resume", SID1, "extra"]));
    assert!(p.until("Wait? [y/N]").contains("Auto-switch needs >5%"));
    p.key("y");
    p.until("in queue");
    fs::remove_file(busy).unwrap();
    let out = p.finish(0);
    assert!(!out.contains("switching"));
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
        let mut p = Pty::start(active(&l, &["1"]).env("CODEX_RELAY_WAIT_POLL_SEC", "1"));
        p.until("in queue · waiting for >5% left (5h)");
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
    let out = Pty::start(&mut active(&l, &[])).finish(0);
    assert!(out.contains("\x1b[?2026l") && out.contains("\x1b[?1049l\x1b[?25h"));
    assert!(out.contains("CLIENT 2"));
}
#[test]
fn interrupted_probe_closes_hud_and_leaves_no_lease() {
    let l = Lab::new();
    l.status(["slow"; 3]);
    let mut p = Pty::start(&mut active(&l, &[]));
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
    let out = Pty::start(active(&l, &[]).env("PROBE_DELAY", "0.3")).finish(1);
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
    let mut p = Pty::start(&mut active(&l, &[]));
    p.until("Wait? [y/N]");
    p.key("Y");
    p.until(CHECK);
    p.until("in queue · waiting for a free account");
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
    let mut p = Pty::start(&mut active(&l, &["2"]));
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
    let mut p = Pty::start(&mut l.cmd(&["acc", "ls"]));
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
    let mut p = Pty::start(&mut l.cmd(&["acc", "ls"]));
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
    let mut p = Pty::start(l.cmd(&["acc", "ls"]).env("PROBE_DELAY", "0.2"));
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
    let mut p = Pty::start(&mut l.cmd(&["acc", "ls"]));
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
    let mut p = Pty::start(&mut l.cmd(&["web", "resume"]));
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
    let mut p = Pty::start(&mut l.cmd(&["2", "web", "resume"]));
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
fn all_projects_picker_opens_the_saved_directory() {
    let l = Lab::new();
    let service = l.web.with_file_name("service");
    l.log(1, SID1, "One", &service);
    let mut p = Pty::start(&mut l.cmd(&["web", "resume", "--all"]));
    p.until("api  ·  One");
    p.key("\r");
    p.finish(0);
    assert_eq!(l.argv("1"), [service.to_str().unwrap(), "resume", SID1]);
}
#[test]
fn preview_never_reads_settings_or_starts_the_client() {
    let l = Lab::new();
    l.put(SETTINGS, "invalid");
    let mut p = Pty::start(
        l.cmd(&["--demo", "queue"])
            .env_remove("NO_COLOR")
            .env_remove("COLORTERM")
            .env("CODEX_HUD_FONT", "1"),
    );
    let first = p.until(CHECK);
    assert!(first.contains("\x1b[32m\u{e900}") && first.contains("\x1b[33m\u{e910}"));
    p.until("in queue · next reset");
    p.until("switching  2 → 3");
    let out = p.finish(0);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert!(!out.contains("\x1b[22;0t") && !out.contains("codex · 2 · web"));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn kitty_preview_follows_the_switch_and_restores_the_title() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["--demo"]).env("TERM", "xterm-kitty"));
    let check = p.until(CHECK);
    assert!(check.contains("\x1b[22;0t\x1b]0;codex · 2 · web\x07"));
    let switched = p.until("switching  2 → 3");
    assert!(!switched.contains("\x1b]0;codex · 2 → 3 · web\x07"));
    p.resize(12, 2);
    let small = p.until("2 → 3");
    assert!(small.contains("no-sleep") && !small.contains('…'));
    p.resize(1, 1);
    p.until("\x1b[H\x1b[K\x1b[J");
    p.resize(88, 20);
    p.until("switching  2 → 3");
    let out = p.finish(0);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert_eq!(out.matches(EXIT).count(), 1);
    assert!(out.ends_with("\x1b[23;0t"));
    assert!(out.contains("\x1b]0;codex · 3 · web\x07") && !out.contains("in queue"));
    assert!(!out.contains(['\r', '\n']));
}

#[test]
fn cancelling_the_kitty_preview_restores_the_title_and_cursor() {
    let l = Lab::new();
    let mut p = Pty::start(l.cmd(&["--demo"]).env("TERM", "xterm-kitty"));
    p.until(CHECK);
    p.interrupt();
    let out = p.finish(130);
    assert_eq!(out.matches("\x1b[22;0t").count(), 1);
    assert_eq!(out.matches("\x1b[23;0t").count(), 1);
    assert!(out.contains("\x1b[?1049l\x1b[23;0t"));
}

#[test]
fn picker_renames_whole_chain_locally_preserving_previous_search_and_original_logs() {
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
    let mut p = Pty::start(&mut l.cmd(&["web", "resume"]));
    p.until("n rename");
    p.key("n");
    p.until("Name entire chain");
    p.key("Night Pilot\r");
    let frame = p.until("Chain name updated");
    assert!(frame.contains("Night Pilot #1") && frame.contains("Night Pilot #2"));
    assert!(frame.contains("Accounts  1 → 2"));
    p.key("/СТАРЫЙ\r");
    p.until("Search  СТАРЫЙ\r");
    p.key("q");
    p.finish(0);
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
    let mut p = Pty::start(&mut l.cmd(&["2", "resume"]));
    let only = p.until("Night Pilot #2");
    assert!(only.contains("Chat 2 of 2") && !only.contains("Night Pilot #1"));
    p.key("n");
    p.until("restore original");
    p.key("\r");
    let frame = p.until("Chain name updated");
    assert!(frame.contains("Старый заголовок #2"));
    p.key("q");
    p.finish(0);
    assert_eq!((read(a), read(b)), before);
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn cancelling_a_picker_rename_leaves_no_file_and_narrow_panes_keep_the_number() {
    let l = Lab::new();
    l.log(
        1,
        SID1,
        "A particularly long series name with an extra subtitle",
        &l.web,
    );
    let mut p = Pty::start(&mut l.cmd(&["resume"]));
    p.until("n rename");
    p.key("nCancel this");
    p.until("Cancel this_");
    p.key("\x1b");
    p.until("n rename");
    p.resize(38, 10);
    let frame = p.until("Resume");
    assert!(frame.contains("… #1"));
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
fn kitty_handoff_uses_the_second_row_and_keeps_the_title_short() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Night Train", &l.web);
    let out = Pty::start(
        active(&l, &["2", "web", "resume", SID1])
            .env("PROBE_DELAY", "0.45")
            .env("TERM", "xterm-kitty"),
    )
    .finish(0);
    let (before, after) = out.split_once("CLIENT 2").unwrap();
    let (checking, transition) = before.split_once("switching  1 → 2").unwrap();
    assert!(checking.contains(CHECK));
    assert!(!transition.contains(CHECK));
    assert_eq!(before.matches("codex · 2 · web").count(), 1);
    assert!(!before.contains("codex · 1 → 2") && !before.contains("selected"));
    assert!(!after.contains("switching") && !after.contains("codex · 2 · web"));
    assert!(!out.contains("\x1b[38;2;"));
}

#[test]
fn first_kitty_start_checks_and_selects_in_place_then_hands_off_the_last_frame() {
    let l = power::setup();
    l.status(["weekly", "ok", "weekly"]);
    let out = Pty::start(
        power::command(&l, &[])
            .env("TERM", "xterm-kitty")
            .env("CODEX_HUD_FONT", "1")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let sgr = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    let visible = sgr.replace_all(&out, "");
    let (before, after) = visible.split_once("CLIENT 2").unwrap();
    let (moon, checking) = before.split_once(CHECK).unwrap();
    assert!(moon.starts_with("\x1b[?1049h\x1b[?25l\x1b[H\u{e900}  no-sleep mode …"));
    let (progress, selected) = checking.split_once("✦  account 2 selected").unwrap();
    assert!(progress.contains(AWAKE) && !before.contains('\u{e90c}'));
    assert_eq!(before.matches("\x1b[H").count(), 2); // Relay, then the client
    assert!(before.contains("\x1b[2;1H✦  account 2 selected"));
    assert!(
        selected
            .contains("\x1b[?2026h\x1b]0;codex · 2 · website\x07\x1b[?25h\x1b[?1049l\x1b[?1049h")
    );
    assert!(!selected.contains(CHECK) && !before.contains("switching"));
    assert_eq!(before.matches("\x1b]0;").count(), 1);
    assert!(!after.contains(AWAKE) && !after.contains("selected"));
    assert!(after.ends_with("\x1b[?2026l"));
    assert!(out.contains(GREEN));
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn failed_power_request_never_gets_a_green_moon() {
    let l = power::setup();
    l.put("fail-1", "");
    let out = Pty::start(
        power::command(&l, &[])
            .env("TERM", "xterm-kitty")
            .env("CODEX_HUD_FONT", "1")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let text = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(&out, "");
    assert!(text.contains("no-sleep mode …") && text.contains("no-sleep off"));
    assert!(!out.contains("\x1b[32m") && !out.contains(GREEN) && !text.contains(AWAKE));
    assert!(text.contains("account 1 selected") && text.contains("CLIENT 1"));
    assert!(l.activity("transitions").is_empty());
}

#[test]
fn rio_animates_the_hourglass_then_keeps_the_moon_and_star_in_motion() {
    let l = Lab::new();
    let out = Pty::start(
        l.cmd(&["--demo"])
            .env("TERM_PROGRAM", "rio")
            .env("CODEX_HUD_FONT", "motion")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let (check, switch) = out.split_once("switching  ").unwrap();
    assert!(check.contains(GREEN) && switch.contains(GREEN));
    let glass = '\u{e910}'..='\u{ea2f}';
    let poses: std::collections::HashSet<_> = check
        .chars()
        .filter(|c| glass.contains(c))
        .map(|c| (c as u32 - 0xe910) % 48)
        .collect();
    assert!(poses.len() >= 40, "hourglass poses: {poses:?}");
    assert!(!switch.chars().any(|c| glass.contains(&c)));
    assert!(!out.contains("\x1b[32m") && !out.contains('\u{e90c}'));
    for range in ['\u{ea40}'..='\u{ea63}', '\u{ea64}'..='\u{ea87}'] {
        let shapes: std::collections::HashSet<_> =
            switch.chars().filter(|c| range.contains(c)).collect();
        assert!(shapes.len() >= 20);
    }
    let text = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(&out, "");
    assert!(text.contains("switching  2 ───────→ 3"));
    assert_eq!(text.matches(ENTER).count(), 1);
    assert_eq!(text.matches(EXIT).count(), 1);
    assert!(out.ends_with("\x1b[23;0t"));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}

#[test]
fn rio_launch_hands_off_the_confirmed_status_once() {
    let l = power::setup();
    let out = Pty::start(
        power::command(&l, &[])
            .env("TERM", "rio")
            .env("CODEX_HUD_FONT", "motion")
            .env_remove("NO_COLOR"),
    )
    .finish(0);
    let (before, after) = out.split_once("CLIENT 1").unwrap();
    let (pending, active) = before.split_once(GREEN).unwrap();
    assert!(pending.contains("no-sleep mode …") && !pending.contains(AWAKE));
    let plain = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(active, "");
    assert!(plain.contains("account 1 selected"));
    assert!(plain.contains("\x1b[?2026h\x1b]0;codex · 1 · website\x07"));
    assert!(!after.contains(AWAKE) && !after.contains("selected"));
    assert!(after.ends_with("\x1b[?2026l"));
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}

#[test]
fn rio_leaves_multiplexers_and_inline_clients_alone() {
    let l = Lab::new();
    for cmd in [
        active(&l, &[]).env("TMUX", "1"),
        active(&l, &[]).env("STY", "1"),
        &mut active(&l, &["--no-alt-screen"]),
    ] {
        let out = Pty::start(cmd.env("TERM_PROGRAM", "rio")).finish(0);
        assert!(out.contains("CLIENT 1"));
        assert!(!out.contains("selected") && !out.contains("\x1b[?2026h"));
    }
}

#[test]
fn rio_motion_still_works_without_color() {
    let l = Lab::new();
    let out = Pty::start(
        active(&l, &[])
            .env("TERM", "rio")
            .env("CODEX_HUD_FONT", "motion"),
    )
    .finish(0);
    let visible = out.split_once("CLIENT 1").unwrap().0;
    let (_, selected) = visible.split_once("account 1 selected").unwrap();
    assert!(selected.contains(AWAKE));
    assert!(
        selected
            .chars()
            .any(|c| ('\u{ea65}'..='\u{ea87}').contains(&c))
    );
    assert!(!visible.contains("\x1b[38;") && !visible.contains("\x1b[32m"));
}

#[test]
fn kitty_skips_the_moon_when_power_is_off_and_does_not_repeat_it_in_the_title() {
    let l = Lab::new();
    let out = Pty::start(l.cmd(&["3", "web"]).env("TERM", "xterm-kitty")).finish(0);
    assert!(!out.contains("no-sleep") && !out.contains('☾'));
    assert!(out.contains("account 3 selected") && out.contains("codex · 3 · web\x07"));
    assert!(out.find(CHECK).unwrap() < out.find("account 3 selected").unwrap());
}

#[test]
fn start_preview_is_offline_and_cancellable_with_no_system_changes() {
    let l = power::setup();
    l.put(SETTINGS, "invalid");
    let mut p = Pty::start(power::command(&l, &["--demo", "start"]).env("TERM", "xterm-kitty"));
    p.until(CHECK);
    p.until("account 12 selected");
    p.interrupt();
    let out = p.finish(130);
    assert_eq!(out.matches(ENTER).count(), 1);
    assert_eq!(out.matches(EXIT).count(), 1);
    assert!(!out.contains("\x1b]0;") && !out.contains("2026h"));
    for f in ["probes", "launches", "transitions"] {
        assert!(l.activity(f).is_empty());
    }
}

#[test]
fn kitty_can_cancel_during_selection_before_the_client_starts() {
    let l = power::setup();
    let mut p = Pty::start(power::command(&l, &[]).env("TERM", "xterm-kitty"));
    p.until("account 1 selected");
    p.interrupt();
    let out = p.finish(130);
    assert!(out.contains(EXIT) && !out.contains("2026h"));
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
        active(&l, &["web"])
            .env("TERM", "xterm-kitty")
            .env_remove("NO_COLOR")
            .env("CODEX_RELAY_GRACE_SEC", "1.2"),
    )
    .finish(0);
    let (_, handoff) = out.split_once("CLIENT 1").unwrap();
    let (screen, after) = handoff.split_once("CLIENT 2").unwrap();
    assert!(screen.contains("\x1b[38;2;") && screen.contains("\x1b[1m2\x1b[0m"));
    let plain = regex::Regex::new(r"\x1b\[[0-9;]*m")
        .unwrap()
        .replace_all(screen, "");
    let (check, switching) = plain.split_once("switching  1 ───────→ 2").unwrap();
    assert!(check.contains(CHECK) && !switching.contains(CHECK));
    assert!(switching.contains("switching  1 ───────→ 2"));
    assert_eq!(screen.matches(AWAKE).count(), 1);
    assert!(!screen.contains("codex · 1 → 2 · web"));
    assert_eq!(screen.matches("codex · 2 · web").count(), 1);
    assert!(switching.contains("codex · 2 · web"));
    assert!(!after.contains("switching") && !after.contains("\x1b[38;2;"));
    assert_eq!(out.matches(ENTER).count(), out.matches(EXIT).count());
}

#[test]
fn long_kitty_probe_keeps_the_actual_switch_in_place() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    let mut p = Pty::start(
        active(&l, &["web"])
            .env("TERM", "xterm-kitty")
            .env("PROBE_DELAY", "0.53")
            .env("CODEX_RELAY_GRACE_SEC", "0.35"),
    );
    p.until("CLIENT 1");
    let before = p.until("switching  1 → 2");
    assert!(before.contains(CHECK));
    let result = Instant::now();
    let after = p.until("CLIENT 2");
    assert!(result.elapsed() >= Duration::from_millis(550));
    assert!(!after.contains(CHECK) && !after.contains("codex · 1 → 2"));
    assert!(after.contains("codex · 2 · web"));
    p.finish(0);
}

#[test]
fn rejected_destination_is_the_next_source_in_the_title_only() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.emit(2, SID2, &[meta(SID2, &l.web), denial()]);
    let out = Pty::start(active(&l, &["web"]).env("TERM", "xterm-kitty")).finish(0);
    assert!(out.contains("codex · 1 → 2 · web") && out.contains("codex · 2 → 3 · web"));
    assert!(!out.contains("codex · 1 → 3 · web"));
    assert!(l.argv("3").last().unwrap().contains(SID1));
}

#[test]
fn interrupting_the_command_wait_releases_the_profile_and_restores_the_terminal() {
    let l = drain::setup();
    l.put("interrupt-1", "");
    let mut p = Pty::start(&mut active(&l, &["1"]));
    let frame = p.until("waiting for commands");
    assert!(frame.contains("\x1b]0;codex · 1 · limit · 5:00 max · waiting for commands"));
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
    let mut p = Pty::start(&mut active(&l, &["1"]));
    let frame = p.until("awaiting confirmation");
    assert!(frame.contains("\x1b]0;codex · 1 · limit · 0:30 max · awaiting confirmation"));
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
    let mut p = Pty::start(&mut active(&l, &["1"]));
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
        let mut p = Pty::start(active(&l, &["1"]).env("HOLD", "yes"));
        p.until("waiting for commands");
        if another_thread {
            l.log(1, SID2, "Other", &l.web);
        } else {
            drain::append(&l, user("New turn"));
        }
        p.until("codex · 1 · web");
        assert_eq!(l.count(), 1);
        assert!(l.notes().is_empty());
        l.put("release", "");
        p.finish(0);
        assert_eq!(l.count(), 0);
        assert_eq!(l.activity("launches"), ["1"]);
    }
}
