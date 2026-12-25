//! Emission from a rotating disk and the thin ring formed by bent light.
use super::{
    ease,
    lens::Ray,
    pulse,
    render::{Canvas, V},
};
use std::f32::consts::{PI, TAU};

pub struct Camera {
    pub roll: f32,
    pub elevation: f32,
    pub zoom: f32,
    pub pan: f32,
    pub lift: f32,
    pub contrast: f32,
    pub thickness: f32,
}

pub struct Disk {
    pub time: f32,
    orbit: f32,
    beacon: V,
    pub halo: bool,
    pub inner: f32,
    pub infall: f32,
    flare: f32,
    pub camera: Camera,
    ring_width: f32,
    pub gas_light: f32,
}

impl Disk {
    pub fn new(camera: Camera, time: f32, turn: f32, infall: f32) -> Self {
        Self {
            time,
            beacon: V::radial(-2. * turn - TAU * ease(5.3, 9.6, time)),
            halo: false,
            inner: 2.79 - 1.12 * infall,
            orbit: turn + TAU * ease(5.3, 9.9, time),
            infall,
            flare: pulse(time, 7.27, 1.72),
            camera,
            ring_width: 0.04,
            gas_light: 1.,
        }
    }
    pub fn stationary(camera: Camera, time: f32, turn: f32) -> Self {
        let mut disk = Self::new(camera, time, turn, 0.);
        disk.orbit = turn;
        disk
    }
    // Use disk coordinates for every image of the gas. Inner streams
    // outrun the outer layers, while the secondary image arrives later.
    fn emission(&self, inv: f32, azimuth: f32, side: f32, delay: f32) -> f32 {
        if !(0.112..0.63).contains(&inv) {
            return 0.;
        }
        let r = inv.recip();
        let inner = self.inner;
        let outer = 8.52 - 6.35 * self.infall;
        if r <= inner || r >= outer {
            return 0.;
        }
        let a = self.orbit - delay;
        let u = (r - inner) / (outer - inner);
        let slow = azimuth - a;
        let fast = azimuth - 2. * a;
        let flow = (2. * slow + r * 1.3).sin() * 0.54 + (3. * fast - 0.49 * r).sin() * 0.23;
        let filament = (r * 7.32 + flow + 0.35 * (4. * slow + r).cos()).cos();
        let ripples = (r * 15.8 - 1.14 * flow + 0.86 * fast.sin()).sin();
        let heat = 0.766
            + 0.176 * filament
            + 0.069 * ripples
            + 0.149 * (3. * fast + 1.64 * r).sin()
            + 0.125 * (slow * 5. - 1.6 * r).cos();
        let hotspot = (0.5 + 0.5 * (fast - 0.74 * r).cos()).powi(8);
        let edge = ease(0., 0.076, u) * (1. - ease(0.52, 1., u));
        let energy = 0.91 / (1. + 5.8 * u * u)
            + 0.37 * pulse(u, 0.156, 0.097)
            + 0.177 * pulse(u, 0.468 + 0.04 * flow, 0.068);
        let shift = 1. - self.camera.contrast * side * (3. / r).sqrt();
        let wave = pulse(u, (self.time - 6.0) / 2.46, 0.19);
        let transfer = self.flare * (0.24 * wave + 0.21 * hotspot);
        edge * shift * (energy * (heat + 0.47 * hotspot) + transfer)
    }

    // A narrow ridge of incandescent gas along the near side. At grazing
    // angles this layer is thinner than a dot, so integrate its projected
    // profile separately from the broad, optically thin disk.
    fn ridge(&self, x: f32, y: f32, inclination: f32) -> f32 {
        if y > 0.12 || y < -0.61 || inclination >= 0.33 {
            return 0.;
        }
        let extent = 3.47 - 2.72 * self.infall;
        let d = (x / extent).abs();
        if d >= 1. {
            return 0.;
        }
        let h = (1. - d * d).sqrt();
        let centre = inclination * (1.42 - 0.68 * self.infall) * h;
        let shear = 0.008 * (5.3 * x - 4. * self.orbit).sin();
        let v = (y + centre + shear) / (0.036 + 0.052 * h);
        let line = (1. - ease(0., 1.1, v.abs())) + 0.21 * pulse(v, -0.57, 1.82);
        let sweep = pulse(x, 8.5 * ease(5.63, 8.83, self.time) - 4.25, 0.71);
        let dust = 0.15 * (3.3 * x - 5. * self.orbit).cos();
        let brightness = 0.75 + dust + 0.78 * sweep;
        line * brightness * h * (1. - ease(0.106, 0.33, inclination)) * (1. - 0.93 * self.infall)
    }

    fn radiance(&self, x: f32, y: f32, sin_i: f32, cos_i: f32) -> f32 {
        let b = (x * x + y * y).sqrt();
        if !(0.001..3.81).contains(&b) {
            return 0.;
        }
        let dx = x / b;
        let dy = y / b;
        // At a plane crossing, sin(i) cos(phi) + dy cos(i) sin(phi) = 0.
        // The far side above the shadow and its lower echo are the same
        // plane, sampled a half turn apart along the bent path.
        let phi = sin_i.atan2(-dy * cos_i);
        let az = (dx * sin_i).atan2(-dy);
        let ray = Ray::new(b);
        let primary = |angle| self.emission(ray.inverse_radius(angle), az, dx, 0.);
        let mut color = primary(phi);
        if dy.abs() < 0.55 {
            // Sample through the thickness of the disk on grazing rays.
            let norm = (sin_i * sin_i + dy * dy * cos_i * cos_i).sqrt();
            let spread = (self.camera.thickness / norm).min(0.91).asin();
            let layers = 0.5 * (primary(phi - spread) + primary(phi + spread));
            color += 0.54 * (layers - color);
        }
        if b > 1. && b < 2.24 {
            let echo = self.emission(ray.inverse_radius(phi + PI), az + PI, dx, 0.26);
            color += 0.78 * echo * (1. - color.min(1.));
        }
        // Higher-order paths coalesce into a thin inner ring at this scale.
        let ring = pulse(b, 1.019, self.ring_width);
        let travel = dx * self.beacon.0 + dy * self.beacon.1;
        let mut glint = 0.5 + 0.19 * travel + 0.31 * self.infall;
        if self.halo {
            let head = (0.5 + 0.5 * travel).powi(12);
            let arc = (0.5 + 0.5 * travel).powi(4);
            glint += head + 0.41 * arc;
            color *= 0.86 + 0.87 * arc;
            color += 0.24 * head * pulse(b, 1.1, 0.28);
        }
        self.gas_light * (color + self.ridge(x, y, sin_i)) + glint * ring
    }
}
pub fn light_disk(c: &mut Canvas, disk: &mut Disk, scale: f32) {
    let (w, h) = c.half_extents();
    let dot = c.dot();
    disk.ring_width = (dot * 1.01 / scale).clamp(0.021, 0.135);
    let cam = &disk.camera;
    let (sr, cr) = cam.roll.sin_cos();
    let (si, ci) = cam.elevation.sin_cos();
    c.clear();
    let vignette = ease(1.02, 1.63, cam.zoom);
    c.light_field(|x, y| {
        let u = (x * cr + y * sr) / scale + cam.pan;
        let v = (y * cr - x * sr) / scale + cam.lift;
        let light = disk.radiance(u, v, si, ci);
        let border = ((w - x.abs()).min(h - y.abs())) / dot;
        let falloff = (x / w).powi(4) + (y / h).powi(4);
        let shade = 1. - vignette * ease(0.17, 0.88, falloff);
        light * ease(1.6, 4.5, border) * shade
    });
}
