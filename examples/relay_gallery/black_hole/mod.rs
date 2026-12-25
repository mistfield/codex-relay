//! Six camera moves around a single, continuously rotating accretion disk.
pub mod infall;
use codex_relay::cinder::{
    disk::{Camera, Disk, light_disk},
    lens::Ray,
    pull,
};

use crate::{
    planets::{ease, pulse},
    render::{Canvas, V},
    scene::SECONDS,
};

use std::f32::consts::TAU;

pub const NAMES: [&str; 6] = ["Halo", "Meridian", "Flyby", "Parallax", "Infall", "Dive"];

pub fn exposure(model: usize, seconds: f32) -> f32 {
    if model == 5 {
        crate::stellar::blackout(seconds)
    } else {
        1.
    }
}

fn camera(model: usize, t: f32, a: f32) -> Camera {
    let switch = ease(5.4, 7.97, t) - ease(8.34, 10.68, t);
    let flyby = pulse(t, 7.42, 2.87);
    let dive = ease(5.26, 8.52, t) - ease(9.27, 11.97, t);
    match model {
        0 => Camera {
            roll: 0.126 + 0.162 * a.sin() + 0.369 * switch,
            elevation: 0.089 + 0.044 * a.cos() + 0.056 * switch,
            zoom: 0.98 + 0.012 * flyby,
            pan: 0.,
            lift: 0.,
            contrast: 0.24,
            thickness: 0.03,
        },
        1 => Camera {
            roll: 0.016 + 0.056 * a.sin(),
            elevation: 0.046 + 0.012 * a.sin(),
            zoom: 0.966 + 0.063 * switch,
            pan: 0.,
            lift: 0.,
            contrast: 0.1,
            thickness: 0.022,
        },
        2 => Camera {
            roll: 0.29 + 0.12 * a.cos() + 0.141 * flyby,
            elevation: 0.071 + 0.025 * a.sin() + 0.013 * flyby,
            zoom: 0.928 + 1.43 * flyby,
            pan: 0.19 * a.cos() - 0.83 * flyby,
            lift: 0.033 * flyby,
            contrast: 0.36,
            thickness: 0.029,
        },
        3 => Camera {
            roll: -0.36 - 0.11 * a.sin() + 0.44 * switch,
            elevation: 0.185 + 0.086 * a.cos() + 0.55 * switch,
            zoom: 0.942 - 0.18 * switch,
            pan: 0.,
            lift: 0.,
            contrast: 0.4,
            thickness: 0.042,
        },
        4 => Camera {
            roll: -0.12 - 0.17 * a.sin() + 0.16 * switch,
            elevation: 0.089 + 0.032 * a.cos() + 0.063 * switch,
            zoom: 1. + 0.17 * switch,
            pan: 0.,
            lift: 0.,
            contrast: 0.3,
            thickness: 0.039,
        },
        _ => Camera {
            roll: -0.22 + 0.15 * a.cos() + 0.31 * dive,
            elevation: 0.133 + 0.042 * a.cos() + 0.15 * dive,
            // Aim above the near side. The disk passes under the camera
            // and the entire field of view enters the shadow.
            zoom: 0.94 / (1. - 0.919 * dive),
            pan: 0.,
            lift: 0.50 * dive,
            contrast: 0.19,
            thickness: 0.045,
        },
    }
}
fn study_disk(model: usize, t: f32, a: f32) -> Disk {
    let cam = camera(model, t, a);
    let turn = a + model as f32 * 1.17;
    if model == 4 {
        return Disk::new(cam, t, turn, pull(t));
    }
    let mut disk = Disk::stationary(cam, t, turn);
    disk.halo = model == 0;
    if model == 1 {
        disk.inner = 2.53;
    }
    disk
}
// Each clump has a permanent orbit and a short trail. Project the same
// grains first directly and then along the longer path around the hole.
fn inflowing_gas(disk: &Disk, c: &mut Canvas, scale: f32, grain_size: f32) {
    let dot = c.dot();
    let (w, h) = c.half_extents();
    let (sr, cr) = disk.camera.roll.sin_cos();
    let (si, ci) = disk.camera.elevation.sin_cos();
    let turn = TAU * disk.time / SECONDS;
    let sink = ease(5.47, 8.62, disk.time);
    let feed = ease(9.03, 11.23, disk.time);
    let opacity = 1. - ease(8.05, 8.58, disk.time) + ease(9.35, 10.38, disk.time);
    if opacity <= 0. {
        return;
    }
    let random = |i: u32| {
        let a = i.wrapping_mul(0x9e37_79b9);
        (a ^ (a >> 16)).wrapping_mul(0x85eb_ca6b) as f32 / u32::MAX as f32
    };
    for k in 0..55 {
        let layer = random(k + 407);
        let speed = if layer < 0.47 { 2. } else { 1. };
        let phase = k as f32 * 2.399_963_1 + turn * speed + TAU * sink;
        let pull = (sink - feed).powf(1.07 + 1.8 * layer);
        for j in 0..13 {
            let index = 13 * k + j;
            let age = j as f32 / 13.;
            let spark = random(index + 88);
            let radius = 3.42 + 5.15 * layer + 0.32 * age + 0.2 * spark;
            let r = radius + (1.76 - radius) * pull;
            let (sin, cos) = (phase - 0.44 * age + 0.037 * spark - 0.19 * pull).sin_cos();
            let height = (random(k + 173) - 0.5) * 0.17 + (random(index) - 0.5) * 0.11;
            let y = -si * cos + height * ci;
            let z = ci * cos + height * si;
            let dir = V(sin * cr - y * sr, sin * sr + y * cr, 0.);
            let projected = dir.dot(dir).sqrt();
            let angle = projected.atan2(z);
            for (theta, sign) in [(angle, 1.), (TAU - angle, -1.)] {
                if sign < 0. && (angle < 1.82 || age > 0.50) {
                    continue;
                }
                let p = dir * (sign * scale * Ray::impact_at(theta, r) / projected.max(0.001));
                let edge = (w - p.0.abs()).min(h - p.1.abs()) / dot;
                let energy = opacity
                    * (1. - age)
                    * (0.47 + 0.66 * spark)
                    * ease(1.5 + 1.3 * grain_size, 7. * grain_size, edge)
                    * if sign > 0. { 1. } else { 0.47 };
                if energy > 0.08 {
                    c.glow(p, dot * grain_size * (0.77 + 0.54 * spark), |x, y| {
                        energy * (1. - x * x - y * y)
                    });
                }
            }
        }
    }
}
pub fn draw(c: &mut Canvas, model: usize, seconds: f32) {
    let t = seconds.rem_euclid(SECONDS);
    // A wide split can still see the far edges of the disk at peak zoom.
    // Erase the glyphs during the handoff, even on translucent backgrounds.
    if exposure(model, t) == 0. {
        c.cells.fill(Default::default());
        return;
    }
    let mut disk = study_disk(model, t, TAU * t / SECONDS);
    let (w, h) = c.half_extents();
    let scale = (w / 3.55).min(h / 2.34) * disk.camera.zoom;
    light_disk(c, &mut disk, scale);
    if model == 4 {
        inflowing_gas(&disk, c, scale, 1.);
    }
    c.resolve_light();
}
