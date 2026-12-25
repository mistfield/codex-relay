//! Separate process started only when lid protection is active. Sample the
//! built-in panel while open to avoid saving a dimmed reading during closure.
use super::{LID, mac, quiet, state};
use crate::runtime;
use anyhow::Result;
use std::{
    collections::VecDeque,
    fs,
    path::Path,
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

const BRIGHTNESS: &str = ".saved-brightness";
#[derive(Default)]
struct Readings(VecDeque<(Instant, f32)>);
impl Readings {
    fn add(&mut self, at: Instant, b: f32, lookback: Duration) {
        if !b.is_finite() || !(0.03..=1.).contains(&b) {
            return;
        }
        self.0.push_back((at, b));
        let window = (lookback * 3).max(Duration::from_secs(8));
        while self.0.len() > 1 && at.duration_since(self.0[0].0) > window {
            self.0.pop_front();
        }
    }
    fn before(&self, at: Instant, lookback: Duration) -> Option<f32> {
        self.0
            .iter()
            .rev()
            .find(|(time, _)| at.duration_since(*time) >= lookback)
            .or_else(|| self.0.front())
            .map(|(_, v)| *v)
    }
}
fn saved(dir: &Path) -> Option<f32> {
    String::from_utf8(runtime::read_small(&dir.join(BRIGHTNESS), 80).ok()?)
        .ok()?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| (0.0..=1.).contains(v))
}
pub fn restore(dir: &Path) {
    if let Some(v) = saved(dir)
        && let Some(panel) = mac::displays().0
        && !mac::asleep(panel)
    {
        if mac::brightness(panel).is_some_and(|b| b < v - 0.03) {
            mac::set(panel, v);
        }
        let _ = runtime::remove(&dir.join(BRIGHTNESS));
    }
}
fn dim(panel: Option<u32>, external: bool, may_dim: bool) {
    if !external && !panel.is_some_and(mac::asleep) {
        let _ = runtime::capture(
            Command::new("/usr/bin/pmset").arg("displaysleepnow"),
            Duration::from_secs(3),
        );
    }
    if may_dim
        && let Some(id) = panel
        && !mac::asleep(id)
        && mac::brightness(id).is_some_and(|b| b > 0.005)
    {
        mac::set(id, 0.);
    }
}
fn wake(dir: &Path) {
    if let Ok(mut child) =
        quiet(Command::new("/usr/bin/caffeinate").args(["-u", "-t", "1"])).spawn()
    {
        let _ = child.wait();
    }
    let until = Instant::now() + Duration::from_secs(3);
    while runtime::signal() == 0 && Instant::now() < until {
        if let Some(id) = mac::displays().0
            && !mac::asleep(id)
        {
            if let Some(value) = saved(dir) {
                mac::set(id, value);
                thread::sleep(Duration::from_millis(300));
                mac::set(id, value);
                let _ = runtime::remove(&dir.join(BRIGHTNESS));
            }
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn run(dir: &Path) -> Result<()> {
    let file = dir.join(LID);
    // Wait for the parent to publish our PID. Only the registered process
    // may touch this display. Do not take over someone else's watcher.
    for _ in 0..20 {
        if super::pid(&file) == Some(process::id() as i32) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let poll = runtime::env_secs("CODEX_NOSLEEP_POLL_SEC", 0.4)
        .clamp(Duration::from_millis(100), Duration::from_secs(5));
    let reassert = runtime::env_secs("CODEX_NOSLEEP_REASSERT_SEC", 1.6);
    let grace = runtime::env_secs("CODEX_NOSLEEP_AUTOEXIT_SEC", 5.);
    let lookback = runtime::env_secs("CODEX_NOSLEEP_PRECLOSE_LOOKBACK_SEC", 2.5);
    let mut samples = Readings::default();
    let mut closed_at = None;
    let mut disabled_at = None;
    let mut check_clients = Instant::now() + Duration::from_secs(15);
    while runtime::signal() == 0 && super::pid(&file) == Some(process::id() as i32) {
        let at = Instant::now();
        if at >= check_clients {
            if super::deferred::recover(dir) {
                break;
            }
            check_clients = at + Duration::from_secs(15);
        }
        if state() != Some(true) {
            if disabled_at.get_or_insert(at).elapsed() >= grace {
                break;
            }
            let _ = runtime::pause(poll);
            continue;
        }
        disabled_at = None;
        if let Some(closed) = mac::property(c"AppleClamshellState") {
            let (panel, external) = mac::displays();
            if closed {
                if closed_at.is_none()
                    && saved(dir).is_none()
                    && let Some(v) = samples.before(at, lookback)
                {
                    let _ = runtime::write_private(&dir.join(BRIGHTNESS), format!("{v:.4}\n"));
                }
                if closed_at.is_none_or(|t: Instant| t.elapsed() >= reassert) {
                    dim(panel, external, saved(dir).is_some());
                    closed_at = Some(at);
                }
            } else if closed_at.take().is_some() {
                wake(dir);
                samples = Readings::default();
            } else if let Some(id) = panel
                && !mac::asleep(id)
                && let Some(v) = mac::brightness(id)
            {
                samples.add(at, v, lookback);
            }
        }
        let _ = runtime::pause(poll);
    }
    if super::pid(&file) == Some(process::id() as i32) {
        restore(dir);
        let _ = fs::remove_file(file);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chooses_a_reading_from_before_the_lid_started_closing() {
        let start = Instant::now();
        let lag = Duration::from_millis(2500);
        let mut samples = Readings::default();
        for (i, v) in [0.4, 0.7, 0.3, 0.1, 0.0].into_iter().enumerate() {
            samples.add(start + Duration::from_secs(i as u64), v, lag);
        }
        assert_eq!(
            samples.before(start + Duration::from_secs(4), lag),
            Some(0.7)
        );
    }
}
