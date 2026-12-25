//! The disk's angle follows monotonic time. Account events alone change its
//! speed or trigger collapse, independently of the duration of an orbit.
use super::label::Action;
use crate::ui::{self, terminal_size};
use codex_relay::cinder::{
    self, FPS, SECONDS,
    screen::{Color, SPIN, Style, Surface},
};
use std::{
    env,
    time::{Duration, Instant},
};

pub(super) const REVEAL: Duration = Duration::from_millis(760);
pub(super) const CONFIRM: Duration = Duration::from_millis(800);
const SLOW: usize = FPS * 2 / 3;
const NANOS_PER_SECOND: u128 = 1_000_000_000;

fn color_mode() -> Color {
    if !ui::color() {
        Color::Mono
    } else if matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"))
        || env::var("TERM_PROGRAM").is_ok_and(|s| s.eq_ignore_ascii_case("ghostty"))
        || env::var("TERM").is_ok_and(|s| s.contains("ghostty") || s.contains("direct"))
    {
        Color::Rgb
    } else if env::var("TERM").is_ok_and(|s| s.contains("256color"))
        || env::var("TERM_PROGRAM").as_deref() == Ok("Apple_Terminal")
    {
        Color::Grayscale
    } else {
        Color::Mono
    }
}

struct Clock {
    start: Instant,
    queued: Option<Instant>,
    closing: Option<(Instant, Duration)>,
}

impl Clock {
    fn new(start: Instant) -> Self {
        Self {
            start,
            queued: None,
            closing: None,
        }
    }

    // Keep the fractional frame across rate changes. Scheduling relative to
    // queue entry instead can put every wakeup near a frame boundary.
    fn orbit(&self, now: Instant) -> u128 {
        let end = self.closing.map_or(now, |(at, _)| at);
        let waiting = self
            .queued
            .map_or(Duration::ZERO, |at| end.saturating_duration_since(at));
        let normal = now.duration_since(self.start).saturating_sub(waiting);
        normal.as_nanos() * FPS as u128 + waiting.as_nanos() * SLOW as u128
    }

    fn pose(&self, now: Instant) -> (usize, f32) {
        let elapsed = now.duration_since(self.start);
        let tick = (self.orbit(now) / NANOS_PER_SECOND % (SECONDS as usize * FPS) as u128) as usize;
        let phase = if let Some((at, duration)) = self.closing {
            cinder::collapse(now.duration_since(at).div_duration_f32(duration))
        } else if elapsed < REVEAL {
            cinder::reveal(elapsed.div_duration_f32(REVEAL))
        } else {
            0.
        };
        (tick, phase)
    }

    fn next(&self, now: Instant) -> Instant {
        let fps = if self.queued.is_some() && self.closing.is_none() {
            SLOW
        } else {
            FPS
        };
        // Round up so the deadline always lands inside the next frame.
        let remaining = NANOS_PER_SECOND - self.orbit(now) % NANOS_PER_SECOND;
        now + Duration::from_nanos(remaining.div_ceil(fps as u128) as u64)
    }
}

pub(super) struct Animation {
    clock: Clock,
    surface: Option<Surface>,
    last_title: String,
    mode: Color,
}

impl Animation {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            clock: Clock::new(now),
            surface: None,
            last_title: String::new(),
            mode: color_mode(),
        }
    }

    pub(super) fn revealed(&self) -> Instant {
        self.clock.start + REVEAL
    }

    pub(super) fn collapse(&mut self, start: Instant, duration: Duration) {
        self.clock.closing = Some((start, duration));
    }

    pub(super) fn draw(
        &mut self,
        now: Instant,
        action: &Action,
        since: Instant,
        project: &str,
    ) -> Instant {
        if matches!(action, Action::Queued { .. }) {
            self.clock.queued.get_or_insert(now);
        }
        let size = terminal_size();
        if self.surface.as_ref().is_none_or(|s| s.size != size) {
            self.surface = Some(Surface::cinder(size, self.mode));
        }
        let surface = self.surface.as_mut().unwrap();
        let (tick, phase) = self.clock.pose(now);
        let exposure = cinder::blackout(phase);
        let orbit = tick as f32 / FPS as f32;
        let draw = |canvas: &mut cinder::render::Canvas| cinder::draw(canvas, orbit, phase, 1.);
        if surface.has_art() {
            if phase == 0. {
                surface.sample(tick, draw);
            } else {
                draw(&mut surface.canvas);
            }
        }
        let elapsed = now.duration_since(self.clock.start);
        let title = if exposure == 0. {
            "codex-relay".to_owned()
        } else {
            let spinner = SPIN[elapsed.as_millis() as usize / 100 % SPIN.len()];
            format!("{spinner} {}", action.title(project))
        };
        if title != self.last_title {
            ui::title(&title);
            self.last_title = title;
        }
        let age = now.duration_since(since);
        let caption = action.caption(size.width.saturating_sub(1), age.as_secs());
        let style = Style::sky_white(&caption, age.as_secs_f32(), exposure);
        let mut out = String::with_capacity(12_000);
        out.push_str("\x1b[?2026h");
        surface.encode(&mut out, &style);
        out.push_str("\x1b[0m\x1b[?2026l");
        ui::err(&out);
        self.clock.next(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_deadlines_follow_the_orbit_despite_wakeup_jitter() {
        let start = Instant::now();
        for offset_ms in [0, 14, 16, 19, 41, 83, 971] {
            let queued = start + Duration::from_millis(offset_ms);
            let mut clock = Clock::new(start);
            clock.queued = Some(queued);
            let mut now = queued;
            let initial = clock.pose(now).0;
            for frame in 1..=720 {
                let delay = Duration::from_millis(if frame % 2 == 1 { 6 } else { 0 });
                now = clock.next(now) + delay;
                assert_eq!(
                    clock.pose(now).0,
                    (initial + frame) % (SECONDS as usize * FPS),
                    "queue entered at {offset_ms} ms, frame {frame}"
                );
            }
        }
    }

    #[test]
    fn queue_never_fades_or_jumps_when_the_result_arrives() {
        let now = Instant::now();
        let mut clock = Clock::new(now);
        assert_eq!(cinder::blackout(clock.pose(now).1), 0.);
        let waiting = now + Duration::from_millis(971);
        let initial = clock.pose(waiting);
        clock.queued = Some(waiting);
        assert_eq!(clock.pose(waiting), initial);
        for secs in [0, 1, 12, 18, 36, 86_400] {
            let at = waiting + Duration::from_secs(secs);
            let (tick, phase) = clock.pose(at);
            assert_eq!(tick, (initial.0 + secs as usize * SLOW) % 360);
            assert_eq!(phase, 0.);
            assert_eq!(cinder::blackout(phase), 1.);
        }
        let found = waiting + Duration::from_millis(86_430_746);
        let tick = clock.pose(found).0;
        clock.closing = Some((found, CONFIRM));
        assert_eq!(clock.pose(found).0, tick);
        assert_eq!(cinder::blackout(clock.pose(found + CONFIRM).1), 0.);
        assert_eq!(
            cinder::blackout(clock.pose(found + Duration::from_secs(30)).1),
            0.
        );
    }
}
