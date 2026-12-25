//! Six independent studies of a handoff. All motion is periodic and time based.
use crate::render::{Canvas, Pose, V, Vertex, Z};
use std::f32::consts::{PI, TAU};

pub const NAMES: [&str; 6] = ["Orbit", "Infinity", "Switch", "Stack", "Transit", "Knot"];
pub use codex_relay::cinder::SECONDS;

pub fn draw(canvas: &mut Canvas, model: usize, seconds: f32) {
    let t = seconds.rem_euclid(SECONDS) * TAU / SECONDS;
    canvas.clear();
    [orbit, infinity, switch, stack, transit, knot][model](canvas, t);
    canvas.resolve();
}

fn glint(angle: f32) -> f32 {
    ((angle.cos() + 1.) * 0.5).powi(18)
}

// A moving elliptical cross-section along a space curve. The twist is
// measured from the curve's outward XY normal, independent of the camera.
struct Section(V, f32, f32, f32, f32);

fn sweep(canvas: &mut Canvas, steps: usize, path: impl Fn(f32) -> Section) {
    const SIDES: usize = 16;
    let circle: [_; SIDES] = std::array::from_fn(|i| (TAU * i as f32 / SIDES as f32).sin_cos());
    let mut previous = None;
    for k in 0..=steps {
        let u = k as f32 / steps as f32;
        let Section(p, width, depth, angle, accent) = path(u);
        let tangent = (path(u + 0.0005).0 - path(u - 0.0005).0).unit();
        let a = tangent.cross(Z).unit();
        let b = a.cross(tangent);
        let (s, c) = angle.sin_cos();
        let (a, b) = (a * c + b * s, b * c - a * s);
        let ring = circle.map(|(y, x)| {
            let pos = p + a * (x * width) + b * (y * depth);
            let normal = (a * (x * depth) + b * (y * width)).unit();
            canvas.vertex(pos, normal, accent)
        });
        if let Some(row) = previous {
            canvas.join(row, ring);
        }
        previous = Some(ring);
    }
}

fn ball(canvas: &mut Canvas, center: V, radius: f32, shade: impl Fn(V) -> f32) {
    let mut previous = None;
    for j in 0..=20 {
        let (z, r) = (PI * (j as f32 / 20. - 0.5)).sin_cos();
        let ring: [Vertex; 40] = std::array::from_fn(|i| {
            let n = V::radial(TAU * i as f32 / 40.) * r + Z * z;
            canvas.vertex(center + n * radius, n, shade(n))
        });
        if let Some(row) = previous {
            canvas.join(row, ring);
        }
        previous = Some(ring);
    }
}

fn orbit(canvas: &mut Canvas, t: f32) {
    let spin = 2. * t + 0.20 * (4. * t).sin();
    canvas.pose = Pose::new(0.54 * (2. * t).sin(), 0.58 * t.cos(), -spin + 0.46);
    for side in [0., PI] {
        let arc = |u: f32| {
            let angle = side + 0.29 + (PI - 0.58) * u;
            let radius = 0.205 - 0.137 * u * u;
            let p = V::radial(angle) * (0.76 + 0.05 * u) + Z * (0.16 * (angle * 2. - t * 2.).sin());
            Section(
                p,
                radius,
                radius,
                0.,
                0.33 * glint(angle + 4. * t) + 0.11 * (1. - u),
            )
        };
        sweep(canvas, 64, arc);
        for end in [0., 1.] {
            let Section(p, r, _, _, light) = arc(end);
            ball(canvas, p, r, |_| light);
        }
    }
}

fn infinity(canvas: &mut Canvas, t: f32) {
    canvas.pose = Pose::new(
        0.36 * (2. * t).cos(),
        0.61 * t.sin(),
        0.22 * (2. * t).sin() + 0.09,
    );
    sweep(canvas, 144, |u| {
        let a = TAU * u;
        let p = V(1.04 * a.cos(), 0.51 * (2. * a).sin(), 0.245 * a.sin());
        let twist = 0.95 * (a + 2. * t).sin() + 0.45 * (3. * a - 2. * t).cos();
        Section(p, 0.185, 0.079, twist, 0.39 * glint(a - 3. * t))
    });
}

// Convex plates with filleted corners, a bevel and two flat faces.
fn plate(canvas: &mut Canvas, corners: &[V], depth: f32, round: f32, light: f32) {
    let center =
        corners.iter().copied().fold(V::default(), |a, b| a + b) * (1. / corners.len() as f32);
    let bevel = depth * 0.52;
    let top = canvas.vertex(center + Z * depth, Z, light + 0.12);
    let bottom = canvas.vertex(center - Z * depth, Z * (-1.), light);
    let mut previous: Option<[Vertex; 6]> = None;
    for i in 0..=corners.len() {
        let p = corners[i % corners.len()];
        let before = corners[(i + corners.len() - 1) % corners.len()];
        let after = corners[(i + 1) % corners.len()];
        let a = (p - before).cross(Z).unit();
        let b = (after - p).cross(Z).unit();
        for k in 0..=if i == corners.len() { 0 } else { 8 } {
            let n = (a * (8 - k) as f32 + b * k as f32).unit();
            let point = p + n * round;
            let edge = |out: f32, y: f32, normal: V| {
                canvas.vertex(point + n * (out * bevel) + Z * y, normal, light)
            };
            let strip = [
                edge(0., depth, Z),
                edge(0.71, depth - 0.29 * bevel, (Z + n).unit()),
                edge(1., depth - bevel, n),
                edge(1., bevel - depth, n),
                edge(0.71, 0.29 * bevel - depth, (n - Z).unit()),
                edge(0., -depth, Z * (-1.)),
            ];
            if let Some(last) = previous {
                canvas.triangle(top, last[0], strip[0]);
                canvas.triangle(bottom, last[5], strip[5]);
                for j in 1..6 {
                    canvas.triangle(last[j - 1], last[j], strip[j]);
                    canvas.triangle(strip[j - 1], strip[j], last[j - 1]);
                }
            }
            previous = Some(strip);
        }
    }
}

fn switch(canvas: &mut Canvas, t: f32) {
    canvas.pose = Pose::new(
        0.38 * (2. * t).sin(),
        0.50 * (2. * t).cos(),
        0.38 - 2. * t - 0.31 * (4. * t).sin(),
    );
    for side in [0., PI] {
        let mut previous = None;
        let tip = side + 0.32;
        let base = V::radial(tip);
        let tangent = base.cross(Z);
        for k in 0..=48 {
            let angle = tip + 1.92 * k as f32 / 48.;
            let n = V::radial(angle);
            let glow = 0.24 * glint(angle + 4. * t);
            let edge =
                |r: f32, z: f32, normal: V| canvas.vertex(n * r + Z * z, normal.unit(), glow);
            let row = [
                edge(0.575, 0.08, Z - n * 0.42),
                edge(0.768, 0.08, Z + n * 0.42),
                edge(0.806, 0.043, n),
                edge(0.806, -0.042, n),
                edge(0.768, -0.08, n - Z),
                edge(0.575, -0.08, (n + Z) * (-1.)),
                edge(0.54, -0.042, n * (-1.)),
                edge(0.54, 0.043, n * (-1.)),
            ];
            if let Some(last) = previous {
                canvas.join(last, row);
            }
            if k == 48 {
                for i in 2..row.len() {
                    canvas.triangle(row[0], row[i - 1], row[i]);
                }
            }
            previous = Some(row);
        }
        plate(
            canvas,
            &[base * 0.375, base * 0.54 + tangent * 0.41, base * 0.92],
            0.085,
            0.012,
            0.14 + 0.22 * glint(tip + 4. * t),
        );
    }
}

fn stack(canvas: &mut Canvas, t: f32) {
    canvas.pose = Pose::new(-1.328 + 0.058 * (2. * t).sin(), 0., 0.11 * t.sin());
    for layer in [-1., 0., 1.] {
        let wave = 2. * t - layer * 1.15;
        let spin = t + 0.55 * wave.sin();
        let z = layer * (0.55 + 0.077 * (2. * t).cos());
        let corners: [V; 4] =
            std::array::from_fn(|i| V::radial(spin + i as f32 * PI * 0.5) * 0.78 + Z * z);
        plate(
            canvas,
            &corners,
            0.063,
            0.089,
            0.07 * layer + 0.27 * glint(wave) - 0.04,
        );
    }
}

fn transit(canvas: &mut Canvas, t: f32) {
    canvas.pose = Pose::new(-1.18 + 0.19 * (2. * t).sin(), 0., 0.39 + 0.29 * t.cos());
    ball(canvas, V::default(), 0.576, |n| {
        let shadow = (-((n.2 - 0.19) * 6.).powi(2)).exp();
        let stripe = (n.2 * 11. + 0.48 * (n.0 * (2. * t).cos() + n.1 * (2. * t).sin())).cos();
        0.06 + stripe * 0.055 - shadow * 0.34
    });
    sweep(canvas, 104, |u| {
        let a = TAU * u;
        Section(
            V::radial(a) * 0.813,
            0.082,
            0.03,
            0.,
            0.115 + 0.17 * glint(a + 3. * t),
        )
    });
    ball(canvas, V::radial(-3. * t) * 0.932 + Z * 0.12, 0.114, |_| {
        0.43
    });
}

fn knot(canvas: &mut Canvas, t: f32) {
    canvas.pose = Pose::new(
        0.49 * (2. * t).cos(),
        0.46 * t.sin(),
        -t + 0.21 * (3. * t).sin(),
    );
    sweep(canvas, 168, |u| {
        let a = TAU * u;
        let p = V(
            0.28 * (a.sin() + 2. * (2. * a).sin()),
            0.28 * (a.cos() - 2. * (2. * a).cos()),
            -0.295 * (3. * a).sin(),
        );
        Section(p, 0.127, 0.133, 0., 0.33 * glint(2. * a + 3. * t))
    });
}
