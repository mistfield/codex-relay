//! The foreground sphere intercepts each ray before it reaches the star.
//! In all three alignments the umbra grows beyond the outermost corona.
use crate::{
    planets::{ease, flare, pulse},
    render::{Canvas, Pose, V, Z},
    scene::SECONDS,
};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq)]
enum View {
    Lunar,
    Horizon,
    Lens,
}

struct Alignment {
    view: View,
    star: V,
    sun_radius: f32,
    moon: V,
    moon_radius: f32,
    toward_light: V,
    gap: f32,
    approach: f32,
}

impl Alignment {
    fn new(model: usize, t: f32) -> Self {
        // Coast until the last contact, then brake without a jump in speed.
        let x = (t / 8.55).min(1.);
        let y = (1. - x) / 0.065;
        let travel = if y < 1. {
            1. - 0.065 * y * y * (2. - y)
        } else {
            x
        };
        let q = travel.powf(1.30) - ease(9.21, 12., t);
        let side = if t < 9. { 1. } else { -1. };
        let (view, star, sun_radius, toward_light, distance, moon_radius) = match model {
            3 => {
                // Pan with the Moon as it moves between us and the Sun.
                let light = V::radial(-0.32 + 0.19 * q) * -side;
                let d = 1.13 * (1. - ((q - 0.43) / 0.57).max(0.).powi(2));
                let star = light * (d * 0.385 * ease(0., 0.58, q));
                (
                    View::Lunar,
                    star,
                    0.71 - 0.04 * q,
                    light,
                    d,
                    0.944 * q.powf(1.8),
                )
            }
            4 => {
                // The observer is just above the surface of a much larger planet.
                let up = V::radial(PI * 0.5 + 0.14 * (PI * q).sin());
                let star = up * (0.13 * (PI * q).sin() + 0.052 * q);
                let r = 1.93 + 0.20 * q;
                (
                    View::Horizon,
                    star,
                    0.674 - 0.085 * q,
                    up,
                    r + 0.95 - 1.86 * q.powi(3),
                    r,
                )
            }
            _ => {
                let light = V::radial(0.92 + q * 1.8) * side;
                let d = 0.41 * (1. - q);
                (
                    View::Lens,
                    V::default(),
                    0.712 - 0.06 * q,
                    light,
                    d,
                    0.961 * q.powi(4),
                )
            }
        };
        Self {
            view,
            star,
            sun_radius,
            moon: star - toward_light * distance,
            moon_radius,
            toward_light,
            gap: distance + sun_radius - moon_radius,
            approach: q,
        }
    }

    // gap is the distance from the final point of contact to the limb.
    // On the night side the foreground object blocks even the corona.
    fn foreground(&self, offset: V, d: f32, a: f32) -> Option<(f32, f32)> {
        let visible = ease(-0.15, 0.23, self.gap);
        if visible <= 0. {
            return None;
        }
        let z = ((self.moon_radius - d) * (self.moon_radius + d)).sqrt();
        let n = (offset + Z * z) * self.moon_radius.recip();
        let facing = n.dot(self.toward_light);
        let edge = (1. - n.2).powi(4);
        let light = match self.view {
            View::Lunar => {
                let key = (self.toward_light - Z * (0.12 + 1.02 * self.approach)).unit();
                let bounce = n.dot(V(0.32, 0.73, 0.59)).max(0.);
                let ash = (13. * n.0 + 8. * n.2 + a).sin() * (17. * n.1 + 3. * n.0).sin();
                let rim = 0.41 * edge * facing.max(0.);
                (0.265 + 0.035 * ash) * bounce.powi(2)
                    + 0.95 * n.dot(key).max(0.)
                    + rim
                    + 0.13 * edge
            }
            View::Horizon => {
                let altitude = self.moon_radius - d;
                let close = (facing.max(0.)).powi(11);
                let ray = (-altitude * 54.).exp();
                let clouds = (57. * n.1 + 5. * (n.0 * 9. + a).sin() + a).sin();
                let air = (-altitude * 4.7).exp() * (0.36 + 0.059 * clouds);
                let aperture = 1. - ease(0.82, 1.24, offset.0.abs());
                (0.3 + 0.7 * close) * (0.96 * ray + air) * aperture
            }
            View::Lens => {
                let rim = (1. - n.2).powi(2);
                (0.18 + 0.27 * facing.max(0.)) * rim
            }
        };
        let tone = light * visible;
        (tone > 0.012).then_some((1.2 + z, tone))
    }

    fn corona(&self, p: V, height: f32, a: f32) -> Option<(f32, f32)> {
        let angle = p.1.atan2(p.0);
        let ray = 0.5
            + 0.21 * (5. * angle + a + 4. * height).sin()
            + 0.17 * (11. * angle - 2. * a - 9. * height).cos()
            + 0.12 * (43. * angle + a + 14. * height).sin();
        let length = 0.044 + 0.19 * ray;
        if height >= length {
            return None;
        }
        let stream = (1. - height / length).powi(2);
        let rim = (1. - height / 0.055).max(0.);
        let tone = 0.72 * rim + (0.31 + 0.46 * pulse(self.gap, 0., 0.52)) * stream;
        Some((0., tone))
    }

    // The equatorial light splits into two bent arcs as the foreground
    // object approaches. Both arcs pass behind the same opaque disk.
    fn lens(&self, p: V, a: f32) -> f32 {
        let active = ease(0.53, 0.76, self.approach) * ease(-0.12, 0.08, self.gap);
        if active < 0.01 {
            return 0.;
        }
        let x = p.0 * 0.989 + p.1 * 0.148;
        let y = p.1 * 0.989 - p.0 * 0.148;
        let bend = (1. - (x / 0.86).powi(2)).max(0.).powi(2);
        let height = (0.14 + self.moon_radius) * bend + 0.031;
        let near = (y + 0.87 * height).abs();
        let far = (y - height).abs();
        let d = near.min(far);
        let thread = (1. - d / 0.089).max(0.);
        let detail = 0.90 + 0.10 * (d * 74. + 4. * x - 3. * a).cos();
        let fade = 1. - ease(0.82, 1.232, x.abs() / active.sqrt());
        active * fade * detail * (thread * thread + 0.47 * pulse(d, 0., 0.031))
    }
}

fn photosphere(n: V, local: V, key: V, a: f32) -> f32 {
    // The granulation rotates with the sphere and foreshortens at its rim.
    let flow = 2.5 * (local.0 * 5. + 2. * a + 1.2 * local.2).sin();
    let latitude = (local.1 * 13. + flow + local.2 * 5. + a).sin();
    let grain = (local.0 * 23. + 7. * local.2 + latitude * 2. + 3. * a).cos();
    let heat = n.dot(key).max(0.);
    let limb = (1. - n.2).powi(4);
    0.115 + 0.55 * heat + 0.218 * n.2 + 0.34 * limb + 0.088 * latitude + 0.063 * grain
}

pub(super) fn draw(c: &mut Canvas, model: usize, t: f32) {
    let s = Alignment::new(model, t);
    let a = TAU * t / SECONDS;
    let rot = Pose::new(0.28, -a, -0.19);
    let key = match s.view {
        View::Lunar => V(-0.53 + 0.22 * a.sin(), 0.48, 0.63),
        View::Horizon => V(0.51 * a.cos(), 0.66, 0.54),
        View::Lens => V(0.56 * (2. * a).cos(), 0.33, 0.58),
    }
    .unit();
    let pad = c.dot().max(0.034);
    c.patch(V::default(), 1.36, 1.03, |x, y| {
        let ray = V(x, y, 0.);
        let offset = ray - s.moon;
        let d = offset.dot(offset).sqrt();
        let p = ray - s.star;
        let r = p.dot(p).sqrt();
        let mut sample = if d < s.moon_radius {
            s.foreground(offset, d, a)
        } else {
            let base = if r <= s.sun_radius {
                let z = (s.sun_radius * s.sun_radius - r * r).sqrt();
                let n = (p + Z * z) * s.sun_radius.recip();
                Some((z, photosphere(n, rot.rotate(n), key, a)))
            } else if r < s.sun_radius + 0.235 {
                s.corona(p, r - s.sun_radius, a)
            } else {
                None
            };
            if s.view == View::Lens {
                let glow = s.lens(offset, a);
                match base {
                    Some((z, tone)) => Some((z, tone + glow * 0.81)),
                    None if glow > 0.045 => Some((0., glow)),
                    _ => None,
                }
            } else {
                base
            }
        };
        // Feather the large planet into empty rows at the stage boundary.
        if let Some((_, tone)) = sample.as_mut() {
            let soft = if s.view == View::Horizon { 0.22 } else { 0.06 };
            *tone *= 1. - ease(1.04 - soft - pad, 1.04 - pad, y.abs());
            if *tone <= 0.007 {
                return None;
            }
        }
        sample
    });
    let spark = pulse(s.gap, 0.078, 0.24) * ease(-0.017, 0.058, s.gap);
    let point = s.star + s.toward_light * s.sun_radius + Z * 4.;
    if s.view == View::Horizon {
        c.glow(point, 0.74, |x, y| {
            let line = y - 0.18 * x;
            spark * (1. - x.abs()).powi(2) * (1. - 14. * line.abs()).max(0.)
        });
    }
    flare(c, point, 0.34 * spark, 1.89 * spark);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moon_covers_the_sun_and_the_entire_corona_without_a_fade() {
        for model in 3..6 {
            for step in 0..=73 {
                let t = 8.55 + step as f32 / 100.;
                let s = Alignment::new(model, t);
                assert!(s.gap < -0.235, "model {model} at {t}, gap {}", s.gap);
            }
        }
    }
}
