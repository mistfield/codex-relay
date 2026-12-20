//! A single transient frame between clients. Never clear the user's main buffer.
mod light;

use super::{ENTER, EXIT, clean, clip, color, err, interactive, size, title};
use crate::{
    activity::LOW_SHORT,
    runtime::{self, home, pause},
};
use anyhow::Result;
use chrono::{DateTime, Local};
use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

pub const TICK: Duration = Duration::from_millis(125);
const MOTION: Duration = Duration::from_millis(40);
const REVEAL: Duration = Duration::from_millis(280);
const TITLE_TIME: Duration = Duration::from_secs(3);

#[derive(Clone, Default, PartialEq)]
enum Action {
    #[default]
    Hidden,
    Checking,
    Queued {
        next: Option<(i64, String)>,
        low_balance: bool,
    },
    Switching {
        from: String,
        to: String,
    },
}

fn queue_label(
    next: Option<&(i64, String)>,
    now: DateTime<Local>,
    width: usize,
    low_balance: bool,
) -> String {
    let Some((at, account)) = next else {
        if low_balance {
            return format!("in queue · waiting for >{LOW_SHORT}% left (5h)");
        }
        return "in queue · waiting for a free account".into();
    };
    let Some(reset) = DateTime::from_timestamp(*at, 0).map(|t| t.with_timezone(&Local)) else {
        return "in queue".into();
    };
    let seconds = (*at - now.timestamp()).max(0);
    let timer = if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    };
    let time = reset.format(if reset.date_naive() == now.date_naive() {
        "%H:%M:%S"
    } else {
        "%d %b %H:%M:%S"
    });
    let full = format!("in queue · next reset {time} · {timer}");
    let named = format!("{full} · account {account}");
    if low_balance {
        let reason = format!("{named} · need >{LOW_SHORT}% (5h)");
        if reason.width() <= width {
            return reason;
        }
    }
    if named.width() <= width {
        named
    } else if full.width() <= width {
        full
    } else {
        format!("in queue · {timer}")
    }
}

fn kitty() -> bool {
    env::var_os("KITTY_WINDOW_ID").is_some()
        || env::var("TERM").is_ok_and(|term| term.contains("kitty"))
}
fn hud_font() -> bool {
    match env::var("CODEX_HUD_FONT") {
        Ok(setting) => setting == "1",
        Err(_) => kitty() && home().join("Library/Fonts/CodexHUDv4.ttf").is_file(),
    }
}
struct Frame {
    width: usize,
    height: usize,
    tick: u32,
    color: bool,
    icons: bool,
    light: bool,
    ms: u64,
}
impl Frame {
    fn rows(&self, action: &Action, awake: bool) -> Vec<String> {
        let mut rows = vec![];
        let with_icon = self.width > 13;
        let available = self.width.saturating_sub(if with_icon { 4 } else { 1 });
        let mut line = |icon: char, text: &str, short: &str, tint: u8| {
            let text = if text.width() > available {
                short
            } else {
                text
            };
            let row = if with_icon {
                format!("{icon}  {text}")
            } else {
                text.to_owned()
            };
            let row = clip(&row, self.width.saturating_sub(1));
            if !row.is_empty() {
                rows.push(if self.color {
                    format!("\x1b[{tint}m{row}\x1b[0m")
                } else {
                    row
                });
            }
        };
        if awake && (self.height > 1 || matches!(action, Action::Hidden)) {
            let moon = if self.icons {
                if matches!(action, Action::Checking | Action::Queued { .. }) {
                    char::from_u32(0xe900 + self.tick / 2 % 12).unwrap()
                } else {
                    '\u{e90c}'
                }
            } else {
                '☾'
            };
            line(moon, "no-sleep active", "no-sleep", 32);
        }
        if let Action::Switching { from, to } = action {
            let route = format!("{from} → {to}");
            let label = format!("switching  {route}");
            let destination = format!("→ {to}");
            let short = if route.width() <= available {
                &route
            } else if destination.width() <= available {
                &destination
            } else {
                to
            };
            if self.light
                && let Some(glow) = light::switching(from, to, self.width, self.ms)
            {
                rows.push(glow);
            } else {
                line('✦', &label, short, 36);
            }
        } else if !matches!(action, Action::Hidden) {
            let clock = if self.icons {
                char::from_u32(0xe910 + self.tick % 288).unwrap()
            } else {
                ['◷', '◶', '◵', '◴'][self.tick as usize % 4]
            };
            if let Action::Queued { next, low_balance } = action {
                let label = queue_label(next.as_ref(), Local::now(), available, *low_balance);
                line(clock, &label, "in queue", 33);
            } else if self.light && with_icon && "checking accounts".width() <= available {
                rows.push(light::checking(clock, self.ms));
            } else {
                line(clock, "checking accounts", "checking", 33);
            }
        }
        rows
    }
}
#[derive(Clone, Copy)]
struct Grace {
    reveal_route: Instant,
    end: Instant,
}
impl Grace {
    fn new(start: Instant, duration: Duration) -> Self {
        Self {
            reveal_route: start + (duration / 3).min(Duration::from_millis(640)),
            end: start + duration,
        }
    }
}

fn direct_kitty() -> bool {
    kitty() && env::var_os("TMUX").is_none() && env::var_os("STY").is_none()
}

pub struct Status {
    pub enabled: bool,
    pub awake: bool,
    inline: bool,
    kitty: bool,
    project: String,
    route_shown: bool,
    icons: bool,
    color: bool,
    light: bool,
    action: Action,
    pending_route: Option<Action>,
    since: Instant,
    screen_started: Instant,
    grace: Option<Grace>,
    previous: Option<(usize, usize, Vec<String>)>,
    settle_title: Option<(Instant, String)>,
}
impl Status {
    pub fn new(enabled: bool, inline: bool, project: String) -> Self {
        let enabled = enabled && interactive() && io::stderr().is_terminal();
        let now = Instant::now();
        let kitty = enabled && direct_kitty();
        let color = color();
        Self {
            enabled,
            awake: false,
            inline,
            kitty,
            project,
            route_shown: false,
            icons: enabled && hud_font(),
            color,
            light: enabled
                && color
                && (kitty || matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"))),
            action: Action::Hidden,
            pending_route: None,
            since: now,
            screen_started: now,
            grace: None,
            previous: None,
            settle_title: None,
        }
    }
    pub fn visible(&self) -> bool {
        self.previous.is_some()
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
        let action = Action::Switching {
            from: clean(from),
            to: clean(to),
        };
        // If the grace is over, keep the current check or countdown in place.
        // A quick transfer in Kitty needs only the title. A long one gets a
        // full frame on the first timeout, just like a slow initial check.
        if self.kitty && self.grace.is_none_or(|g| g.end < Instant::now() + REVEAL) {
            self.pending_route = Some(action);
        } else {
            self.show(action);
        }
    }

    // Start the existing post-limit grace ONCE. Probing and transfer preparation
    // use this same interval. A slow operation never earns a second hold.
    pub fn after_limit(&mut self, duration: Duration) {
        self.grace = Some(Grace::new(Instant::now(), duration));
        if !self.kitty || duration >= REVEAL {
            self.checking();
        }
    }

    fn cadence(&self) -> Duration {
        if self.light && !matches!(self.action, Action::Queued { .. }) {
            MOTION
        } else {
            TICK
        }
    }

    // Only the owner of the terminal writes frames. The result channel wakes
    // us as soon as the actual work finishes, even between animation ticks.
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
                let delay = if self.visible() && self.pending_route.is_none() {
                    self.cadence()
                } else {
                    REVEAL
                };
                match rx.recv_timeout(delay) {
                    Ok(result) => return result,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        runtime::check()?;
                        if let Some(route) = self.pending_route.take() {
                            self.show(route);
                        } else if self.visible() {
                            self.draw();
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
        if !self.visible() {
            self.screen_started = now;
        }
        if action != self.action || !self.visible() {
            self.since = now;
            if matches!(action, Action::Switching { .. })
                && let Some(grace) = self.grace
            {
                self.since = now.max(grace.reveal_route);
            }
            self.action = action;
        }
        self.draw();
    }

    fn draw(&mut self) {
        let now = Instant::now();
        if now >= self.since {
            self.show_route_title();
        }
        let (width, height) = size();
        let (action, since) = if now < self.since {
            (&Action::Checking, self.screen_started)
        } else {
            (&self.action, self.since)
        };
        let frame = Frame {
            width,
            height: if self.inline { 1 } else { height },
            tick: (now.duration_since(self.screen_started).as_millis() / TICK.as_millis()) as u32,
            color: self.color,
            icons: self.icons,
            light: self.light,
            ms: now.duration_since(since).as_millis() as u64,
        };
        let rows = frame.rows(action, self.awake);
        let snapshot = (width, height, rows);
        if self.previous.as_ref() == Some(&snapshot) {
            return;
        }
        if self.inline {
            let row = snapshot.2.first().map_or("", String::as_str);
            err(&format!("\r\x1b[2K{row}"));
        } else if let Some((w, h, old)) = &self.previous
            && (*w, *h) == (width, height)
            && old.len() == snapshot.2.len()
        {
            // Keep the moon and the cursor still when only the action changes.
            let mut updates = String::new();
            for (i, (prev, next)) in old.iter().zip(&snapshot.2).enumerate() {
                if prev != next {
                    updates.push_str(&format!("\x1b[{};1H{next}\x1b[K", i + 1));
                }
            }
            err(&updates);
        } else {
            let enter = if self.visible() { "" } else { ENTER };
            let lines = snapshot.2.join("\x1b[K\x1b[2;1H");
            err(&format!("{enter}\x1b[H{lines}\x1b[K\x1b[J"));
        }
        self.previous = Some(snapshot);
    }

    pub fn close(&mut self) {
        if self.previous.take().is_some() {
            err(if self.inline { "\r\x1b[2K" } else { EXIT });
        }
        self.route_shown = false;
        self.pending_route = None;
        self.action = Action::Hidden;
    }

    fn hold_until(&mut self, end: Instant) -> Result<()> {
        loop {
            let remaining = end.saturating_duration_since(Instant::now());
            if !self.visible() || remaining <= self.cadence() {
                return pause(remaining);
            }
            pause(self.cadence())?;
            self.draw();
        }
    }

    pub fn finish_grace(&mut self) -> Result<()> {
        if let Some(grace) = self.grace {
            self.hold_until(grace.end)?;
            self.grace = None;
        }
        Ok(())
    }

    fn show_route_title(&mut self) {
        if self.kitty
            && !self.route_shown
            && let Action::Switching { from, to } = &self.action
        {
            title(&format!("codex · {from} → {to} · {}", self.project));
            self.route_shown = true;
        }
    }

    pub fn before_client(&mut self, account: &str) {
        if let Some(route) = self.pending_route.take() {
            self.action = route;
        }
        self.show_route_title();
        let regular = format!("codex · {account} · {}", self.project);
        if self.route_shown {
            self.settle_title = Some((Instant::now() + TITLE_TIME, regular));
        } else {
            title(&regular);
        }
        self.close();
    }

    // Once the client owns the terminal, only send a single window title OSC
    // on an existing supervision tick. No redraws, timers or input interception.
    pub fn settle_title(&mut self, finished: bool) {
        if self
            .settle_title
            .as_ref()
            .is_some_and(|(at, _)| finished || Instant::now() >= *at)
            && let Some((_, regular)) = self.settle_title.take()
        {
            title(&regular);
        }
    }
}
impl Drop for Status {
    fn drop(&mut self) {
        self.close();
    }
}

fn sample_switch() -> Action {
    Action::Switching {
        from: "2".into(),
        to: "3".into(),
    }
}

pub fn demo(queue: bool) -> Result<i32> {
    let hud = Status::new(true, false, "web".into());
    if !hud.enabled {
        let f = Frame {
            width: 80,
            height: 2,
            tick: 0,
            color: false,
            icons: false,
            light: false,
            ms: 0,
        };
        let mut lines = f.rows(&Action::Checking, true);
        if queue {
            lines.extend(f.rows(
                &Action::Queued {
                    next: None,
                    low_balance: false,
                },
                false,
            ));
        }
        lines.extend(f.rows(&sample_switch(), false));
        writeln!(io::stdout(), "{}", lines.join("\n"))?;
        return Ok(0);
    }
    // Only use a temporary title where we can save and restore the old one.
    let preview_title = hud.kitty;
    if preview_title {
        err("\x1b[22;0t");
    }
    let result = play_demo(hud, queue);
    if preview_title {
        err("\x1b[23;0t");
    }
    result
}

fn play_demo(mut hud: Status, queue: bool) -> Result<i32> {
    hud.awake = true;
    if hud.kitty {
        title("codex · 2 · web");
    }
    hud.checking();
    hud.hold_until(Instant::now() + Duration::from_millis(1350))?;
    if queue {
        hud.queued(
            Some(&((Local::now().timestamp() + 2) as f64, "3".into())),
            false,
        );
        hud.hold_until(Instant::now() + Duration::from_millis(1800))?;
    }
    hud.show(sample_switch());
    hud.hold_until(Instant::now() + Duration::from_millis(1850))?;
    if hud.kitty {
        title("codex · 3 · web");
    }
    hud.hold_until(Instant::now() + Duration::from_millis(800))?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    #[test]
    fn countdown_uses_local_reset_date_and_never_goes_negative() {
        let now = Local::now();
        let later = now + chrono::Duration::seconds(90_061);
        let next = (later.timestamp(), "work".to_owned());
        let wide = queue_label(Some(&next), now, 80, false);
        assert!(wide.contains(&later.format("%d %b %H:%M:%S").to_string()));
        assert!(wide.contains("25:01:01 · account work"));
        assert_eq!(
            queue_label(Some(&next), now, 24, true),
            "in queue · 25:01:01"
        );
        let final_minute = later - chrono::Duration::seconds(23);
        assert_eq!(
            queue_label(Some(&next), final_minute, 18, false),
            "in queue · 00:23"
        );
        assert_eq!(
            queue_label(Some(&next), later + chrono::Duration::seconds(1), 18, false),
            "in queue · 00:00"
        );
    }
    #[test]
    fn never_wraps_even_in_split_panes() {
        for width in 1..85 {
            for height in [1, 2, 24] {
                let f = Frame {
                    width,
                    height,
                    tick: 0,
                    color: false,
                    icons: true,
                    light: false,
                    ms: 0,
                };
                for action in [
                    Action::Hidden,
                    Action::Checking,
                    Action::Queued {
                        next: None,
                        low_balance: false,
                    },
                    Action::Queued {
                        next: None,
                        low_balance: true,
                    },
                    Action::Queued {
                        next: Some((Local::now().timestamp() + 450, "2".into())),
                        low_balance: true,
                    },
                    Action::Switching {
                        from: "1".into(),
                        to: "long-profile-name".into(),
                    },
                ] {
                    let rows = f.rows(&action, true);
                    assert!(rows.len() <= height.min(2));
                    assert!(
                        rows.iter()
                            .all(|r| r.width() < width && !r.contains('\x1b'))
                    );
                }
                assert!(
                    f.rows(&Action::Checking, false)
                        .iter()
                        .all(|row| !row.contains("no-sleep"))
                );
            }
        }
    }
    #[test]
    fn a_switch_spends_only_the_existing_grace() {
        let start = Instant::now();
        for (duration, reveal) in [(0, 0), (300, 100), (2000, 640), (6000, 640)] {
            let grace = Grace::new(start, Duration::from_millis(duration));
            assert_eq!(grace.reveal_route - start, Duration::from_millis(reveal));
            assert_eq!(grace.end - start, Duration::from_millis(duration));
        }
    }

    #[test]
    fn motion_keeps_the_same_text_and_fits_the_pane() {
        let sgr = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
        for width in 1..85 {
            for (from, to) in [("1", "2"), ("design", "staging"), ("12", "34")] {
                let action = Action::Switching {
                    from: from.into(),
                    to: to.into(),
                };
                for action in [&Action::Checking, &action] {
                    let mut frames = HashSet::new();
                    let mut labels = HashSet::new();
                    for ms in [0, 160, 320, 480, 600, 1260, 1730] {
                        let f = Frame {
                            width,
                            height: 1,
                            tick: 0,
                            color: true,
                            icons: false,
                            light: true,
                            ms,
                        };
                        for row in f.rows(action, true) {
                            assert!(row.ends_with("\x1b[0m"));
                            let label = sgr.replace_all(&row, "").into_owned();
                            assert!(!label.contains(['\x1b', '\r', '\n']));
                            assert!(label.width() < width, "{width}: {label:?}");
                            labels.insert(label);
                            frames.insert(row);
                        }
                    }
                    assert!(labels.len() <= 1);
                    if width >= 42 {
                        assert!(frames.len() > 3);
                        let text = match action {
                            Action::Checking => "◷  checking accounts".into(),
                            _ => format!("✦  switching  {from} ───────→ {to}"),
                        };
                        assert!(labels.contains(&text));
                    }
                }
            }
        }
    }

    #[test]
    fn full_clock_cycle() {
        let frames: Vec<_> = (0..=288)
            .map(|tick| {
                Frame {
                    width: 80,
                    height: 10,
                    tick,
                    icons: true,
                    light: false,
                    ms: 0,
                    color: false,
                }
                .rows(&Action::Checking, true)
            })
            .collect();
        assert_eq!(frames[0], frames[288]);
        for (i, count) in [(0, 12), (1, 288)] {
            assert_eq!(
                frames
                    .iter()
                    .map(|rows| &rows[i])
                    .collect::<HashSet<_>>()
                    .len(),
                count
            );
        }
    }
}
