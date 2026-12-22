//! A single transient frame between clients. Never clear the user's main buffer.
mod light;

use super::{ENTER, EXIT, clean, clip, color, err, interactive, size, title};
use crate::{
    activity::LOW_SHORT,
    operations::WaitFor,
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
// Keep these counts in sync with assets/build_motion.py.
const POUR_FRAMES: u32 = 16;
const TURN_FRAMES: u32 = 32;
const FRAMES: u32 = 36;
const PERIOD_MS: u64 = FRAMES as u64 * MOTION.as_millis() as u64;
const REVEAL: Duration = Duration::from_millis(280);
const TITLE_TIME: Duration = Duration::from_secs(3);
const MOON_LEAD: Duration = Duration::from_millis(160);
const INTRO: Duration = Duration::from_millis(760);
const CONFIRM: Duration = Duration::from_millis(800);

#[derive(Clone, Copy, PartialEq)]
enum Power {
    Hidden,
    Pending,
    Active,
    Unavailable,
}

struct Opening {
    auto: bool,
    route: Option<Action>,
}

// In Rio and Kitty, freeze the last Relay frame across the two screen changes.
// Codex ends synchronized output with its first paint. Explicitly unwind
// after the child exits, including errors before its first paint or spawn.
// Never write into an active client or wait for a terminal reply.
pub struct Handoff(bool);

impl Drop for Handoff {
    fn drop(&mut self) {
        if self.0 {
            err("\x1b[?2026l");
        }
    }
}

#[derive(Clone, Default, PartialEq)]
enum Action {
    #[default]
    Hidden,
    Checking,
    Selected(String),
    Queued {
        next: Option<(i64, String)>,
        low_balance: bool,
    },
    Switching {
        from: String,
        to: String,
    },
}

impl Action {
    fn cadence(&self) -> Duration {
        if matches!(self, Self::Queued { .. }) {
            TICK
        } else {
            MOTION
        }
    }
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

fn direct_hud() -> bool {
    let rio = env::var("TERM_PROGRAM").is_ok_and(|s| s.eq_ignore_ascii_case("rio"))
        || matches!(env::var("TERM").as_deref(), Ok("rio" | "xterm-rio"));
    (kitty() || rio) && env::var_os("TMUX").is_none() && env::var_os("STY").is_none()
}

#[derive(Clone, Copy, PartialEq)]
enum Icons {
    Unicode,
    V4,
    Motion,
}

impl Icons {
    fn detect() -> Self {
        match env::var("CODEX_HUD_FONT").as_deref() {
            Ok("motion") => Self::Motion,
            Ok("1") => Self::V4,
            Err(_) if kitty() && home().join("Library/Fonts/CodexHUDv4.ttf").is_file() => Self::V4,
            _ => Self::Unicode,
        }
    }

    fn moon(self, ms: u64) -> char {
        let frame = motion_frame(ms);
        match self {
            Self::Motion => char::from_u32(0xea40 + frame).unwrap(),
            Self::V4 => char::from_u32(0xe900 + frame / 3).unwrap(),
            Self::Unicode => '☾',
        }
    }

    fn star(self, ms: u64) -> char {
        if self == Self::Motion {
            char::from_u32(0xea64 + motion_frame(ms)).unwrap()
        } else {
            '✦'
        }
    }

    // Motion repeats 48 hourglass poses across the 288 classic clock slots.
    // An older symbol map still draws a valid dial for every tick.
    fn clock(self, tick: u64) -> char {
        if self == Self::Unicode {
            ['◷', '◶', '◵', '◴'][tick as usize % 4]
        } else {
            char::from_u32(0xe910 + (tick % 288) as u32).unwrap()
        }
    }
}

fn motion_frame(ms: u64) -> u32 {
    ((ms % PERIOD_MS) / MOTION.as_millis() as u64) as u32
}

// Return the current pose and time left in it from the same sample. A late
// wakeup shortens the next wait instead of shifting the rest of the cycle.
fn frame_at(elapsed: Duration, period: Duration) -> (u64, Duration) {
    let tick = elapsed.as_nanos() / period.as_nanos();
    let offset = elapsed.as_nanos() % period.as_nanos();
    (tick as u64, period - Duration::from_nanos(offset as u64))
}

fn hourglass(elapsed: Duration, queued: bool) -> (u64, Duration) {
    // Only the turn needs the faster cadence. A queue cycle is still 2 s
    // of falling sand followed by a 1 s turn, including fractional ticks.
    let (pour, turn) = if queued {
        (TICK, TICK / 4)
    } else {
        (MOTION, MOTION / 2)
    };
    let drain = pour * POUR_FRAMES;
    let cycle = drain + turn * TURN_FRAMES;
    let (round, left) = frame_at(elapsed, cycle);
    let phase = cycle - left;
    let base = round * u64::from(POUR_FRAMES + TURN_FRAMES);
    if phase < drain {
        let (frame, delay) = frame_at(phase, pour);
        (base + frame, delay)
    } else {
        let (frame, delay) = frame_at(phase - drain, turn);
        (base + u64::from(POUR_FRAMES) + frame, delay)
    }
}

// Quantize both timestamps before subtracting them. A switch can start
// between ticks and must not make the star repeat or skip the next pose.
fn action_ms(screen: Duration, start: Duration, cadence: Duration) -> u64 {
    let tick = cadence.as_millis();
    let steps = (screen.as_millis() / tick).saturating_sub(start.as_millis() / tick);
    (steps * tick) as u64
}

struct Frame {
    width: usize,
    height: usize,
    // The moon keeps its phase across actions. The lower row starts its own sweep.
    screen_ms: u64,
    clock_tick: u64,
    color: bool,
    icons: Icons,
    light: bool,
    ms: u64,
}
impl Frame {
    fn rows(&self, action: &Action, power: Power) -> Vec<String> {
        let mut rows = Vec::with_capacity(2);
        if self.width <= 1 {
            return rows;
        }
        let with_icon = self.width > 13;
        let available = self.width.saturating_sub(if with_icon { 4 } else { 1 });
        let fit = |text: &str, short: &str| {
            clip(
                if text.width() > available {
                    short
                } else {
                    text
                },
                available,
            )
        };
        let line = |icon: char, text: &str, short: &str, tint: u8| {
            let text = fit(text, short);
            let row = if with_icon {
                format!("{icon}  {text}")
            } else {
                text
            };
            if self.color {
                format!("\x1b[{tint}m{row}\x1b[0m")
            } else {
                row
            }
        };
        if power != Power::Hidden && (self.height > 1 || matches!(action, Action::Hidden)) {
            let moon = self.icons.moon(self.screen_ms);
            let full = "no-sleep active";
            let short = "no-sleep";
            rows.push(match power {
                Power::Pending => line(moon, "no-sleep mode …", "no-sleep …", 37),
                Power::Active if self.light => {
                    light::active(with_icon.then_some(moon), &fit(full, short), self.screen_ms)
                }
                Power::Active => line(moon, full, short, 32),
                Power::Unavailable => line('○', "no-sleep off", "sleep off", 33),
                Power::Hidden => unreachable!(),
            });
        }
        let star = self.icons.star(self.ms);
        if let Action::Selected(account) = action {
            let full = format!("account {account} selected");
            let compact = format!("account {account}");
            if self.light && with_icon && full.width() <= available {
                rows.push(light::selected(star, account, self.ms));
            } else {
                let short = if compact.width() <= available {
                    &compact
                } else {
                    account
                };
                rows.push(line(star, &full, short, 36));
            }
        } else if let Action::Switching { from, to } = action {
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
                && let Some(glow) = light::switching(star, from, to, self.width, self.ms)
            {
                rows.push(glow);
            } else {
                rows.push(line(star, &label, short, 36));
            }
        } else if !matches!(action, Action::Hidden) {
            let clock = self.icons.clock(self.clock_tick);
            let waiting = |text: &str, short: &str, sweep| {
                if self.light {
                    light::waiting(with_icon.then_some(clock), &fit(text, short), sweep)
                } else {
                    line(clock, text, short, 33)
                }
            };
            if let Action::Queued { next, low_balance } = action {
                let label = queue_label(next.as_ref(), Local::now(), available, *low_balance);
                rows.push(waiting(&label, "in queue", None));
            } else {
                let label = "checking accounts";
                let sweep = (with_icon && label.width() <= available).then_some(self.ms);
                rows.push(waiting(label, "checking", sweep));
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

pub struct Status {
    pub enabled: bool,
    pub awake: bool,
    inline: bool,
    direct: bool,
    project: String,
    icons: Icons,
    color: bool,
    light: bool,
    action: Action,
    pending_route: Option<Action>,
    opening: Option<Opening>,
    unavailable: bool,
    since: Instant,
    screen_started: Instant,
    next_frame: Instant,
    grace: Option<Grace>,
    previous: Option<(usize, usize, Vec<String>)>,
    settle_title: Option<(Instant, String)>,
}
impl Status {
    pub fn new(enabled: bool, inline: bool, project: String) -> Self {
        let enabled = enabled && interactive() && io::stderr().is_terminal();
        let now = Instant::now();
        let direct = enabled && direct_hud();
        let color = color();
        Self {
            enabled,
            awake: false,
            inline,
            direct,
            project,
            icons: if enabled {
                Icons::detect()
            } else {
                Icons::Unicode
            },
            color,
            light: enabled
                && color
                && (direct
                    || matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"))),
            action: Action::Hidden,
            pending_route: None,
            opening: None,
            unavailable: false,
            since: now,
            screen_started: now,
            next_frame: now,
            grace: None,
            previous: None,
            settle_title: None,
        }
    }
    pub fn visible(&self) -> bool {
        self.previous.is_some()
    }

    // The account probe runs under the animation. Requesting no-sleep alone
    // never displays the confirmed green moon or changes the power setting.
    pub fn begin(&mut self, auto: bool) {
        if self.direct && !self.inline {
            self.opening = Some(Opening { auto, route: None });
            self.checking();
        }
    }

    fn confirm(&mut self, account: &str) -> Result<()> {
        if self.opening.is_none() {
            return Ok(());
        }
        if self.visible() && matches!(self.action, Action::Checking) {
            self.hold_until(self.screen_started + INTRO)?;
        }
        let Some(opening) = self.opening.take() else {
            return Ok(());
        };
        self.unavailable = opening.auto && !self.awake;
        self.show(
            opening
                .route
                .unwrap_or_else(|| Action::Selected(clean(account))),
        );
        self.hold_until(self.since + CONFIRM)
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
        if let Some(opening) = &mut self.opening {
            opening.route = Some(action);
            return;
        }
        // Reuse the normal grace whenever possible. A late result still
        // gets one readable frame on the same screen, including after a queue.
        if self.direct
            && !self.inline
            && self.visible()
            && let Some(grace) = &mut self.grace
            && grace.end > grace.reveal_route
        {
            grace.end = grace
                .end
                .max(Instant::now().max(grace.reveal_route) + CONFIRM);
            self.show(action);
            return;
        }
        // Keep the title fallback for an explicitly skipped transition.
        if self.direct && self.grace.is_none_or(|g| g.end < Instant::now() + REVEAL) {
            self.pending_route = Some(action);
        } else {
            self.show(action);
        }
    }

    // Probing and transfer preparation share the post-limit grace.
    pub fn after_limit(&mut self, duration: Duration) {
        self.unavailable = false;
        self.grace = Some(Grace::new(Instant::now(), duration));
        if !self.direct || duration >= REVEAL {
            self.checking();
        }
    }

    fn until_next_frame(&self) -> Duration {
        self.next_frame.saturating_duration_since(Instant::now())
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
                    self.until_next_frame()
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
        let (width, height) = size();
        let (action, since) = if now < self.since {
            (&Action::Checking, self.screen_started)
        } else {
            (&self.action, self.since)
        };
        let power = if self.awake {
            Power::Active
        } else if self.unavailable {
            Power::Unavailable
        } else if self.opening.as_ref().is_some_and(|o| o.auto)
            && matches!(action, Action::Checking)
        {
            Power::Pending
        } else {
            Power::Hidden
        };
        let lead = self.direct
            && !self.inline
            && height > 1
            && power != Power::Hidden
            && matches!(action, Action::Checking);
        let screen = now.duration_since(self.screen_started);
        let reveal = if lead { since + MOON_LEAD } else { since };
        let (clock_tick, delay) = if self.icons == Icons::Motion
            && matches!(action, Action::Checking | Action::Queued { .. })
            && width > 13
            && now >= reveal
        {
            hourglass(now - reveal, matches!(action, Action::Queued { .. }))
        } else {
            let cadence = if self.light || self.icons == Icons::Motion {
                action.cadence()
            } else {
                TICK
            };
            (frame_at(screen, TICK).0, frame_at(screen, cadence).1)
        };
        self.next_frame = now + delay;
        let frame = Frame {
            width,
            height: if self.inline { 1 } else { height },
            screen_ms: screen.as_millis() as u64,
            clock_tick,
            color: self.color,
            icons: self.icons,
            light: self.light,
            ms: action_ms(
                screen,
                reveal.saturating_duration_since(self.screen_started),
                action.cadence(),
            ),
        };
        let mut rows = frame.rows(action, power);
        if now < reveal && rows.len() == 2 {
            rows[1].clear();
        }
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
            // Only repaint changed rows, without clearing the screen between frames.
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
        self.pending_route = None;
        self.action = Action::Hidden;
    }

    pub fn hold_until(&mut self, end: Instant) -> Result<()> {
        // A frame due at the boundary belongs to the next action.
        while self.visible() && self.next_frame < end {
            pause(self.until_next_frame())?;
            if Instant::now() >= end {
                return Ok(());
            }
            self.draw();
        }
        pause(end.saturating_duration_since(Instant::now()))
    }

    pub fn finish_preparation(&mut self, account: &str) -> Result<()> {
        self.confirm(account)?;
        if let Some(grace) = self.grace {
            self.hold_until(grace.end)?;
            self.grace = None;
        }
        Ok(())
    }

    pub fn before_client(&mut self, account: &str) -> Handoff {
        let handoff = Handoff(self.direct && !self.inline && self.visible());
        if handoff.0 {
            err("\x1b[?2026h");
        }
        let regular = format!("codex · {account} · {}", self.project);
        // A transition shown on the terminal needs no second copy in the title.
        if let Some(Action::Switching { from, to }) = self.pending_route.take() {
            title(&format!("codex · {from} → {to} · {}", self.project));
            self.settle_title = Some((Instant::now() + TITLE_TIME, regular));
        } else {
            title(&regular);
        }
        self.close();
        handoff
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
    // The client still owns the screen. Use only the window title.
    pub fn finishing(&mut self, account: &str, remaining: Option<(WaitFor, u64)>) {
        if self.enabled {
            // A short-lived handoff title must not overwrite the countdown.
            self.settle_title = None;
            let suffix = remaining.map_or_else(
                || self.project.clone(),
                |(reason, s)| {
                    let label = match reason {
                        WaitFor::Commands => "waiting for commands",
                        WaitFor::Confirmation => "awaiting confirmation",
                    };
                    format!("limit · {}:{:02} max · {label}", s / 60, s % 60)
                },
            );
            title(&format!("codex · {account} · {suffix}"));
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

// Let the preview show one whole turn. A real launch never waits for it.
fn demo_check(hud: &mut Status, duration: Duration) -> Result<()> {
    hud.checking();
    let duration = if hud.icons == Icons::Motion {
        MOON_LEAD + MOTION * (POUR_FRAMES + 1) + (MOTION / 2) * TURN_FRAMES
    } else {
        duration
    };
    hud.hold_until(hud.screen_started + duration)
}

pub fn demo_start() -> Result<i32> {
    let mut hud = Status::new(true, false, "~".into());
    if !hud.enabled {
        writeln!(
            io::stdout(),
            "☾  no-sleep active\n◷  checking accounts\n✦  account 12 selected"
        )?;
        return Ok(0);
    }
    hud.opening = Some(Opening {
        auto: true,
        route: None,
    });
    demo_check(&mut hud, Duration::from_millis(1200))?;
    hud.awake = true;
    hud.confirm("12")?;
    Ok(0)
}

pub fn demo(queue: bool) -> Result<i32> {
    let hud = Status::new(true, false, "web".into());
    if !hud.enabled {
        let f = Frame {
            width: 80,
            height: 2,
            screen_ms: 0,
            clock_tick: 0,
            color: false,
            icons: Icons::Unicode,
            light: false,
            ms: 0,
        };
        let mut lines = f.rows(&Action::Checking, Power::Active);
        if queue {
            lines.extend(f.rows(
                &Action::Queued {
                    next: None,
                    low_balance: false,
                },
                Power::Hidden,
            ));
        }
        lines.extend(f.rows(&sample_switch(), Power::Hidden));
        writeln!(io::stdout(), "{}", lines.join("\n"))?;
        return Ok(0);
    }
    // Only use a temporary title where we can save and restore the old one.
    let preview_title = hud.direct;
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
    if hud.direct {
        title("codex · 2 · web");
    }
    demo_check(&mut hud, Duration::from_millis(1350))?;
    if queue {
        hud.queued(
            Some(&((Local::now().timestamp() + 3) as f64, "3".into())),
            false,
        );
        hud.hold_until(hud.since + Duration::from_secs(3))?;
    }
    hud.show(sample_switch());
    hud.hold_until(Instant::now() + Duration::from_millis(1850))?;
    if hud.direct {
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
                    screen_ms: 0,
                    clock_tick: 0,
                    color: false,
                    icons: Icons::V4,
                    light: false,
                    ms: 0,
                };
                for action in [
                    Action::Hidden,
                    Action::Selected("very-long-profile-name".into()),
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
                    let rows = f.rows(&action, Power::Active);
                    assert!(rows.len() <= height.min(2));
                    assert!(
                        rows.iter()
                            .all(|r| r.width() < width && !r.contains('\x1b'))
                    );
                }
                assert!(
                    f.rows(&Action::Checking, Power::Hidden)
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
                            screen_ms: 0,
                            clock_tick: 0,
                            color: true,
                            icons: Icons::Unicode,
                            light: true,
                            ms,
                        };
                        for row in f.rows(action, Power::Active) {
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
    fn uneven_wakeups_do_not_skip_the_star_after_a_late_switch() {
        let start = Duration::from_millis(1202);
        for (i, ms) in [1202, 1245, 1281, 1322, 1364, 1400, 1445]
            .into_iter()
            .enumerate()
        {
            let elapsed = action_ms(Duration::from_millis(ms), start, MOTION);
            assert_eq!(motion_frame(elapsed), i as u32);
        }
        assert_eq!(action_ms(Duration::ZERO, MOON_LEAD, MOTION), 0);
    }

    #[test]
    fn the_moon_never_resets_when_the_lower_row_changes() {
        let strip = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
        let mut moons = HashSet::new();
        let mut stars = HashSet::new();
        for i in 0..FRAMES {
            let ms = i as u64 * MOTION.as_millis() as u64;
            let f = Frame {
                width: 80,
                height: 2,
                screen_ms: ms + 480,
                clock_tick: 0,
                color: true,
                icons: Icons::Motion,
                light: true,
                ms,
            };
            let rows = f.rows(&sample_switch(), Power::Active);
            let selected = f.rows(&Action::Selected("3".into()), Power::Active);
            assert_eq!(rows[0], selected[0]);
            assert_eq!(rows[0], f.rows(&Action::Checking, Power::Active)[0]);
            assert!(rows[0].ends_with("\x1b[38;2;158;206;106mno-sleep active\x1b[0m"));
            let moon = strip.replace_all(&rows[0], "").chars().next().unwrap();
            let star = strip.replace_all(&rows[1], "").chars().next().unwrap();
            assert_eq!(moon as u32, 0xea40 + (i + 12) % FRAMES);
            assert_eq!(star as u32, 0xea64 + i);
            assert_eq!(
                star,
                strip.replace_all(&selected[1], "").chars().next().unwrap()
            );
            moons.insert(moon);
            stars.insert(star);
        }
        assert_eq!((moons.len(), stars.len()), (36, 36));
        assert_eq!(Icons::Motion.moon(PERIOD_MS), Icons::Motion.moon(0));
        assert_eq!(Icons::Motion.star(PERIOD_MS), Icons::Motion.star(0));
    }

    #[test]
    fn checking_and_queue_share_one_tint_even_in_narrow_panes() {
        let queue = Action::Queued {
            next: None,
            low_balance: false,
        };
        let apricot = "\x1b[38;2;255;181;112m";
        for width in [10, 16, 80] {
            let mut frame = Frame {
                width,
                height: 1,
                screen_ms: 360,
                clock_tick: 9,
                color: true,
                icons: Icons::Motion,
                light: true,
                ms: 360,
            };
            let check = frame.rows(&Action::Checking, Power::Hidden);
            let wait = frame.rows(&queue, Power::Hidden);
            assert!(check[0].starts_with(apricot) && wait[0].starts_with(apricot));
            assert_eq!(check[0].matches("\x1b[38;").count() > 1, width == 80);
            assert_eq!(wait[0].matches("\x1b[38;").count(), 1);
            frame.light = false;
            assert!(frame.rows(&queue, Power::Hidden)[0].starts_with("\x1b[33m"));
            frame.color = false;
            assert_eq!(
                wait[0],
                format!("{apricot}{}\x1b[0m", frame.rows(&queue, Power::Hidden)[0])
            );
        }
    }

    #[test]
    fn hourglass_keeps_the_pour_speed_and_uses_all_32_turn_poses() {
        let queue = Action::Queued {
            next: None,
            low_balance: false,
        };
        for (action, pour, turn, period) in [
            (Action::Checking, MOTION, Duration::from_millis(20), 1280),
            (queue, TICK, Duration::from_micros(31_250), 3000),
        ] {
            let queued = matches!(action, Action::Queued { .. });
            let mut elapsed = Duration::ZERO;
            for i in 0..=288 {
                if i % 48 == 0 {
                    assert_eq!(elapsed, Duration::from_millis(i / 48 * period));
                }
                let (clock_tick, delay) = hourglass(elapsed, queued);
                assert_eq!(delay, if i % 48 < 16 { pour } else { turn });
                let late = Duration::from_millis(3);
                assert_eq!(
                    hourglass(elapsed + late, queued),
                    (clock_tick, delay - late)
                );
                let frame = Frame {
                    width: 80,
                    height: 1,
                    screen_ms: 1351 + elapsed.as_millis() as u64,
                    clock_tick,
                    icons: Icons::Motion,
                    light: false,
                    color: false,
                    ms: elapsed.as_millis() as u64,
                };
                let rows = frame.rows(&action, Power::Hidden);
                let (icon, label) = rows[0].split_once("  ").unwrap();
                assert_eq!(icon.width(), 1);
                assert_eq!(icon.chars().next().unwrap() as u64, 0xe910 + i % 288);
                assert!(label.starts_with("in queue") || label == "checking accounts");
                elapsed += delay;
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
                    screen_ms: tick * TICK.as_millis() as u64,
                    clock_tick: tick,
                    icons: Icons::V4,
                    light: false,
                    ms: 0,
                    color: false,
                }
                .rows(&Action::Checking, Power::Active)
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
