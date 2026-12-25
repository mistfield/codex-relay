//! Three ways to pass energy to a new star, and three total occultations.
mod eclipse;
mod nova;

use crate::{render::Canvas, scene::SECONDS};

pub const NAMES: [&str; 6] = ["Nova", "Pulsar", "Tide", "Eclipse", "Horizon", "Umbra"];

// During totality the caption and the title spinner go dark as well.
// The new profile is exposed only on the far side of the transition.
pub fn exposure(model: usize, t: f32) -> f32 {
    if model < 3 {
        return 1.;
    }
    blackout(t)
}

pub(crate) use codex_relay::cinder::blackout;

pub fn draw(canvas: &mut Canvas, model: usize, seconds: f32) {
    let t = seconds.rem_euclid(SECONDS);
    canvas.clear();
    if model < 3 {
        nova::draw(canvas, model, t);
    } else {
        eclipse::draw(canvas, model, t);
    }
    canvas.resolve();
}
