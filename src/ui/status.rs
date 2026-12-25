//! Transient account selection between clients. Never paint over a running chat.
mod animation;
mod label;

use super::{ENTER, EXIT, clean, err, interactive, size, title};
use crate::{
    operations::WaitFor,
    runtime::{self, pause},
};
use animation::{Animation, CONFIRM};
use anyhow::Result;
use chrono::Local;
use label::Action;
use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

// Selection polls independently of the renderer's frame rate.
pub const TICK: Duration = Duration::from_millis(125);
const SLOW_OPERATION: Duration = Duration::from_millis(280);
const SAVE_TITLE: &str = "\x1b[22;0t";
const RESTORE_TITLE: &str = "\x1b[23;0t";

// Freeze the empty last frame across the alternate-screen change. Codex
// completes synchronized output on first paint. Unwind even on spawn failure.
pub struct Handoff(bool);
impl Drop for Handoff {
    fn drop(&mut self) {
        if self.0 {
            err("\x1b[?2026l");
        }
    }
}

pub struct Status {
    pub enabled: bool,
    inline: bool,
    animated: bool,
    project: String,
    opening: bool,
    route: Option<Action>,
    grace: Option<Instant>,
    action: Option<Action>,
    since: Instant,
    next_frame: Instant,
    animation: Option<Animation>,
    last_line: Option<(usize, usize, String)>,
    notice: bool,
}

impl Status {
    pub fn new(enabled: bool, inline: bool, project: String) -> Self {
        let enabled = enabled && interactive() && io::stderr().is_terminal();
        let multiplexed = env::var_os("TMUX").is_some()
            || env::var_os("STY").is_some()
            || env::var("TERM").is_ok_and(|s| s.starts_with("screen") || s.starts_with("tmux"));
        let now = Instant::now();
        Self {
            enabled,
            inline,
            animated: enabled && !inline && !multiplexed,
            project: clean(&project),
            opening: false,
            route: None,
            grace: None,
            action: None,
            since: now,
            next_frame: now,
            animation: None,
            last_line: None,
            notice: false,
        }
    }

    fn visible(&self) -> bool {
        self.action.is_some()
    }

    pub fn begin(&mut self) {
        if self.animated {
            self.opening = true;
            self.checking();
        }
    }

    pub fn checking(&mut self) {
        self.show(Action::Checking)
    }

    pub fn queued(&mut self, reset: Option<&(f64, String)>, low_balance: bool) {
        self.show(Action::Queued {
            next: reset.map(|(at, name)| (*at as i64, clean(name))),
            low_balance,
        })
    }

    pub fn switching(&mut self, from: &str, to: &str) {
        if self.enabled {
            // Don't collapse until the transcript and profile are ready.
            self.route = Some(Action::Switching {
                from: clean(from),
                to: clean(to),
            });
        }
    }

    pub fn after_limit(&mut self, duration: Duration) {
        self.grace = Some(Instant::now() + duration);
        if !self.animated || duration >= SLOW_OPERATION {
            self.checking();
        }
    }

    fn until_next_frame(&self) -> Duration {
        self.next_frame.saturating_duration_since(Instant::now())
    }

    // Only the terminal owner writes frames. A completed probe or history
    // transfer wakes us immediately, including between animation ticks.
    pub fn during<T: Send>(&mut self, run: impl FnOnce() -> Result<T> + Send) -> Result<T> {
        if !self.enabled {
            return run();
        }
        thread::scope(|scope| -> Result<T> {
            let (tx, rx) = mpsc::channel();
            scope.spawn(move || {
                let _ = tx.send(run());
            });
            loop {
                let delay = if self.visible() {
                    self.until_next_frame()
                } else {
                    SLOW_OPERATION
                };
                match rx.recv_timeout(delay) {
                    Ok(result) => return result,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        runtime::check()?;
                        if self.visible() {
                            self.draw(Instant::now());
                        } else {
                            self.checking();
                        }
                    }
                    Err(_) => anyhow::bail!("Relay operation interrupted."),
                }
            }
        })
    }

    fn show(&mut self, action: Action) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        if !self.visible() && !self.inline {
            if self.animated {
                err(SAVE_TITLE);
                self.animation = Some(Animation::new(now));
            }
            err(ENTER);
        }
        if let Some(current) = &self.action {
            // A refreshed reservation must not restart the orbit or the timer.
            if current == &action && now < self.next_frame {
                return;
            }
            if std::mem::discriminant(current) != std::mem::discriminant(&action) {
                self.since = now;
            }
        } else {
            self.since = now;
        }
        self.action = Some(action);
        self.draw(now);
    }

    fn draw(&mut self, now: Instant) {
        let Some(action) = &self.action else { return };
        if let Some(animation) = &mut self.animation {
            self.next_frame = animation.draw(now, action, self.since, &self.project);
            return;
        }
        // Inline clients keep their transcript. Multiplexers get a single
        // temporary line without sending window-title or rendering controls.
        self.next_frame = now + TICK;
        let (w, h) = size();
        let text = action.caption(
            w.saturating_sub(1),
            now.duration_since(self.since).as_secs(),
        );
        let line = (w, h, text);
        if self.last_line.as_ref() != Some(&line) {
            let clear = if self.inline {
                "\r\x1b[2K"
            } else {
                "\x1b[H\x1b[2K"
            };
            err(&format!("{clear}{}", line.2));
            self.last_line = Some(line);
        }
    }

    pub fn close(&mut self) {
        if self.action.take().is_some() {
            err(if self.inline { "\r\x1b[2K" } else { EXIT });
        }
        if self.animation.take().is_some() {
            err(RESTORE_TITLE);
        }
        self.last_line = None;
    }

    pub fn hold_until(&mut self, end: Instant) -> Result<()> {
        while self.visible() && self.next_frame < end {
            pause(self.until_next_frame())?;
            let now = Instant::now();
            if now >= end {
                return Ok(());
            }
            self.draw(now);
        }
        pause(end.saturating_duration_since(Instant::now()))
    }

    fn finish(&mut self, result: Action, duration: Duration) -> Result<()> {
        let now = Instant::now();
        if let Some(animation) = &mut self.animation {
            animation.collapse(now, duration);
        }
        self.show(result);
        self.hold_until(now + duration)?;
        if self.animation.is_some() {
            // Emit the exact terminal pose, even if the last frame ran late.
            self.draw(now + duration);
        }
        Ok(())
    }

    pub fn finish_preparation(&mut self, account: &str) -> Result<()> {
        let grace = self.grace.take();
        let opening = std::mem::take(&mut self.opening);
        let route = self.route.take();
        if !self.animated {
            if let Some(action) = route {
                self.show(action);
            }
            if let Some(end) = grace {
                self.hold_until(end)?;
            }
            return Ok(());
        }
        // A password prompt may have temporarily closed our alternate screen.
        if opening && !self.visible() {
            self.checking();
        }
        let Some(animation) = &self.animation else {
            // An explicitly skipped transition must not delay an immediate result.
            if let Some(end) = grace {
                self.hold_until(end)?;
            }
            return Ok(());
        };
        let result = route.unwrap_or_else(|| Action::Selected(clean(account)));
        let revealed = animation.revealed();
        // Use the existing switch grace, including time already spent probing.
        // Long waits hold a visible disk until the final, bounded collapse.
        let longest = Duration::from_millis(1_800);
        let ready = grace
            .and_then(|end| end.checked_sub(longest))
            .map_or(revealed, |at| at.max(revealed));
        self.hold_until(ready)?;
        let duration = grace.map_or(CONFIRM, |end| {
            end.saturating_duration_since(Instant::now())
                .clamp(CONFIRM, longest)
        });
        self.finish(result, duration)
    }

    pub fn before_client(&mut self) -> Handoff {
        let handoff = Handoff(self.animation.is_some());
        if handoff.0 {
            err("\x1b[?2026h");
        }
        self.close();
        handoff
    }

    // The only exception while the client owns the display is the existing
    // post-limit command countdown. Restore its actual title, never a guess.
    pub fn finishing(&mut self, account: &str, remaining: Option<(WaitFor, u64)>) {
        if !self.enabled {
            return;
        }
        if let Some((reason, s)) = remaining {
            if !self.notice {
                err(SAVE_TITLE);
                self.notice = true;
            }
            let label = match reason {
                WaitFor::Commands => "waiting for commands",
                WaitFor::Confirmation => "awaiting confirmation",
            };
            title(&format!(
                "codex-relay · {account} · limit · {}:{:02} max · {label}",
                s / 60,
                s % 60
            ));
        } else {
            self.restore_notice();
        }
    }

    fn restore_notice(&mut self) {
        if std::mem::take(&mut self.notice) {
            err(RESTORE_TITLE);
        }
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        self.close();
        self.restore_notice();
    }
}

pub fn demo_start() -> Result<i32> {
    play_demo(true, false)
}

pub fn demo(queue: bool) -> Result<i32> {
    play_demo(false, queue)
}

fn play_demo(start: bool, queue: bool) -> Result<i32> {
    let mut hud = Status::new(true, false, "web".into());
    let result = if start {
        Action::Selected("12".into())
    } else {
        Action::Switching {
            from: "2".into(),
            to: "3".into(),
        }
    };
    if !hud.enabled {
        writeln!(io::stdout(), "Checking accounts")?;
        if queue {
            writeln!(io::stdout(), "Waiting for an account · 00:03")?;
        }
        writeln!(io::stdout(), "{}", result.caption(80, 0))?;
        return Ok(0);
    }
    hud.checking();
    hud.hold_until(hud.since + Duration::from_millis(1_350))?;
    if queue {
        hud.queued(
            Some(&((Local::now().timestamp() + 3) as f64, "3".into())),
            false,
        );
        hud.hold_until(hud.since + Duration::from_secs(3))?;
    }
    hud.finish(result, Duration::from_millis(1_800))?;
    pause(Duration::from_millis(350))?;
    Ok(0)
}
