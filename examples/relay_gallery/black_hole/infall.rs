//! Six ways for orbiting material to fall into the same shadow.
//! The camera, disk and grains all use the same lens, including the faint
//! secondary image of material passing behind the black hole.
use super::{Ray, inflowing_gas, light_disk, study_disk};
use crate::{
    planets::{ease, flare},
    render::Canvas,
    scene::SECONDS,
};
use codex_relay::cinder::{
    self,
    grains::{Sky, seed},
};
use std::f32::consts::TAU;

pub const NAMES: [&str; 6] = ["Rain", "Silk", "Comet", "Vortex", "Infall", "Cinder"];
pub const CINDER: usize = 5;

pub fn exposure(model: usize, t: f32) -> f32 {
    if model == CINDER {
        crate::stellar::blackout(t)
    } else {
        1.
    }
}

pub fn draw(c: &mut Canvas, model: usize, seconds: f32, zoom: f32) {
    let t = seconds.rem_euclid(SECONDS);
    draw_at(c, model, t, t, zoom);
}

pub fn draw_at(c: &mut Canvas, model: usize, orbit: f32, t: f32, zoom: f32) {
    if model == CINDER {
        return cinder::draw(c, orbit, t, zoom);
    }
    let a = TAU * orbit / SECONDS;
    let mut disk = study_disk(4, t, a);
    let s = disk.infall;
    let cam = &mut disk.camera;
    match model {
        0 => {
            cam.roll = 0.18 + 0.073 * a.sin() - 0.13 * s;
            cam.elevation = 0.115 + 0.05 * a.cos();
            cam.thickness = 0.026;
            cam.zoom = 0.98 + 0.11 * s;
            disk.gas_light = 0.77;
        }
        1 => {
            cam.roll = 0.033 + 0.025 * a.sin();
            cam.elevation = 0.046 + 0.012 * a.cos();
            cam.thickness = 0.021;
            cam.contrast = 0.14;
            cam.zoom = 1.03 + 0.06 * s;
            disk.inner -= 0.21 * (1. - s);
            disk.gas_light = 0.80;
        }
        2 => {
            cam.roll = 0.34 + 0.082 * a.cos() + 0.15 * s;
            cam.elevation = 0.092 + 0.045 * a.sin();
            cam.zoom = 0.97 + 0.18 * s;
            cam.contrast = 0.4;
            disk.gas_light = 0.72;
        }
        3 => {
            cam.roll = -0.23 + 0.13 * a.sin() + 0.26 * s;
            cam.elevation = 0.46 + 0.11 * a.cos() + 0.56 * s;
            cam.contrast = 0.31;
            cam.zoom = 0.86 - 0.048 * a.cos() - 0.05 * s;
            cam.lift = 0.21 * (1. - s);
            disk.gas_light = 0.7;
        }
        _ => (),
    }
    let (w, h) = c.half_extents();
    let scale = (w / 2.84).min(h / 2.04) * cam.zoom * zoom;
    light_disk(c, &mut disk, scale);
    let sky = Sky::new(&disk, c, scale, a);
    match model {
        0 => rain(&sky, c),
        1 => silk(&sky, c),
        2 => comet(&sky, c),
        3 => vortex(&sky, c),
        _ => {
            let grain_size = (scale / (c.dot() * 18.)).sqrt().clamp(1., 1.72);
            inflowing_gas(&disk, c, scale, grain_size);
        }
    }
    c.resolve_light();
}

// Falling embers from both sides of the disk. Flight time is staggered,
// and each streak bends as it loses altitude and gains orbital speed.
fn rain(sky: &Sky, c: &mut Canvas) {
    for k in 0..215 {
        let layer = seed(k + 37);
        let side = if k % 3 == 0 { -1. } else { 1. };
        let flight = (seed(k + 716) + 2. * sky.t / SECONDS + sky.turn / TAU).fract();
        let orbit = k as f32 * 2.399_963_1 + sky.a + sky.turn;
        let intensity = 0.51 + 0.93 * seed(k + 32);
        let opacity =
            ease(0., 0.11, flight) * (1. - ease(0.76, 1., flight)) * (1. - sky.pull.powi(4));
        for j in 0..7 {
            let age = j as f32 / 7.;
            let f = (flight - 0.041 * age).max(0.);
            let r = 4.54 + 3.52 * layer - 2.4 * f * f;
            let r = r + (1.77 - r) * sky.pull.powf(1.1 + layer);
            let phi = orbit + 2.1 * f.powi(2) - 0.06 * age;
            let h = side * (0.18 + 0.45 * seed(k + 714)) * (1. - f).powi(2) * (1. - sky.pull);
            sky.grain(
                c,
                r,
                phi,
                h,
                intensity * opacity * (1. - age).powi(2),
                0.96 - 0.3 * age,
            );
        }
    }
}

// Four luminous threads travel together. A pulse overtakes the gas,
// one thread after the next, and brings it down onto the photon ring.
fn silk(sky: &Sky, c: &mut Canvas) {
    for band in 0..4 {
        let layer = band as f32 / 3.;
        let sink = sky.pull.powf(0.82 + 1.7 * layer);
        let orbit = sky.a + sky.turn - 0.57 * layer;
        for j in 0..340 {
            let k = band * 340 + j;
            let beta = TAU * j as f32 / 340.;
            let phi = beta + orbit;
            let wave = (2. * beta + sky.a + 2.1 * layer).sin();
            let r = 3.62 + layer * 3.57 + 0.41 * wave + 0.18 * (4. * beta + layer).sin();
            let height = (0.013 + layer * 0.048) * (3. * beta + sky.a).cos();
            let fringe = if j % 4 == 0 {
                0.15 * (seed(k) - 0.5)
            } else {
                0.
            };
            let h = (height + fringe) * (1. - sink);
            let shine = (0.5 + 0.5 * (phi - 2. * orbit).cos()).powi(11);
            let light = (0.29 + 0.26 * seed(k + 65) + 0.7 * shine)
                * (1. - 0.31 * layer)
                * (1. - 0.87 * sink);
            sky.grain(c, r + (1.78 - r) * sink, phi, h, light, 0.92 + 0.23 * shine);
        }
    }
}

// A compact knot stretches into a long, curved tail. Its head is
// captured first; the faint end still orbits at its former distance.
fn comet(sky: &Sky, c: &mut Canvas) {
    let head = -1.91 + 2. * sky.a + sky.turn;
    let orbit = 4.56 + 0.72 * (head + 0.5).cos();
    let capture = sky.pull.powf(0.65);
    let r = orbit + (1.71 - orbit) * capture;
    let h = 0.265 * (head + 2.2).sin() * (1. - capture);
    let (dir, theta) = sky.project(head, h);
    let p = dir * Ray::impact_at(theta, r * (1. + h * h).sqrt());
    let strength = (1. - capture) * (0.87 + 0.13 * (sky.a * 5.).cos());
    let room = (sky.edges.0 - p.0.abs()).min(sky.edges.1 - p.1.abs());
    let size = (sky.size * 6.5).min(room - 2. * sky.dot);
    if size > 0. {
        flare(c, p, size, 2.4 * strength);
    }
    for k in 0..1030 {
        let u = k as f32 / 1030.;
        let age = u.powf(1.55);
        let mass = seed(k + 313);
        let tail = 0.26 + 0.74 * seed(k + 1150);
        let sink = sky.pull.powf(0.65 + 4.8 * age);
        let radius = orbit + 1.73 * age + (0.27 + 1.96 * age) * (mass - 0.5);
        let phi =
            head - age * (1.88 + 2.32 * sky.pull) + (seed(k + 810) - 0.5) * (0.038 + 0.125 * age);
        let h = (0.265 * (phi + 2.2).sin() + (0.045 + 0.41 * age) * (seed(k) - 0.5)) * (1. - sink);
        let energy = (0.25 + 0.73 * (1. - age).powi(3)) * tail * (1. - sink);
        sky.grain(
            c,
            radius + (1.71 - radius) * sink,
            phi,
            h,
            energy,
            0.77 + 0.35 * tail,
        );
    }
    // The debris already stripped off the knot forms the persistent disk.
    for k in 0..380 {
        let layer = seed(k + 231);
        let r = 3.31 + 4.36 * layer;
        let phi = k as f32 * 2.399_963_1 + sky.a + sky.turn - 1.6 * layer;
        sky.grain(
            c,
            r + (1.78 - r) * sky.pull,
            phi,
            (seed(k + 3) - 0.5) * 0.18,
            (0.22 + 0.62 * seed(k)) * (1. - sky.pull),
            0.88,
        );
    }
}

// A high-inclination view resolves the individual streams. Inner grains
// make three revolutions for every turn of the outermost belt.
fn vortex(sky: &Sky, c: &mut Canvas) {
    for k in 0..112 {
        let belt = seed(k + 710);
        let turn_rate = 3. - (2.99 * belt).floor();
        let orbit = k as f32 * 2.399_963_1 + sky.a * turn_rate + sky.turn * (1. + turn_rate);
        let sink = sky.pull.powf(0.86 + 2.1 * belt);
        for j in 0..15 {
            let age = j as f32 / 15.;
            let grain = seed(k * 15 + j);
            let r = 2.92 + 4.4 * belt + 0.37 * age + 0.24 * (grain - 0.5);
            let phi = orbit - age * (0.27 + 0.38 * (1. - belt)) - 0.31 * sink;
            let h = (0.085 * (2. * phi + 6. * belt).cos() + 0.047 * (grain - 0.5)) * (1. - sink);
            let light = (1. - age) * (0.39 + 0.66 * grain) * (1. - sink);
            sky.grain(c, r + (1.76 - r) * sink, phi, h, light, 0.95);
        }
    }
}
