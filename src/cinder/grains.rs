//! Projecting dust and its secondary image through the same lens as the disk.
use super::{
    disk::Disk,
    ease,
    lens::Ray,
    pulse,
    render::{Canvas, V},
};
use std::f32::consts::TAU;

// A grain retains its identity throughout a loop. Changing time moves the
// same grain and its tail; it never resamples a random position per frame.
pub fn seed(k: u32) -> f32 {
    let z = k.wrapping_mul(0x9e37_79b9);
    (z ^ (z >> 16)).wrapping_mul(0x85eb_ca6b) as f32 / u32::MAX as f32
}

pub struct Sky {
    pub t: f32,
    pub a: f32,
    pub turn: f32,
    pub pull: f32,
    pub scale: f32,
    pub dot: f32,
    pub size: f32,
    pub edges: (f32, f32),
    roll: (f32, f32),
    pub offset: V,
    inclination: (f32, f32),
}

impl Sky {
    pub fn new(disk: &Disk, c: &Canvas, scale: f32, a: f32) -> Self {
        let t = disk.time;
        let dot = c.dot();
        let (sr, cr) = disk.camera.roll.sin_cos();
        Self {
            t,
            a,
            turn: TAU * ease(5.48, 8.58, t),
            pull: disk.infall,
            scale,
            dot,
            size: dot * (scale / (dot * 27.)).sqrt().clamp(0.88, 1.35),
            edges: c.half_extents(),
            roll: (sr, cr),
            offset: V(sr, -cr, 0.) * (scale * disk.camera.lift),
            inclination: disk.camera.elevation.sin_cos(),
        }
    }

    // Cylindrical disk coordinates. Height is relative to orbital radius.
    pub fn project(&self, angle: f32, height: f32) -> (V, f32) {
        let (sr, cr) = self.roll;
        let (si, ci) = self.inclination;
        let (sin, cos) = angle.sin_cos();
        let y = -si * cos + height * ci;
        let z = ci * cos + height * si;
        let dir = V(sin * cr - y * sr, sin * sr + y * cr, 0.);
        let projected = dir.dot(dir).sqrt();
        (
            dir * (self.scale / projected.max(0.001)),
            projected.atan2(z),
        )
    }

    pub fn grain(&self, c: &mut Canvas, r: f32, angle: f32, height: f32, light: f32, radius: f32) {
        if light <= 0.04 {
            return;
        }
        let energy = light * (1. - 0.22 * angle.sin());
        let (dir, angle) = self.project(angle, height);
        let radial = r * (1. + height * height).sqrt();
        for (theta, sign) in [(angle, 1.), (TAU - angle, -1.)] {
            if sign < 0. && (angle < 1.78 || energy < 0.32) {
                continue;
            }
            let impact = Ray::impact_at(theta, radial);
            let p = self.offset + dir * (sign * impact);
            let distance = (self.edges.0 - p.0.abs()).min(self.edges.1 - p.1.abs());
            let size = self.size * radius * if sign < 0. { 0.8 } else { 1. };
            let glow = energy
                * ease(size + 1.8 * self.dot, size + 7. * self.dot, distance)
                * if sign < 0. { 0.47 } else { 1. };
            if glow > 0.055 {
                c.glow(p, size, |x, y| glow * (1. - x * x - y * y));
            }
        }
    }

    // The disk breaks up into crossing sheets of incandescent debris.
    // No camera dive: the last light runs around the rim and goes out.
    pub(super) fn cinder(&self, c: &mut Canvas) {
        let break_up = pulse(self.t, 7.08, 1.83);
        for k in 0..970 {
            let layer = seed(k + 911);
            let lift = seed(k + 503) - 0.5;
            let angle = k as f32 * 2.399_963_1;
            let sink = self.pull.powf(1.3 + layer * 4.);
            let orbit = angle + if k % 2 == 0 { self.a } else { self.a * 2. };
            let phi = orbit + self.turn - 1.84 * layer * sink;
            let r = 3.15 + 4.1 * layer;
            let slope = if k % 2 == 0 { 0.141 } else { -0.196 };
            let h = (slope * (phi + 0.67).sin() + lift * (0.09 + 0.67 * break_up)) * (1. - sink);
            let spark = (0.5 + 0.5 * (angle * 4. + self.a * 3.).cos()).powi(5);
            let light = (0.28 + 0.61 * seed(k) + 0.4 * spark + 0.48 * break_up) * (1. - sink);
            self.grain(c, r + (1.79 - r) * sink, phi, h, light, 0.8 + 0.36 * spark);
        }
    }
}
