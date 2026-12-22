//! Keep the terminal and lease with the client while known commands finish.
//! A rejected retry resumes the original countdown.
use super::watch::{Events, Watch};
use crate::{operations::WaitFor, runtime, ui::status::Status};
use std::time::{Duration, Instant};

struct Window {
    id: String,
    idle: Instant,
    confirm: Instant,
    deadline: Instant,
}

impl Window {
    fn new(id: &str, start: Instant) -> Self {
        let deadline = start + runtime::env_secs("CODEX_RELAY_MAX_DRAIN_SEC", 300.);
        Self {
            id: id.to_owned(),
            idle: start + runtime::env_secs("CODEX_RELAY_DRAIN_SEC", 1.),
            confirm: (start + runtime::env_secs("CODEX_RELAY_CONFIRM_SEC", 30.)).min(deadline),
            deadline,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Step {
    #[default]
    Live,
    Flush,
    Wait(WaitFor, u64),
    Switch,
}

#[derive(Default)]
pub(super) struct Drain {
    window: Option<Window>,
    last: Step,
}

impl Drain {
    fn next(
        &mut self,
        now: Instant,
        id: Option<&str>,
        events: &Events,
        work: impl FnOnce() -> Option<WaitFor>,
    ) -> Step {
        // Stop supervising a limit while the new turn is in progress. Retain
        // the original clock only for a repeat rejection on this same thread.
        let live = events.turn || self.last == Step::Live;
        if self
            .window
            .as_ref()
            .is_some_and(|w| Some(w.id.as_str()) != id)
            || (live && events.resumed)
        {
            self.window = None;
        }
        if events.limit
            && let Some(id) = id
        {
            self.window.get_or_insert_with(|| Window::new(id, now));
        } else if live {
            return Step::Live;
        }
        let Some(window) = &mut self.window else {
            return Step::Live;
        };
        if now >= window.deadline {
            return Step::Switch;
        }
        if let Some(why) = work() {
            // Both clocks start at the first limit. Never add another wait
            // after a command that has already outlasted the confirmation cap.
            let end = match why {
                WaitFor::Commands => window.deadline,
                WaitFor::Confirmation => window.confirm,
            };
            if now >= end {
                return Step::Switch;
            }
            let left = end - now;
            return Step::Wait(why, left.as_secs() + u64::from(left.subsec_nanos() != 0));
        }
        if matches!(self.last, Step::Wait(..)) {
            window.idle = window.idle.max(now + Duration::from_millis(300));
        }
        if now < window.idle {
            Step::Flush
        } else {
            Step::Switch
        }
    }

    pub(super) fn poll(
        &mut self,
        watch: &Watch,
        events: &Events,
        client: Option<u32>,
        hud: &mut Status,
        account: &str,
    ) -> Step {
        let id = watch.tracked.as_ref().map(|r| r.id.as_str());
        let mut next = self.next(Instant::now(), id, events, || {
            let work = watch.work.waiting_for();
            if work == Some(WaitFor::Confirmation) && client.is_some_and(shell_running) {
                return Some(WaitFor::Commands);
            }
            work
        });
        if client.is_none() && next != Step::Live {
            // The client exited on its own. No further events can be awaited.
            next = Step::Switch;
        }
        if self.last == next {
            return next;
        }
        if let Step::Wait(reason, left) = next {
            if hud.enabled {
                hud.finishing(account, Some((reason, left)));
            } else if !matches!(self.last, Step::Wait(prev, _) if prev == reason) {
                match reason {
                    WaitFor::Commands => {
                        eprintln!("Waiting up to {left}s for running commands to finish.")
                    }
                    WaitFor::Confirmation => {
                        eprintln!("Waiting up to {left}s for result confirmation.")
                    }
                }
            }
        } else {
            self.clear_notice(hud, account);
        }
        self.last = next;
        next
    }

    pub(super) fn clear_notice(&mut self, hud: &mut Status, account: &str) {
        if matches!(self.last, Step::Wait(..)) {
            hud.finishing(account, None);
            self.last = Step::Live;
        }
    }
}

// Code mode can yield a cell before Codex writes a process handle. On macOS
// local shell jobs start their own sessions. The CLI's long-lived helpers
// normally share its session. Use this only to extend protection, never to
// declare success or interpret a rollout process_id as a system PID.
#[cfg(target_os = "macos")]
fn shell_running(client: u32) -> bool {
    let mut children = [0 as libc::pid_t; 64];
    // SAFETY: the buffer is writable for the supplied byte count. libproc
    // returns the number of PIDs, not the length in bytes.
    let count = unsafe {
        libc::proc_listchildpids(
            client as libc::pid_t,
            children.as_mut_ptr().cast(),
            size_of_val(&children) as libc::c_int,
        )
    };
    if count < 0 || count as usize >= children.len() {
        return true;
    }
    children[..count as usize].iter().any(|&pid| {
        // SAFETY: getsid only queries the session ID. A child can exit here.
        pid > 0 && unsafe { libc::getsid(pid) } == pid
    })
}

#[cfg(not(target_os = "macos"))]
fn shell_running(_: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use WaitFor::{Commands, Confirmation};

    // Use a monotonic test clock. No process-wide changes to environment
    // variables or sleeps are needed to exercise the five-minute deadline.
    fn started(t: Instant) -> Drain {
        Drain {
            window: Some(Window {
                id: "chat".into(),
                idle: t + Duration::from_secs(1),
                confirm: t + Duration::from_secs(30),
                deadline: t + Duration::from_secs(300),
            }),
            last: Step::Wait(Commands, 300),
        }
    }

    #[test]
    fn rejected_turns_do_not_restart_either_clock() {
        let t = Instant::now();
        let mut d = started(t);
        let mut poll = |second, events: &Events, reason| {
            d.last = d.next(
                t + Duration::from_secs(second),
                Some("chat"),
                events,
                || Some(reason),
            );
            d.last
        };
        let mut e = Events::default();
        e.turn = true;
        assert_eq!(poll(10, &e, Commands), Step::Live);
        e.turn = false;
        e.limit = true;
        assert_eq!(poll(13, &e, Commands), Step::Wait(Commands, 287));
        e.turn = true;
        assert_eq!(poll(20, &e, Confirmation), Step::Wait(Confirmation, 10));
        assert_eq!(poll(29, &e, Confirmation), Step::Wait(Confirmation, 1));
        // A real command can still appear after a poll. It gets the remaining
        // long budget, even when the shorter one is over.
        assert_eq!(poll(31, &e, Commands), Step::Wait(Commands, 269));
        assert_eq!(poll(299, &e, Commands), Step::Wait(Commands, 1));
        assert_eq!(poll(300, &e, Commands), Step::Switch);
    }

    #[test]
    fn a_recovered_turn_or_different_thread_retires_the_old_deadline() {
        let t = Instant::now();
        let later = t + Duration::from_secs(400);
        for new_id in ["chat", "another"] {
            let mut d = started(t);
            let mut events = Events::default();
            events.turn = true;
            d.last = d.next(later, Some("chat"), &events, || panic!("turn is active"));
            assert_eq!(d.last, Step::Live);
            events.turn = false;
            events.resumed = new_id == "chat";
            assert_eq!(d.next(later, Some(new_id), &events, || None), Step::Live);
            assert!(d.window.is_none());
        }
    }

    #[test]
    fn uncollected_scripts_never_add_time_after_a_long_command() {
        let t = Instant::now();
        for seconds in [30, 65, 299] {
            let mut d = started(t);
            let now = t + Duration::from_secs(seconds);
            assert_eq!(
                d.next(now, Some("chat"), &Events::default(), || Some(Confirmation)),
                Step::Switch
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_local_job_can_be_detected_before_the_log_names_it() {
        use std::{os::unix::process::CommandExt, process::Command};
        let mut job = Command::new("/bin/sleep");
        job.arg("10");
        // SAFETY: setsid is async-signal-safe. Only the test child changes session.
        unsafe {
            job.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = runtime::Helper(job.spawn().unwrap());
        assert!(shell_running(std::process::id()));
        assert!(!shell_running(child.0.id()));
    }
}
