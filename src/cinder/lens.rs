//! Trace once in the plane containing a ray and the centre of the hole.
//! Spherical symmetry lets every camera orientation share this table.
use std::{f32::consts::TAU, sync::LazyLock};

// Impact parameter is measured in apparent shadow radii. Physical radii
// are in Schwarzschild radii. We follow a ray for at most one full turn.
const CRITICAL: f64 = 2.598_076_211_353_316;
const RESOLUTION: usize = 256;
const RADII: usize = RESOLUTION * 4;
const ANGLES: usize = 384;
const STRIDE: usize = ANGLES + 1;
static TRAJECTORIES: LazyLock<Vec<f32>> = LazyLock::new(trace);

fn trace() -> Vec<f32> {
    let mut table = vec![0.; (RADII + 1) * STRIDE];
    let step = std::f64::consts::TAU / ANGLES as f64;
    // For a null geodesic u = 1/r satisfies u'' + u = 3u²/2. Start at
    // infinity. Leapfrog stays well behaved through the turning point.
    for (i, row) in table.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
        let mut u = 0.;
        let mut speed = RESOLUTION as f64 / (CRITICAL * i.max(1) as f64);
        for sample in &mut row[1..] {
            u = (u + step * speed).clamp(0., 1.);
            *sample = u as f32;
            if u == 0. || u == 1. {
                // Absorbed or escaped. Keep that endpoint for later crossings.
                speed = 0.;
            } else {
                speed += step * u * (1.5 * u - 1.);
            }
        }
    }
    table
}

pub struct Ray {
    near: &'static [f32],
    far: &'static [f32],
    mix: f32,
}

impl Ray {
    // Invert the same path for points of emitting material whose physical
    // coordinates are known. Twelve bisections are finer than a screen dot.
    pub fn impact_at(angle: f32, radius: f32) -> f32 {
        let target = radius.recip();
        let (mut lo, mut hi) = (0., 4.);
        for _ in 0..12 {
            let mid = (lo + hi) * 0.5;
            if Self::new(mid).inverse_radius(angle) > target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (lo + hi) * 0.5
    }

    pub fn new(impact: f32) -> Self {
        let b = (impact * RESOLUTION as f32).min(RADII as f32 - 0.001);
        let i = b as usize * STRIDE;
        let (near, far) = TRAJECTORIES[i..i + 2 * STRIDE].split_at(STRIDE);
        Self {
            near,
            far,
            mix: b.fract(),
        }
    }

    // Bilinear sampling avoids stepping between ray paths during a slow pan.
    #[inline]
    pub fn inverse_radius(&self, angle: f32) -> f32 {
        let f = (angle * (ANGLES as f32 / TAU)).clamp(0., ANGLES as f32 - 0.001);
        let j = f as usize;
        let part = f - j as f32;
        let a = self.near[j] + part * (self.near[j + 1] - self.near[j]);
        let b = self.far[j] + part * (self.far[j + 1] - self.far[j]);
        a + (b - a) * self.mix
    }
}
