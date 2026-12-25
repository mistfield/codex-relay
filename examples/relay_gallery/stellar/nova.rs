//! A rotating photosphere made of individual grains. A grain's coordinates
//! and noise seed live in object space so that it persists across frames.
use crate::{
    planets::{ease, flare, orb, pulse},
    render::{Canvas, Pose, V, Z},
    scene::SECONDS,
};
use std::f32::consts::TAU;

const GOLDEN: f32 = 2.399_963_1;

fn seed(i: usize) -> f32 {
    let v = (i as u32).wrapping_mul(0x9e37_79b9);
    let v = (v ^ (v >> 16)).wrapping_mul(0x85eb_ca6b);
    (v ^ (v >> 13)) as f32 / u32::MAX as f32
}

fn sphere(i: usize, count: usize) -> V {
    let h = (i as f32 + 0.5) * 2. / count as f32 - 1.;
    let r = (1. - h * h).sqrt();
    let (s, c) = (i as f32 * GOLDEN).sin_cos();
    V(c * r, h, s * r)
}

fn grains(canvas: &mut Canvas, sample: impl Fn(V, f32) -> (V, f32, f32)) {
    let dot = canvas.dot();
    let count = (5.7 / (dot * dot)).clamp(640., 11_200.) as usize;
    for i in 0..count {
        let (p, tone, scale) = sample(sphere(i, count), seed(i));
        orb(canvas, p, scale * dot, |_| tone);
    }
}

fn light(local: V, n: V, sun: V, a: f32, salt: f32) -> f32 {
    let convection = (13. * local.1 + 2.8 * (4. * local.0 + a).sin() + 2. * a).sin();
    let rim = (1. - n.2.abs()).powi(3);
    let reflection = n.dot((sun + Z).unit()).max(0.).powi(13);
    0.078
        + 0.62 * n.dot(sun).max(0.)
        + 0.13 * reflection
        + 0.105 * convection
        + 0.086 * salt
        + 0.37 * rim
}

pub(super) fn draw(c: &mut Canvas, model: usize, t: f32) {
    let a = TAU * t / SECONDS;
    let sun = match model {
        0 => V(-0.57 * (2. * a).cos(), 0.52, 0.56 + 0.15 * a.sin()),
        1 => V(0.72 * (2. * a).cos(), 0.27 + 0.37 * a.sin(), 0.52),
        _ => V(0.62 * a.sin(), 0.55, 0.48 + 0.18 * a.cos()),
    }
    .unit();
    [burst, pulsar, tide][model](c, t, a, sun);
}

// The ejecta only travel outwards. The small hot core left at the centre
// becomes the new star as the outgoing wave cools and disperses.
fn burst(c: &mut Canvas, t: f32, a: f32, sun: V) {
    let collapse = ease(5.04, 6.26, t);
    let recover = ease(7.32, 9.69, t);
    let heat = collapse - recover;
    let flash = pulse(t, 6.46, 0.62);
    let pose = Pose::new(-0.26, a, -0.33 + 0.15 * a.sin());
    let radius = 0.746 - 0.561 * heat + 0.021 * (3. * a).sin() + 0.065 * pulse(t, 4.99, 0.78);
    grains(c, |local, salt| {
        let n = pose.rotate(local);
        let wave = (15. * local.1 + 3. * a + 5. * local.0).sin();
        let r = radius + (wave * 0.011 + (salt - 0.5) * 0.035) * (1. - 0.8 * heat);
        let tone = light(local, n, sun, a, salt) + 0.38 * heat + 0.42 * flash;
        (n * r, tone, 0.81 - 0.16 * heat)
    });
    if (6.05..9.6).contains(&t) {
        let dot = c.dot();
        let steps = (1.01 / dot).clamp(14., 70.) as usize;
        let rotation = Pose::new(0.2, 0.19 * (t - 7.), -0.085 * (t - 7.));
        for ray in 0..61 {
            let dir = rotation.rotate(sphere(ray, 61));
            let speed = seed(ray + 32);
            let along = Z.cross(dir).unit();
            let start = 6.06 + 0.27 * seed(ray + 11);
            for j in 0..steps {
                let i = ray * steps + j;
                let u = (j as f32 + seed(i)) / steps as f32;
                let age = (t - start - 0.48 * (1. - u)).max(0.);
                let launch = 1. - (1. - (age / 2.7).min(1.)).powi(3);
                let d = 0.19 + launch * (0.11 + 0.721 * u) * (0.76 + 0.24 * speed);
                let density = ease(0., 0.17, age) * (1. - ease(1.1 + 0.7 * speed, 2.71, age));
                if density < 0.15 || d < radius - dot {
                    continue;
                }
                let scatter = (seed(i + 713) - 0.5) * d * (0.025 + 0.045 * age);
                let p = dir * d + along * scatter;
                let p = V(p.0 * 1.22, p.1 * 0.95, p.2);
                let spark = 0.51 * pulse(u, 0.96, 0.085) + 0.22 * seed(i);
                let brightness = (0.93 - 0.8 * u + spark + 0.12 * dir.2) * density;
                orb(c, p, dot * (0.48 + 0.18 * seed(i)) * density.sqrt(), |_| {
                    brightness
                });
            }
        }
        // A thin curved front overtakes the slower jets and then breaks up.
        let age = ease(6.14, 8.44, t);
        let r = 0.23 + 0.76 * (2. * age - age * age);
        let cloud = pulse(t, 7.38, 1.26);
        let count = (22. / dot) as usize;
        for i in 0..count {
            let theta = TAU * i as f32 / count as f32 + 0.12 * t;
            let wisps = (9. * theta + 3. * age).cos() * (3. * theta - age).sin();
            let v = V::radial(theta);
            let density = cloud * (0.62 + 0.38 * wisps);
            let scatter = (seed(i + 17) - 0.5) * (0.051 + 0.21 * age);
            let ray = r + scatter + 0.025 * wisps;
            let p = V(v.0 * 1.13, v.1 * 0.88, 0.18 * v.0 + 0.24 * v.1) * ray;
            let tone = 0.19 + 0.76 * density - 1.19 * scatter.abs();
            orb(c, p, dot * (0.38 + 0.35 * seed(i)) * density.sqrt(), |_| {
                tone
            });
        }
    }
    flare(
        c,
        Z * 1.4,
        0.32 * flash + 0.70 * heat,
        1.4 * flash + 0.88 * heat,
    );
}

// The equator fans out into a tilted disk. Material at the poles escapes
// in two narrow jets. The near and far sides pass in front and behind.
fn pulsar(c: &mut Canvas, t: f32, a: f32, sun: V) {
    let open = ease(4.88, 7.29, t) - ease(7.98, 9.96, t);
    let axis = -0.29 + 0.18 * a.sin() - 0.13 * open;
    let pose = Pose::new(0.35 + 0.14 * (a * 2.).cos(), 0., axis);
    let turn = Pose::new(0., 2. * a + TAU * ease(5.35, 9.75, t), 0.);
    grains(c, |v, salt| {
        let local = turn.rotate(v);
        let n = pose.rotate(local);
        let h = v.1.abs();
        let delay = 0.28 * h + 0.22 * salt;
        let f = ease(4.91 + delay, 7.09 + delay, t) - ease(7.84 + delay, 9.4 + delay, t);
        let base = light(v, n, sun, a, salt) + 0.21 * pulse(h, 0.37 + 0.16 * (3. * a).sin(), 0.11);
        let (end, emission, width) = if h < 0.71 {
            let u = h / 0.71;
            let lane = (u * TAU * 3. + 0.35 * local.0).sin();
            let band = (u * 3.).floor();
            let r = 1.158 - 0.159 * u - 0.206 * band + 0.021 * lane + 0.036 * (salt - 0.5);
            let radial = V(local.0, 0., local.2).unit();
            let y = 0.024 * v.1 + 0.032 * (salt - 0.5) + 0.012 * lane;
            let streak = (0.5 + 0.5 * (2. * local.0 + 7. * u + t * 3.).sin()).powi(7);
            (
                radial * r + V(0., y, 0.),
                0.12 + 0.60 * u + 0.12 * lane + 0.22 * radial.2 + 0.33 * streak,
                0.51,
            )
        } else if h > 0.938 {
            let u = (h - 0.938) / 0.062;
            let r = 0.011 + 0.115 * (1. - u).powi(3) + 0.041 * salt;
            let y = (0.12 + 0.91 * u) * v.1.signum();
            let packet = (20. * u - 16. * t).cos();
            (
                V(local.0, 0., local.2).unit() * r + V(0., y, 0.),
                1.11 - 0.82 * u + 0.27 * packet,
                0.54,
            )
        } else {
            let y = (h - 0.71) / 0.228 * v.1.signum();
            let radius = (1. - y * y).max(0.).sqrt();
            let core = V(local.0, 0., local.2).unit() * radius + V(0., y, 0.);
            (core * 0.241, 0.43 + 0.55 * pose.rotate(core).2, 0.71)
        };
        let p = n * (0.737 * (1. - f)) + pose.rotate(end) * f;
        let tone = base + f * (emission - base) + 0.16 * pulse(f, 0.7, 0.25);
        (p, tone, 0.81 + (width - 0.81) * f)
    });
    flare(c, Z * 1.4, 0.44 * open, 1.54 * open);
}

// A travelling front lifts the surface into translucent moving sheets.
// The crests keep travelling in the same direction as the next sphere forms.
fn tide(c: &mut Canvas, t: f32, a: f32, sun: V) {
    let pose = Pose::new(-0.15, a, 0.18);
    let front = V::radial(0.11);
    let up = Z.cross(front);
    grains(c, |v, salt| {
        let n = pose.rotate(v);
        let side = n.dot(front);
        let delay = 0.66 * side + 0.34 * (salt - 0.5);
        let lift = ease(5.05 + delay, 7.02 + delay, t);
        let land = ease(7.86 + delay, 9.81 + delay, t);
        let f = lift - land;
        let sheet = (salt * 5.).floor() - 2.;
        let x = side * 1.23 + (salt * 5.).fract() * 0.035 - 0.018;
        let phase = 3.67 * x - 2.43 * (t - 7.41) + 0.53 * sheet + 0.11 * n.2;
        let y = (0.404 * phase.sin()
            + 0.154 * sheet
            + 0.024 * n.dot(up)
            + 0.068 * (phase * 1.82 + 0.7 * sheet).cos())
            * (1. - 0.62 * side * side);
        let z = 0.5 * n.2 + 0.32 * phase.cos();
        let wave = front * x + up * y + Z * z;
        let flutter = 0.084 * (8. * salt + 9. * x - t * 3.).sin() * pulse(f, 0.57, 0.43);
        let p = n * (0.744 * (1. - f)) + wave * f + up * flutter;
        let base = light(v, n, sun, a, salt);
        let crest = pulse((phase + 0.77).cos(), 1., 0.32);
        let glow = 0.32 + 0.31 * z + 0.49 * crest + 0.23 * (salt * 5.).fract();
        let tone = base + f * (glow - base) + 0.43 * pulse(f, 0.37, 0.32);
        (p, tone, 0.805 - 0.235 * f)
    });
}
