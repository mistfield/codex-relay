//! Astronomical handoffs. The second half of each 12 s study follows the
//! switch (6–9 s) and the arrival on the next profile (9–12 s).
use crate::render::{Canvas, V, Z};
use std::f32::consts::{PI, TAU};

pub const NAMES: [&str; 6] = ["Eclipse", "Beacon", "Sol", "Binary", "Transit", "Nova"];
const ORIGIN: V = V(0., 0., 0.);

pub(crate) use codex_relay::cinder::{ease, pulse};

pub(crate) fn orb(c: &mut Canvas, center: V, r: f32, light: impl Fn(V) -> f32) {
    c.patch(center, r, r, |x, y| {
        let z2 = r * r - x * x - y * y;
        if z2 < 0. {
            return None;
        }
        let z = z2.sqrt();
        let tone = light(V(x, y, z) * r.recip());
        (tone >= 0.).then_some((z, tone))
    });
}

pub(crate) fn flare(c: &mut Canvas, center: V, size: f32, intensity: f32) {
    if size <= 0. || intensity < 0.02 {
        return;
    }
    let core = (c.dot() * 0.72 / size).max(0.06);
    c.glow(center, size, |x, y| {
        let x = x.abs();
        let y = y.abs();
        let a = (x * x + y * y).sqrt();
        let ray = (1. - a) * (1. - x.min(y) / core).max(0.);
        let halo = (1.0 - 1.32 * a).max(0.).powi(3);
        (ray + halo) * intensity
    });
}

#[derive(Clone, Copy)]
struct Plane {
    major: V,
    minor: V,
    axis: V,
}

impl Plane {
    fn new(roll: f32, ratio: f32) -> Self {
        let major = V::radial(roll);
        let minor = Z.cross(major) * ratio - Z * (1. - ratio * ratio).sqrt();
        Self {
            major,
            minor,
            axis: major.cross(minor),
        }
    }

    fn position(self, r: f32, angle: f32) -> V {
        let (s, c) = angle.sin_cos();
        self.major * (r * c) + self.minor * (r * s)
    }

    fn ring(self, canvas: &mut Canvas, r: f32, delta: f32, shade: impl Fn(V, f32) -> Option<f32>) {
        let width = r + delta;
        let (low, high) = ((r - delta).powi(2), width * width);
        canvas.patch(ORIGIN, width, width, |x, y| {
            let z = -(self.axis.0 * x + self.axis.1 * y) / self.axis.2;
            let p = V(x, y, z);
            let d2 = p.dot(p);
            if !(low..=high).contains(&d2) {
                return None;
            }
            shade(p, d2.sqrt()).map(|tone| (z, tone))
        });
    }
}

pub fn exposure(model: usize, t: f32) -> f32 {
    if model == 0 {
        1. - ease(8.27, 8.73, t) + ease(9.17, 9.56, t)
    } else {
        1.
    }
}

pub fn draw(canvas: &mut Canvas, model: usize, seconds: f32) {
    let t = seconds.rem_euclid(12.);
    canvas.clear();
    if exposure(model, t) > 0. {
        [eclipse, beacon, sol, binary, transit, nova][model](canvas, t);
    }
    canvas.resolve();
}

// The Moon's unlit disk hides the photosphere. Only the corona and a
// final point of light remain as the edges meet.
fn eclipse(c: &mut Canvas, t: f32) {
    let phase = TAU * t / 12.;
    let r = 0.692;
    let offset = 1.74 * (1. - ease(0.6, 8.16, t) - ease(9.22, 11.95, t));
    let direction = V::radial(-0.31);
    let moon = direction * offset;
    let total = 1. - ease(0., 0.53, offset.abs());
    c.patch(ORIGIN, 1.07, 1.04, |x, y| {
        let p = V(x, y, 0.);
        let d = p.dot(p).sqrt();
        let m = (p - moon).dot(p - moon).sqrt();
        if m < r - 0.003 {
            return None;
        }
        let a = y.atan2(x);
        let stream = 0.5
            + 0.22 * (5. * a + phase + 5. * d).sin()
            + 0.14 * (11. * a - 2. * phase - 6. * d).sin()
            + 0.12 * (31. * a + phase + 7. * d).cos();
        if d > r {
            let edge = d - r;
            let reach = 0.05 + (0.15 + 0.17 * total) * stream;
            if edge >= reach {
                return None;
            }
            let plume = (1. - edge / reach).powi(2);
            let halo = (1. - edge / 0.064).max(0.);
            return Some((0., (0.27 + 0.41 * total) * plume + 0.87 * halo));
        }
        let z = (1. - (d / r).powi(2)).sqrt();
        let streak = (y * 31. + 3. * (9. * x + 2. * phase).sin() + 4. * z).sin();
        let swirl = (15. * x + 5. * z + phase + streak).cos();
        let mottling =
            0.075 * swirl + 0.064 * streak + 0.085 * (21. * a + 4. * phase + 33. * d).sin();
        Some((0.12, 0.49 + 0.40 * z + mottling + 0.085 * y))
    });
    let spark = pulse(t, 7.96, 0.51) + pulse(t, 9.50, 0.38);
    let angle = if t < 9. { 2.7 } else { -0.44 };
    flare(c, V::radial(angle) * r + Z * 0.5, 0.36 * spark, 1.9);
}

// A single moon takes twelve seconds. The moon and Saturn's ring system
// have different inclinations, so their silhouettes separate at the crossing.
fn transit(c: &mut Canvas, t: f32) {
    let a = TAU * t / 12.;
    let tilt = 0.43 + 0.105 * a.sin();
    let plane = Plane::new(tilt, 0.397 + 0.072 * a.cos());
    let light = V(-0.56, 0.63, 0.54).unit();
    let moon = Plane::new(tilt - 0.15, 0.20).position(1.079, 0.75 * PI - a);
    let radius = 0.57;
    let transmission = pulse(t, 7.56, 1.6);
    let head = plane.position(1., 0.75 * PI - a);
    let ring_light = |p: V, r: f32| {
        if (0.883..0.920).contains(&r) {
            return None;
        }
        let projected = p.dot(light).min(0.);
        let shade = ease(0.54, 0.66, (r * r - projected * projected).max(0.).sqrt());
        let wave = (p.dot(head) / r).max(0.).powi(10);
        let level = if r > 0.91 {
            0.70
        } else {
            0.49 + (r - 0.7) * 1.8
        };
        Some(
            (0.28 + 0.72 * shade)
                * (level + 0.09 * (r * 101.).cos() + 0.095 * p.2 + 0.29 * wave * transmission),
        )
    };
    plane.ring(c, 0.842, 0.142, ring_light);
    let wind_axis = plane.position(1., a);
    let sun_height = light.dot(plane.axis);
    orb(c, ORIGIN, radius, |n| {
        let p = n * radius;
        let lat = n.dot(plane.axis);
        let u = n.dot(wind_axis);
        let wind = lat + 0.028 * (u * 6. + lat * 7.).sin();
        let bands =
            0.084 * (wind * 17.).sin() + 0.056 * (wind * 30.).cos() + 0.029 * (wind * 48.).sin();
        let to_plane = -lat * radius / sun_height;
        let ring_shadow = if to_plane > 0. {
            let hit = p + light * to_plane;
            let r = hit.dot(hit).sqrt();
            ease(0.65, 0.72, r) * (1. - ease(0.94, 1.02, r))
        } else {
            0.
        };
        let d = moon - p;
        let shadow = d - light * d.dot(light).max(0.);
        let occultation = 1. - ease(0.063, 0.13, shadow.dot(shadow).sqrt());
        let key = n.dot(light).max(0.);
        let atmosphere = (1. - n.2).powi(3);
        0.08 + (0.75 + bands) * key * (1. - 0.59 * ring_shadow) * (1. - 0.74 * occultation)
            + 0.21 * atmosphere
            + 0.075 * n.2
    });
    if moon.2 > 0. {
        c.patch(moon, 0.154, 0.154, |x, y| {
            (x * x + y * y < 0.154 * 0.154).then_some((-0.02, 0.))
        });
    }
    orb(c, moon, 0.106, |n| {
        0.37 + 0.69 * n.dot(light).max(0.) + 0.25 * n.2 + 0.18 * transmission
    });
}

fn trace(c: &mut Canvas, count: usize, path: impl Fn(f32) -> (V, f32, f32)) {
    let minimum = c.dot() * 0.52;
    for i in 0..=count {
        let (p, radius, level) = path(i as f32 / count as f32);
        if level > 0.045 {
            orb(c, p, radius.max(minimum), |_| level);
        }
    }
}

// Two ground stations rotate with a gridded globe. The moving contact
// sends a packet well above the horizon, then its destination answers.
fn beacon(c: &mut Canvas, t: f32) {
    let a = TAU * t / 12.;
    let turn = 0.40 * (a + PI * 0.75).sin();
    let tilt = Plane::new(-0.20, 0.16);
    let sun = V(-0.42, 0.46, 0.8);
    let radius = 0.78;
    let u = ease(6., 9., t);
    let stations = |lon: f32, lat: f32| {
        tilt.position(radius * lat.cos(), lon - turn - PI / 2.) + tilt.axis * (radius * lat.sin())
    };
    let left = stations(-0.86, 0.23);
    let right = stations(0.94, 0.32);
    let control = V(0., 1.52, 1.25);
    let arc = |s: f32| left * (1. - s).powi(2) + control * (2. * s * (1. - s)) + right * s * s;
    let active = if t < 7.5 { left } else { right };
    let signal = (t / 1.45).fract();
    let gain = ease(0., 1., t) * (1. - ease(11.2, 12., t)) * (1. - pulse(t, 7.5, 1.8));
    orb(c, ORIGIN, radius, |n| {
        let lat = n.dot(tilt.axis).clamp(-1., 1.).asin();
        let lon = n.dot(tilt.major).atan2(-n.dot(tilt.minor)) + turn;
        let parallels = (6. * lat).sin().abs();
        let meridians = (6. * lon).sin().abs() * lat.cos();
        let grid = 1. - ease(0.11, 0.27, parallels.min(meridians));
        let sweep = 0.28 * pulse(n.0, 2.4 * ease(0., 3., t) - 1.2, 0.13);
        let dist = (n * radius - active).dot(n * radius - active).sqrt();
        let echo = pulse(dist, 0.63 * signal, 0.065) * (1. - signal) * gain;
        if grid < 0.16 && n.2 > 0.25 && echo < 0.24 && sweep < 0.14 {
            return -1.;
        }
        let surface = 0.082 + 0.39 * n.dot(sun).max(0.) + 0.12 * grid;
        surface + 0.49 * (1. - n.2).powi(2) + sweep + 0.76 * echo
    });
    let link = ease(4.8, 6., t) * (1. - ease(9., 10.2, t));
    trace(c, 140, |s| {
        let trail = pulse(s, u - 0.10, 0.19);
        (arc(s), 0.023 + 0.024 * trail, link * (0.73 + 0.56 * trail))
    });
    let packet = arc(u) + Z * 0.06;
    let amp = ease(0.12, 2.65, t) * (1. - ease(11.1, 12., t));
    if amp > 0.02 {
        orb(c, packet, 0.082 * amp, |n| 0.76 + 0.45 * n.2);
        flare(
            c,
            packet + Z * 0.14,
            0.208 * amp * (0.77 + 0.23 * (a * 8.).cos()),
            1.45,
        );
    }
}

// A miniature orrery. The three orbital periods are in a 4:2:1 ratio.
// During a switch the bright probe leaves the inner track for the outer one.
fn sol(c: &mut Canvas, t: f32) {
    let a = TAU * t / 12.;
    let plane = Plane::new(0.41 + 0.09 * a.sin(), 0.66 + 0.055 * a.cos());
    let transfer = ease(5.9, 9.1, t);
    let dot = c.dot();
    let radii = [0.47, 0.795, 1.135];
    let angles = [PI * 0.75 - 4. * a, 1.2 - 2. * a, PI * 0.50 - a];
    let selection = ease(0., 2.8, t) * (1. - ease(11., 12., t));
    for (i, r) in radii.into_iter().enumerate() {
        let weight = [1. - transfer, 0., transfer][i] * selection;
        let major = plane.position(1., angles[i]);
        plane.ring(c, r, 0.65 * dot, |p, _| {
            let glow = (p.dot(major) / r).max(0.).powi(8);
            Some(0.11 + 0.12 * weight + 0.28 * glow)
        });
        let center = major * r;
        orb(c, center, [0.085, 0.110, 0.135][i], |n| {
            0.18 + 0.54 * (-n.dot(major)).max(0.) + 0.41 * weight + 0.13 * n.2
        });
    }
    orb(c, ORIGIN, 0.25, |n| {
        0.56 + 0.43 * n.2 + 0.07 * (n.0 * 8. + n.1 * 5. + 3. * a).sin()
    });
    let arrival = pulse(t, 9.1, 0.75);
    let send = pulse(t, 5.92, 0.85);
    let size = 0.375 + 0.05 * (3. * a).sin() + (arrival + send) * 0.09;
    flare(c, Z * 0.27, size, 1.6);
    let flight = |s: f32| {
        let angle = angles[0] * (1. - s) + (angles[2] - 4. * PI) * s;
        plane.position(radii[0] + (radii[2] - radii[0]) * s, angle)
            + plane.axis * (0.33 * (s * PI).sin())
    };
    if transfer > 0. && transfer < 1. {
        trace(c, 52, |s| {
            (
                flight((transfer - 0.20 * s).max(0.)),
                0.024 * (1. - s),
                0.95 * (1. - s),
            )
        });
        orb(c, flight(transfer), 0.064, |_| 1.);
    }
    for (i, level) in [(0, send), (2, arrival)] {
        let p = plane.position(radii[i], angles[i]);
        flare(c, p + Z * 0.15, 0.25 * level, 1.5);
    }
}

// A luminous bridge carries energy from one member of a binary pair to
// its companion. Their projected sizes change as they pass one another.
fn binary(c: &mut Canvas, t: f32) {
    let a = TAU * t / 12.;
    let plane = Plane::new(0.29, 0.51);
    let primary = plane.position(0.617, 0.75 * PI - a);
    let secondary = primary * (-1.);
    let swap = ease(5.85, 9.1, t) * (1. - ease(11., 12., t));
    let transfer = pulse(t, 7.5, 1.92);
    let bridge = |s: f32| {
        let twist = TAU * s + 2. * a;
        primary * (1. - 2. * s)
            + plane.major * ((s * PI).sin() * twist.cos() * 0.37)
            + Z * ((s * PI).sin() * 0.53)
    };
    trace(c, 126, |s| {
        let current = pulse(s, swap, 0.18);
        (
            bridge(s),
            0.023 + 0.041 * current,
            (0.50 + 0.65 * current) * (0.52 + transfer),
        )
    });
    for (i, center) in [primary, secondary].into_iter().enumerate() {
        let active = if i == 0 { 1. - swap } else { swap };
        let r = 0.357 + 0.107 * active + 0.05 * center.2;
        let sun = (center * (-1.) + V(-0.22, 0.31, 0.24)).unit();
        orb(c, center, r, |n| {
            let drift = a * (if i == 0 { 1. } else { -1. });
            let plasma = (12. * n.1 + 2.6 * (n.0 * 4. + drift).cos() + 2. * drift).cos();
            0.095
                + 0.23 * (1. - n.2).powi(3)
                + 0.43 * n.dot(sun).max(0.)
                + active * (0.2 + 0.46 * n.2 + 0.087 * plasma)
        });
    }
    flare(c, bridge(swap) + Z * 0.57, 0.28 * transfer, 1.49);
}

// Every grain has a permanent index. Unfold a sphere into two spiral arms
// and use the same particles to assemble the next world in reverse order.
fn nova(c: &mut Canvas, t: f32) {
    let turn = TAU * t / 12.;
    let mix = ease(5.65, 9.35, t);
    let plane = Plane::new(-0.38, 0.66);
    let sun = V(-0.54 * (turn * 2.).cos(), 0.52, 0.58 + 0.17 * turn.sin()).unit();
    let dot = c.dot();
    let count = (2.9 / (dot * dot)).clamp(600., 6500.) as usize;
    let angle = 0.5 * turn + mix * PI;
    let (st, ct) = angle.sin_cos();
    for i in 0..count {
        let u = (i as f32 + 0.5) / count as f32;
        let a = i as f32 * 2.3999631;
        let (s, co) = a.sin_cos();
        let r = u.sqrt();
        let n = V(
            r * (co * ct - s * st),
            r * (s * ct + co * st),
            (1. - u).sqrt(),
        );
        let delay = 0.27 * co;
        let spread =
            ease(5.64 + delay, 7.35 + delay, t) * (1. - ease(7.66 + delay, 9.31 + delay, t));
        let drift = s * 0.162;
        let d = u.powf(0.82) * (1.055 + drift);
        let azimuth = PI * (i % 2) as f32 + d * 6.5 - mix * 5.4 + 0.36 * co;
        let spiral = plane.position(d, azimuth) + plane.axis * (drift * 0.69);
        let p = n * (0.746 * (1. - spread)) + spiral * spread;
        let grain = (14. * n.1 + 3. * (n.0 * 4. + turn).sin() + 3. * turn).sin();
        let intensity =
            0.095 + 0.66 * n.dot(sun).max(0.) + 0.119 * grain + 0.35 * (1. - n.2).powi(2);
        let level = intensity * (1. - spread) + (0.93 - 0.63 * u + drift) * spread;
        orb(c, p, dot * (0.86 - 0.33 * spread), |_| level);
    }
    flare(c, Z * 0.87, 0.45 * pulse(t, 7.49, 1.12), 1.9);
}
