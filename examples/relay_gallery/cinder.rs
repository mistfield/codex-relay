//! A limit starts the preview. Only an account selection can end it.
//! Both events are simulated locally, without opening a real profile.
use crate::scene::SECONDS;
pub use codex_relay::cinder::INK;

const REVEAL: f64 = 0.8;
const QUEUE_AFTER: f64 = 2.;
const CLOSE: f64 = 1.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Checking,
    Waiting,
    Switching,
    Dark,
}

#[derive(Default, Clone, Copy)]
pub struct Cinder {
    elapsed: f64,
    selected: Option<f64>,
}

impl Cinder {
    pub fn advance(&mut self, delta: f64) {
        self.elapsed += delta;
        if let Some(at) = self.selected {
            self.elapsed = self.elapsed.min(at + CLOSE);
        }
    }

    pub fn select(&mut self) -> bool {
        // A fast result must not cut directly from a half-formed disk to a
        // full one. Remember the first result, even if Enter auto-repeats.
        if self.selected.is_some() {
            return false;
        }
        self.selected = Some(self.elapsed.max(REVEAL));
        true
    }

    pub fn stage(&self) -> Stage {
        match self.selected {
            Some(at) if self.elapsed >= at + CLOSE => Stage::Dark,
            Some(at) if self.elapsed >= at => Stage::Switching,
            _ if self.elapsed >= QUEUE_AFTER => Stage::Waiting,
            _ => Stage::Checking,
        }
    }

    pub fn stage_age(&self) -> f32 {
        let since = match self.stage() {
            Stage::Checking => 0.,
            Stage::Waiting => QUEUE_AFTER,
            Stage::Switching | Stage::Dark => self.selected.unwrap(),
        };
        (self.elapsed - since) as f32
    }

    pub fn orbit(&self) -> f32 {
        // Slow down to 2/3 speed in the queue. Integrate the time spent
        // there so neither entering nor leaving it resets the camera.
        let waiting = (self.selected.unwrap_or(self.elapsed) - QUEUE_AFTER).max(0.);
        ((self.elapsed - waiting / 3.).rem_euclid(SECONDS as f64)) as f32
    }

    pub fn motion(&self) -> f32 {
        // Sample the original Cinder choreography independently of the
        // orbital angle. Zero is the undisturbed disk, with no pending fall.
        match self.stage() {
            Stage::Checking if self.elapsed < REVEAL => {
                codex_relay::cinder::reveal((self.elapsed / REVEAL) as f32)
            }
            Stage::Checking | Stage::Waiting => 0.,
            Stage::Switching => codex_relay::cinder::collapse(self.stage_age() / CLOSE as f32),
            Stage::Dark => 8.55,
        }
    }
}
