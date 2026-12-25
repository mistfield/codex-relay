//! Cinder in Sky White. The disk keeps turning while the account probe
//! runs. The reveal and final collapse have their own independent phase.
pub mod disk;
pub mod grains;
pub mod lens;
pub mod render;
pub mod screen;

use disk::{Camera, Disk, light_disk};
use grains::Sky;
use render::{Canvas, Cell};
use std::f32::consts::TAU;
pub const SECONDS: f32 = 12.;
pub const FPS: usize = 30;

pub fn ease(start: f32, end: f32, time: f32) -> f32 {
    let x = ((time - start) / (end - start)).clamp(0., 1.);
    x * x * (3. - 2. * x)
}

pub fn pulse(time: f32, peak: f32, width: f32) -> f32 {
    let d = (time - peak) / width;
    (1. - d * d).max(0.).powi(2)
}

pub fn blackout(t: f32) -> f32 {
    let t = t.rem_euclid(SECONDS);
    1. - ease(8.12, 8.55, t) + ease(9.28, 9.78, t)
}

pub fn pull(t: f32) -> f32 {
    ease(5.59, 8.54, t) - ease(8.85, 10.98, t)
}

pub fn draw(c: &mut Canvas, orbit: f32, t: f32, zoom: f32) {
    if blackout(t) == 0. {
        c.cells.fill(Default::default());
        return;
    }
    let a = TAU * orbit / SECONDS;
    let s = pull(t);
    let camera = Camera {
        roll: -0.28 - 0.087 * a.sin() + 0.17 * s,
        elevation: 0.085 + 0.018 * a.cos(),
        thickness: 0.022,
        contrast: 0.49,
        zoom: 1.01 + 0.18 * s,
        lift: 0.,
        pan: 0.,
    };
    let (w, h) = c.half_extents();
    let scale = (w / 2.84).min(h / 2.04) * camera.zoom * zoom;
    let mut disk = Disk::new(camera, t, a + 4. * 1.17, s);
    disk.gas_light = 0.59 * (1. - ease(0.26, 0.9, s));
    disk.halo = true;
    light_disk(c, &mut disk, scale);
    Sky::new(&disk, c, scale, a).cinder(c);
    c.resolve_light();
    let cols = c.columns();
    glow(&mut c.cells, cols);
}

// Sky White. Leave a trace of violet in the scattered light. The brightest
// points are pure white so the disk still shines through the Braille gaps.
pub const INK: [u32; 6] = [0x2a2d41, 0x9095b0, 0xc6c8de, 0xece8f6, 0xf8f7ff, 0xffffff];

/// Diffuse light onto existing dots only. The 9 × 5 filter accounts for
/// tall cells. Its result is cached with the orbit, before palette lookup.
fn glow(cells: &mut [Cell], cols: usize) {
    if cells.is_empty() {
        return;
    }
    const X: [u32; 9] = [1, 4, 8, 12, 14, 12, 8, 4, 1];
    const Y: [u32; 5] = [1, 4, 6, 4, 1];
    let mut horizontal = vec![0_u32; cells.len()];
    for (row, light) in cells
        .chunks_exact(cols)
        .zip(horizontal.chunks_exact_mut(cols))
    {
        for (x, cell) in row.iter().enumerate() {
            if cell.mask == 0 {
                continue;
            }
            // Blend linear and squared intensity to keep the faint lower
            // arc luminous without saturating the near side of the disk.
            let tone = u32::from(cell.tone);
            let power = tone * (tone + 255) / 2 * cell.mask.count_ones();
            for (offset, weight) in X.iter().enumerate() {
                if let Some(value) = light.get_mut((x + offset).wrapping_sub(X.len() / 2)) {
                    *value += weight * power;
                }
            }
        }
    }
    for (i, cell) in cells.iter_mut().enumerate() {
        if cell.mask == 0 {
            continue;
        }
        let mut sum = 0;
        for (offset, weight) in Y.iter().enumerate() {
            let pos = (i + offset * cols).wrapping_sub((Y.len() / 2) * cols);
            if let Some(value) = horizontal.get(pos) {
                sum += weight * value;
            }
        }
        // Brighten the remaining headroom without clipping highlights.
        let blurred = sum / (64 * 16 * 8 * 255);
        let headroom = 255 - u32::from(cell.tone);
        cell.tone += ((headroom * blurred + 127) / 255) as u8;
    }
}

/// The reveal and collapse are segments of the original 12-second study.
/// Only the orbit loops while Relay waits for an account.
pub fn reveal(fraction: f32) -> f32 {
    9.28 + (11. - 9.28) * fraction.clamp(0., 1.)
}
pub fn collapse(fraction: f32) -> f32 {
    5.25 + (8.55 - 5.25) * fraction.clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_reaches_nearby_dots_without_filling_gaps_or_wrapping_rows() {
        let hot = Cell {
            mask: 255,
            tone: 255,
        };
        let dim = Cell { mask: 1, tone: 35 };
        let mut cells = [Cell::default(); 17 * 9];
        let center = 4 * 17;
        cells[center] = hot;
        for i in [center - 1, center + 1, center + 5] {
            cells[i] = dim;
        }
        let original = cells;
        glow(&mut cells, 17);
        assert_eq!(cells[center], hot);
        assert!(cells[center + 1].tone > dim.tone);
        assert_eq!(cells[center - 1], cells[center + 5]);
        for (before, after) in original.iter().zip(cells) {
            assert_eq!(after.mask, before.mask);
            if before.mask == 0 {
                assert_eq!(after, *before);
            }
        }
        cells.fill(hot);
        glow(&mut cells, 17);
        assert!(cells.iter().all(|cell| *cell == hot));
    }
}
