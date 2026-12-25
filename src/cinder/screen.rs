//! Incremental Braille output shared with the offline gallery.
//! The caller owns the alternate screen, title and synchronized updates.
use super::render::{Canvas, Cell};
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

pub const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

fn mix(a: u32, b: u32, k: f32) -> u32 {
    let mut rgb = 0;
    for n in [16, 8, 0] {
        let x = ((a >> n) & 255) as f32;
        let y = ((b >> n) & 255) as f32;
        rgb |= ((x + (y - x) * k).round() as u32) << n;
    }
    rgb
}

pub fn ramp(stops: [u32; 6]) -> [u32; 256] {
    std::array::from_fn(|i| {
        let x = i as f32 / 51.;
        let step = (x as usize).min(4);
        mix(stops[step], stops[step + 1], x - step as f32)
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub width: usize,
    pub height: usize,
    pub aspect_milli: usize,
}

impl Size {
    pub fn read() -> Option<Self> {
        // SAFETY: ioctl fills the winsize for the output PTY.
        let mut w: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut w) } != 0
            || w.ws_col == 0
            || w.ws_row == 0
        {
            return None;
        }
        let aspect = f32::from(w.ws_ypixel) * f32::from(w.ws_col)
            / (f32::from(w.ws_xpixel) * f32::from(w.ws_row));
        Some(Self {
            width: usize::from(w.ws_col),
            height: usize::from(w.ws_row),
            aspect_milli: if (1.1..=3.2).contains(&aspect) {
                (1000. * aspect) as usize
            } else {
                2000
            },
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Rgb,
    Grayscale,
    Mono,
}

impl Color {
    fn foreground(self, out: &mut String, rgb: u32) {
        let (r, g, b) = (rgb >> 16, (rgb >> 8) & 255, rgb & 255);
        match self {
            Self::Rgb => {
                let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
            }
            Self::Grayscale => {
                let luma = (3 * r + 6 * g + b) / 10;
                let index = match luma {
                    0..=4 => 16,
                    247.. => 231,
                    _ => 232 + ((luma - 3) / 10).min(23),
                };
                let _ = write!(out, "\x1b[38;5;{index}m");
            }
            Self::Mono => {}
        }
    }
}

pub struct Style<'a> {
    pub stops: [u32; 6],
    pub exposure: f32,
    pub caption: &'a str,
    pub age: f32,
    pub fade: f32,
    pub dim_ink: u32,
}

impl<'a> Style<'a> {
    pub fn sky_white(caption: &'a str, age: f32, exposure: f32) -> Self {
        Self {
            stops: super::INK,
            exposure,
            caption,
            age: age % 4.,
            fade: super::ease(0., 0.18, age),
            dim_ink: 0,
        }
    }

    fn label(&self, w: usize, y: usize, accent: u32, mode: Color) -> String {
        let mut out = format!("\x1b[{y};1H\x1b[2K");
        if self.exposure == 0. {
            return out;
        }
        let s = self.caption;
        let x = w.saturating_sub(s.width()) / 2 + 1;
        let _ = write!(out, "\x1b[{y};{x}H");
        if mode == Color::Mono {
            out.push_str(s);
            return out;
        }
        let fade = self.fade * self.exposure;
        let gleam = (self.age * 0.52) * (s.width() + 12) as f32 - 6.;
        let mut prev = None;
        for (i, c) in s.chars().enumerate() {
            let dist = (gleam - i as f32).abs();
            let color = match c {
                '0'..='9' | '→' => accent,
                '·' => 0x74808c,
                _ => mix(0xb2bac6, 0xf4f8ff, (1. - dist / 4.5).max(0.).powi(2)),
            };
            let rgb = mix(self.dim_ink, color, fade);
            if prev != Some(rgb) {
                mode.foreground(&mut out, rgb);
                prev = Some(rgb);
            }
            out.push(c);
        }
        out.push_str("\x1b[0m");
        out
    }
}

pub struct Surface {
    pub size: Size,
    cols: usize,
    rows: usize,
    pub canvas: Canvas,
    previous: Vec<Cell>,
    palette: Option<[u32; 6]>,
    exposure: f32,
    colors: [u32; 256],
    label: String,
    mode: Color,
    orbit: Vec<Vec<Cell>>,
}

impl Surface {
    pub fn cinder(size: Size, mode: Color) -> Self {
        Self::layout(size, mode, 192, 60, 1.20)
    }

    pub fn layout(size: Size, mode: Color, max_cols: usize, max_rows: usize, ratio: f32) -> Self {
        let aspect = size.aspect_milli as f32 * 0.001;
        let cols = size.width.saturating_sub(1).min(max_cols);
        let rows = size
            .height
            .saturating_sub(4)
            .min(max_rows)
            .min((cols as f32 / (ratio * aspect)) as usize);
        Self {
            size,
            cols,
            rows,
            mode,
            canvas: Canvas::new(cols, rows, aspect),
            previous: vec![Cell::default(); cols * rows],
            palette: None,
            exposure: 1.,
            colors: [0; 256],
            label: String::new(),
            orbit: Vec::new(),
        }
    }

    pub fn has_art(&self) -> bool {
        self.rows > 0
    }

    pub fn reset_orbit(&mut self) {
        self.orbit.clear();
    }

    // Cache a single orbit of geometry. Rebuild on a new view or resize.
    // Never replay escape codes, palette, caption or a transient collapse.
    pub fn sample(&mut self, tick: usize, draw: impl FnOnce(&mut Canvas)) {
        let period = super::SECONDS as usize * super::FPS;
        if self.orbit.is_empty() {
            self.orbit.resize_with(period, Vec::new);
        }
        let cells = &mut self.orbit[tick % period];
        if cells.is_empty() {
            draw(&mut self.canvas);
            cells.clone_from(&self.canvas.cells);
        } else {
            self.canvas.cells.copy_from_slice(cells);
        }
    }

    pub fn encode(&mut self, out: &mut String, style: &Style<'_>) {
        let Size { width, height, .. } = self.size;
        let mode = self.mode;
        if self.palette.is_none() {
            // Erase with the terminal's default attributes, even if the
            // previous program left a background color or reverse video on.
            out.push_str("\x1b[0m\x1b[H\x1b[2J");
        }
        let stops = style.stops;
        let swap = self.palette != Some(stops) || self.exposure != style.exposure;
        if self.palette != Some(stops) {
            self.palette = Some(stops);
            self.colors = ramp(stops);
        }
        self.exposure = style.exposure;
        let x = (width - self.cols) / 2 + 1;
        let y = height.saturating_sub(self.rows + 2).div_ceil(2) + 1;
        if self.rows > 0 {
            let mut color = None;
            for (j, row) in self.canvas.cells.chunks_exact(self.cols).enumerate() {
                let mut next = None;
                for (i, &cell) in row.iter().enumerate() {
                    let index = j * self.cols + i;
                    let old = &mut self.previous[index];
                    if (cell == *old || (mode == Color::Mono && cell.mask == old.mask))
                        && (!swap || cell.mask == 0)
                    {
                        continue;
                    }
                    *old = cell;
                    if next != Some(i) {
                        let _ = write!(out, "\x1b[{};{}H", y + j, x + i);
                    }
                    if cell.mask != 0 && color != Some(cell.tone) {
                        let rgb = self.colors[cell.tone as usize];
                        mode.foreground(
                            out,
                            if self.exposure < 1. {
                                mix(style.dim_ink, rgb, self.exposure)
                            } else {
                                rgb
                            },
                        );
                        color = Some(cell.tone);
                    }
                    out.push(cell.glyph());
                    next = Some(i + 1);
                }
            }
        }
        let label = style.label(
            width,
            (y + self.rows + 1).min(height),
            self.colors[193],
            mode,
        );
        if label != self.label {
            out.push_str(&label);
            self.label = label;
        }
    }
}
