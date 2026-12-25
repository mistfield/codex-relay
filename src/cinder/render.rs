//! Small software rasterizer for terminal illustrations. One foreground color per Braille cell.
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default)]
pub struct V(pub f32, pub f32, pub f32);

impl Add for V {
    type Output = V;
    fn add(self, b: V) -> V {
        V(self.0 + b.0, self.1 + b.1, self.2 + b.2)
    }
}
impl Sub for V {
    type Output = V;
    fn sub(self, b: V) -> V {
        V(self.0 - b.0, self.1 - b.1, self.2 - b.2)
    }
}
impl Mul<f32> for V {
    type Output = V;
    fn mul(self, k: f32) -> V {
        V(self.0 * k, self.1 * k, self.2 * k)
    }
}
impl V {
    pub fn dot(self, b: V) -> f32 {
        self.0 * b.0 + self.1 * b.1 + self.2 * b.2
    }
    pub fn cross(self, b: V) -> V {
        V(
            self.1 * b.2 - self.2 * b.1,
            self.2 * b.0 - self.0 * b.2,
            self.0 * b.1 - self.1 * b.0,
        )
    }
    pub fn unit(self) -> V {
        self * self.dot(self).max(1e-10).sqrt().recip()
    }
    pub fn radial(a: f32) -> V {
        let (s, c) = a.sin_cos();
        V(c, s, 0.)
    }
}

pub const Z: V = V(0., 0., 1.);

#[derive(Clone, Copy)]
pub struct Pose([V; 3]);
impl Pose {
    pub fn new(pitch: f32, yaw: f32, roll: f32) -> Self {
        let (x, a) = pitch.sin_cos();
        let (y, b) = yaw.sin_cos();
        let (z, c) = roll.sin_cos();
        Self([
            V(b * c, b * z, -y),
            V(x * y * c - a * z, x * y * z + a * c, x * b),
            V(a * y * c + x * z, a * y * z - x * c, a * b),
        ])
    }
    pub fn rotate(self, p: V) -> V {
        self.0[0] * p.0 + self.0[1] * p.1 + self.0[2] * p.2
    }
}

#[derive(Clone, Copy, Default)]
pub struct Vertex {
    x: f32,
    y: f32,
    z: f32,
    light: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Cell {
    pub mask: u8,
    pub tone: u8,
}

impl Cell {
    pub fn glyph(self) -> char {
        if self.mask == 0 {
            ' '
        } else {
            char::from_u32(0x2800 + self.mask as u32).unwrap()
        }
    }
}

#[derive(Clone, Copy)]
struct Sample {
    z: f32,
    tone: f32,
}
const CLEAR: Sample = Sample {
    z: f32::NEG_INFINITY,
    tone: 0.,
};
const BITS: [u8; 8] = [1, 8, 2, 16, 4, 32, 64, 128];

pub struct Canvas {
    w: usize,
    h: usize,
    sx: f32,
    sy: f32,
    samples: Vec<Sample>,
    pub cells: Vec<Cell>,
    pub pose: Pose,
}

impl Canvas {
    // Four visibility samples per dot, with the physical aspect ratio of a
    // terminal cell. This keeps a circle round on different fonts and displays.
    pub fn new(cols: usize, rows: usize, aspect: f32) -> Self {
        let (w, h) = (cols * 4, rows * 8);
        let sy = 0.47 * (h as f32).min(w as f32 * 2. / aspect);
        Self {
            w,
            h,
            sx: sy * aspect * 0.5,
            sy,
            samples: vec![CLEAR; w * h],
            cells: vec![Cell::default(); cols * rows],
            pose: Pose::new(0., 0., 0.),
        }
    }

    pub fn clear(&mut self) {
        self.samples.fill(CLEAR);
    }

    pub(super) fn columns(&self) -> usize {
        self.w / 4
    }

    // The wide view has enough dots for one bent ray per dot. Keep the
    // finer sample grid for tiny sparks, and for the disk in a small window.
    pub fn light_field(&mut self, shade: impl Fn(f32, f32) -> f32) {
        if self.cells.len() <= 3600 {
            let (w, h) = self.half_extents();
            self.patch(V::default(), w, h, |x, y| {
                let tone = shade(x, y);
                (tone > 0.001).then_some((0., tone))
            });
            return;
        }
        for row in (0..self.h).step_by(2) {
            let y = (self.h as f32 * 0.5 - row as f32 - 1.) / self.sy;
            for col in (0..self.w).step_by(2) {
                let x = (col as f32 + 1. - self.w as f32 * 0.5) / self.sx;
                let tone = shade(x, y);
                if tone > 0.001 {
                    let k = row * self.w + col;
                    for i in [k, k + 1, k + self.w, k + self.w + 1] {
                        self.samples[i] = Sample { z: 0., tone };
                    }
                }
            }
        }
    }

    /// Sample a bounded patch in camera coordinates. A shader supplies depth
    /// and light at the visible portion of a sphere, ring or particle.
    pub fn patch(
        &mut self,
        center: V,
        rx: f32,
        ry: f32,
        shade: impl Fn(f32, f32) -> Option<(f32, f32)>,
    ) {
        self.visit(center, rx, ry, |sample, x, y| {
            if let Some((dz, tone)) = shade(x, y) {
                let z = center.2 + dz;
                if z > sample.z {
                    *sample = Sample { z, tone };
                }
            }
        });
    }

    // A glint can light an existing surface without painting over it.
    pub fn glow(&mut self, center: V, size: f32, shade: impl Fn(f32, f32) -> f32) {
        self.visit(center, size, size, |sample, x, y| {
            if center.2 >= sample.z {
                let amount = shade(x / size, y / size);
                if amount > 0.035 {
                    if !sample.z.is_finite() {
                        sample.z = center.2;
                    }
                    sample.tone += amount;
                }
            }
        });
    }

    fn visit(&mut self, center: V, rx: f32, ry: f32, update: impl Fn(&mut Sample, f32, f32)) {
        let cx = self.w as f32 * 0.5 + center.0 * self.sx - 0.5;
        let cy = self.h as f32 * 0.5 - center.1 * self.sy - 0.5;
        let left = (cx - rx * self.sx).ceil() as usize;
        let right = ((cx + rx * self.sx) as usize + 1).min(self.w);
        let top = (cy - ry * self.sy).ceil() as usize;
        let bottom = ((cy + ry * self.sy) as usize + 1).min(self.h);
        for j in top..bottom {
            let y = (cy - j as f32) / self.sy;
            for i in left..right {
                let x = (i as f32 - cx) / self.sx;
                update(&mut self.samples[j * self.w + i], x, y);
            }
        }
    }

    // A thin orbit must still cross at least one dot in a compact window.
    pub fn dot(&self) -> f32 {
        2. / self.sy
    }

    pub fn half_extents(&self) -> (f32, f32) {
        (
            self.w as f32 / (2. * self.sx),
            self.h as f32 / (2. * self.sy),
        )
    }

    pub fn vertex(&self, p: V, normal: V, accent: f32) -> Vertex {
        let p = self.pose.rotate(p);
        let n = self.pose.rotate(normal);
        let perspective = 6. / (6. - p.2);
        let diffuse = n.dot(V(-0.57, 0.72, 0.40)).max(0.);
        let rim = n.dot(V(0.84, -0.54, 0.04)).max(0.).powi(3);
        let sheen = n.dot(V(-0.31, 0.42, 0.852)).max(0.).powi(22);
        let edge = (1. - n.2.abs()).powi(3);
        let light =
            0.20 + 0.09 * p.2 + 0.46 * diffuse + 0.40 * rim + 0.34 * sheen + 0.13 * edge + accent;
        Vertex {
            x: self.w as f32 * 0.5 + p.0 * self.sx * perspective - 0.5,
            y: self.h as f32 * 0.5 - p.1 * self.sy * perspective - 0.5,
            z: p.2,
            light,
        }
    }

    pub fn triangle(&mut self, a: Vertex, b: Vertex, c: Vertex) {
        let (bx, by) = (b.x - a.x, b.y - a.y);
        let (cx, cy) = (c.x - a.x, c.y - a.y);
        let area = bx * cy - by * cx;
        if area.abs() < 1e-5 {
            return;
        }
        let left = a.x.min(b.x).min(c.x).ceil() as usize;
        let right = (a.x.max(b.x).max(c.x) as usize + 1).min(self.w);
        let top = a.y.min(b.y).min(c.y).ceil() as usize;
        let bottom = (a.y.max(b.y).max(c.y) as usize + 1).min(self.h);
        let inv = area.recip();
        for y in top..bottom {
            let dy = y as f32 - a.y;
            for x in left..right {
                let dx = x as f32 - a.x;
                let u = (dx * cy - dy * cx) * inv;
                let v = (dy * bx - dx * by) * inv;
                if u < -1e-5 || v < -1e-5 || u + v > 1.00001 {
                    continue;
                }
                let sample = &mut self.samples[y * self.w + x];
                let z = a.z + (b.z - a.z) * u + (c.z - a.z) * v;
                if z > sample.z {
                    sample.z = z;
                    sample.tone = a.light + (b.light - a.light) * u + (c.light - a.light) * v;
                }
            }
        }
    }

    pub fn join<const N: usize>(&mut self, a: [Vertex; N], b: [Vertex; N]) {
        for i in 0..N {
            let j = (i + 1) % N;
            self.triangle(a[i], a[j], b[i]);
            self.triangle(b[i], b[j], a[j]);
        }
    }

    pub fn resolve(&mut self) {
        let cols = self.w / 4;
        for (index, cell) in self.cells.iter_mut().enumerate() {
            let start = (index / cols) * self.w * 8 + (index % cols) * 4;
            let mut mask = 0;
            let mut light = 0.;
            for (dot, bit) in BITS.iter().enumerate() {
                let k = start + (dot / 2) * self.w * 2 + (dot % 2) * 2;
                let mut covered = 0;
                let mut tone = 0.;
                let mut depth = f32::NEG_INFINITY;
                for n in [k, k + 1, k + self.w, k + self.w + 1] {
                    let sample = self.samples[n];
                    if sample.z.is_finite() {
                        tone += sample.tone;
                        depth = depth.max(sample.z);
                        covered += 1;
                    }
                }
                if covered >= 2 {
                    mask |= bit;
                    // Darken the far strand beside a crossing. Stage padding
                    // isolates the stencil from the adjoining rows.
                    let mut contact = 0.;
                    if k >= 4 * self.w + 4
                        && k + 4 * self.w + 4 < self.samples.len()
                        && k % self.w >= 4
                        && k % self.w + 4 < self.w
                    {
                        for offset in [2, 2 * self.w, 4, 4 * self.w] {
                            for neighbor in [k - offset, k + offset] {
                                contact +=
                                    (self.samples[neighbor].z - depth - 0.15).clamp(0., 0.33);
                            }
                        }
                    }
                    let value = (tone / covered as f32 - 0.22 * contact).max(0.);
                    light += value * (0.54 + 0.115 * covered as f32);
                }
            }
            let level = light / mask.count_ones().max(1) as f32;
            *cell = Cell {
                mask,
                tone: (level.clamp(0., 1.) * 255.).round() as u8,
            };
        }
    }

    /// An emissive image has no solid surfaces to shadow each other.
    /// Keep thin, bright lines visible even when they share a terminal
    /// cell with a dim wisp. Dither the edges in a fixed spatial pattern.
    pub fn resolve_light(&mut self) {
        let w = self.w;
        for (index, cell) in self.cells.iter_mut().enumerate() {
            let left = index % (w / 4) * 4;
            let top = index / (w / 4) * 8;
            let mut mask = 0u8;
            let mut sum = 0.;
            let mut peak = 0_f32;
            for (i, bit) in BITS.iter().enumerate() {
                let x = left + i % 2 * 2;
                let y = top + i / 2 * 2;
                let k = y * w + x;
                let l = |j: usize| self.samples[j].tone;
                let mut light = 0.2125 * (l(k) + l(k + 1) + l(k + w) + l(k + w + 1));
                if x >= 2 && y >= 2 && x + 3 < w && y + 3 < self.h {
                    light += 0.0375
                        * (l(k - 1)
                            + l(k + 2)
                            + l(k + w - 1)
                            + l(k + w + 2)
                            + l(k - w)
                            + l(k - w + 1)
                            + l(k + 2 * w)
                            + l(k + 2 * w + 1));
                }
                let threshold = 0.055 + 0.008 * ((x / 2 * 5 + y / 2 * 3) % 13) as f32;
                if light > threshold {
                    mask |= bit;
                    sum += light;
                    peak = peak.max(light);
                }
            }
            let level = 0.69 * sum / mask.count_ones().max(1) as f32 + 0.31 * peak;
            *cell = Cell {
                mask,
                tone: (255. * level.min(1.)).round() as u8,
            };
        }
    }
}
