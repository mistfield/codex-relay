use crate::{
    black_hole::{self, infall},
    cinder::{self, Cinder, Stage},
    planets,
    render::Canvas,
    scene, stellar,
};
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

// The color ramps are deliberately independent of geometry and lighting.
pub const PALETTES: [(&str, [u32; 6]); 6] = [
    (
        "Aurora",
        [0x122e48, 0x236079, 0x17999f, 0x44d7c4, 0xa0f3da, 0xf2fff6],
    ),
    (
        "Ice",
        [0x172748, 0x375491, 0x558bdc, 0x86c6fc, 0xc4e6ff, 0xfaffff],
    ),
    (
        "Lime",
        [0x17393a, 0x267455, 0x54ac65, 0x9edd72, 0xd0f8a2, 0xf7ffe9],
    ),
    (
        "Iris",
        [0x27205c, 0x544691, 0x8663d9, 0xb296ff, 0xdbc7ff, 0xfff5ff],
    ),
    (
        "Solar",
        [0x502134, 0x9d4936, 0xe37d3c, 0xffb558, 0xffdf97, 0xfff8df],
    ),
    (
        "Rose",
        [0x481b49, 0x893265, 0xd55082, 0xff88a0, 0xffbecc, 0xfff6ed],
    ),
];

pub const SKY: [(&str, [u32; 6]); 6] = [
    (
        "Corona",
        [0x542838, 0xa64831, 0xe87b35, 0xffbf54, 0xffecad, 0xffffff],
    ),
    (
        "Ocean",
        [0x102248, 0x22599b, 0x2788b7, 0x4cc6c1, 0x94e8ec, 0xf5ffff],
    ),
    (
        "Dawn",
        [0x222746, 0x586e98, 0x88aed9, 0xe8b788, 0xffd480, 0xfff9e1],
    ),
    (
        "Iris",
        [0x171a53, 0x494498, 0x8269c9, 0xde98e3, 0xffc4da, 0xfff6ee],
    ),
    PALETTES[4],
    (
        "Ruby",
        [0x481035, 0x953463, 0xd34968, 0xfb7661, 0xffb889, 0xfff0e1],
    ),
];

pub const STELLAR: [(&str, [u32; 6]); 6] = [
    SKY[3], // Iris
    (
        "Cobalt",
        [0x101545, 0x22399c, 0x3c72ee, 0x67baff, 0xa4edff, 0xfaffff],
    ),
    (
        "Lagoon",
        [0x07303b, 0x096165, 0x139a86, 0x4de1ae, 0xb3fbc9, 0xfffff0],
    ),
    (
        "Honey",
        [0x120e18, 0x853928, 0xd87320, 0xffb934, 0xffe492, 0xfffced],
    ),
    (
        "Opal",
        [0x131939, 0x384884, 0x817cc3, 0xe39caa, 0xffcf96, 0xfffaea],
    ),
    SKY[5], // Ruby
];

pub const DISK: [(&str, [u32; 6]); 6] = [
    SKY[3], // Iris
    (
        "Pearl",
        [0x301e23, 0x83594c, 0xd79976, 0xffcda5, 0xffebce, 0xfffcf6],
    ),
    (
        "Copper",
        [0x351522, 0x8e372b, 0xd66133, 0xff9f51, 0xffdb9a, 0xfffbed],
    ),
    PALETTES[1], // Ice
    STELLAR[2],  // Lagoon
    STELLAR[4],  // Opal
];

// The six Infall studies share warm light against an unpainted shadow.
// Keep Pearl and Copper on their original keys for direct comparison.
pub const INFALL: [(&str, [u32; 6]); 6] = [
    (
        "Amber",
        [0x210f07, 0x77330c, 0xcb6211, 0xffa525, 0xffd779, 0xfff6d7],
    ),
    DISK[1],
    DISK[2],
    (
        "Solar",
        [0x241710, 0x835420, 0xd49228, 0xffce50, 0xffed9d, 0xffffec],
    ),
    (
        "Gold",
        [0x26150d, 0x874323, 0xe67c2c, 0xffbc63, 0xffe6ac, 0xfffff2],
    ),
    (
        "Ember",
        [0x240b07, 0x7e1e09, 0xca400d, 0xff7e20, 0xffc362, 0xfff2c4],
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Classic,
    Planets,
    Stellar,
    BlackHole,
    Infall,
}

impl Edition {
    fn names(self) -> [&'static str; 6] {
        match self {
            Self::Classic => scene::NAMES,
            Self::Planets => planets::NAMES,
            Self::Stellar => stellar::NAMES,
            Self::BlackHole => black_hole::NAMES,
            Self::Infall => infall::NAMES,
        }
    }

    fn colors(self) -> &'static [(&'static str, [u32; 6]); 6] {
        match self {
            Self::Classic => &PALETTES,
            Self::Planets => &SKY,
            Self::Stellar => &STELLAR,
            Self::BlackHole => &DISK,
            Self::Infall => &INFALL,
        }
    }
}

use codex_relay::cinder::screen::{Color, SPIN, Style, Surface};
pub use codex_relay::cinder::{FPS, screen::Size};

pub struct Frame {
    pub edition: Edition,
    pub model: usize,
    pub palette: usize,
    pub seconds: f32,
    pub paused: bool,
    pub cinder: Option<Cinder>,
}

impl Frame {
    pub fn is_cinder(&self) -> bool {
        self.edition == Edition::Infall && self.model == infall::CINDER
    }

    pub fn colors(&self) -> (&'static str, [u32; 6]) {
        if self.is_cinder() {
            ("Sky White", cinder::INK)
        } else {
            self.edition.colors()[self.palette]
        }
    }

    fn exposure(&self) -> f32 {
        match self.edition {
            Edition::Classic => 1.,
            Edition::Planets => planets::exposure(self.model, self.seconds),
            Edition::Stellar => stellar::exposure(self.model, self.seconds),
            Edition::BlackHole => black_hole::exposure(self.model, self.seconds),
            Edition::Infall => {
                infall::exposure(self.model, self.cinder.map_or(self.seconds, |c| c.motion()))
            }
        }
    }

    fn draw(&self, canvas: &mut Canvas, zoom: i8) {
        let draw = match self.edition {
            Edition::Classic => scene::draw,
            Edition::Planets => planets::draw,
            Edition::Stellar => stellar::draw,
            Edition::BlackHole => black_hole::draw,
            Edition::Infall => {
                let zoom = 1.12_f32.powi(zoom.into());
                if let Some(c) = self.cinder {
                    return infall::draw_at(canvas, self.model, self.seconds, c.motion(), zoom);
                }
                return infall::draw(canvas, self.model, self.seconds, zoom);
            }
        };
        draw(canvas, self.model, self.seconds);
    }

    fn phase(&self) -> usize {
        (self.seconds / 3.) as usize % 4
    }

    fn title(&self) -> String {
        if self.exposure() == 0. {
            return "codex-relay".to_string();
        }
        let spin = if self.paused {
            'Ⅱ'
        } else {
            SPIN[(self.seconds * 10.) as usize % 10]
        };
        let switching = self
            .cinder
            .map_or_else(|| self.phase() == 2, |c| c.stage() == Stage::Switching);
        let route = if switching { "6 → 12 · " } else { "" };
        let name = self.edition.names()[self.model];
        let palette = self.colors().0;
        if self.cinder.is_some() {
            return format!("{spin} codex-relay · {route}{name} · {palette}");
        }
        if self.edition == Edition::Infall {
            return format!(
                "{spin} codex-relay · {route}← {:02} {name} · {palette} →",
                self.model + 1
            );
        }
        format!(
            "{spin} codex-relay · {route}{:02} {} · {}",
            self.model + 1,
            name,
            palette
        )
    }

    fn caption(&self, width: usize) -> String {
        let checking = ["Checking accounts", "Checking", "…"];
        let switching = ["Switching accounts · 6 → 12", "Switching 6 → 12", "6 → 12"];
        let choices = if let Some(c) = self.cinder {
            match c.stage() {
                Stage::Checking => checking,
                Stage::Switching => switching,
                Stage::Dark => return String::new(),
                Stage::Waiting => {
                    let t = c.stage_age() as u64;
                    let timer = if t < 3600 {
                        format!("{:02}:{:02}", t / 60, t % 60)
                    } else {
                        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
                    };
                    let elapsed = format!("Waiting for an account · {timer}");
                    if elapsed.width() <= width {
                        return elapsed;
                    }
                    ["Waiting for an account", "Waiting", "…"]
                }
            }
        } else {
            match self.phase() {
                0 => checking,
                1 => ["Account 6 selected", "Account 6", "6"],
                2 => switching,
                _ => ["Account 12 selected", "Account 12", "12"],
            }
        };
        choices
            .into_iter()
            .find(|s| s.width() <= width)
            .unwrap_or("")
            .to_owned()
    }
}

pub struct Display {
    pub size: Size,
    pub zoom: i8,
    title: String,
    surface: Surface,
    cached_view: Option<(Edition, usize, i8, bool)>,
}

impl Display {
    pub fn new(size: Size) -> Self {
        Self::from_surface(Surface::layout(size, Color::Rgb, 96, 28, 1.32))
    }

    pub fn for_edition(size: Size, edition: Edition) -> Self {
        if edition == Edition::Infall {
            Self::from_surface(Surface::cinder(size, Color::Rgb))
        } else {
            Self::new(size)
        }
    }

    fn from_surface(surface: Surface) -> Self {
        Self {
            size: surface.size,
            zoom: 0,
            surface,
            title: String::new(),
            cached_view: None,
        }
    }
    // Keep one orbit of uncolored cells, never terminal commands. Repainting
    // still honors palette changes, pause, jumps and the previous screen.
    // Display is rebuilt on resize. Slow motion samples between these frames.
    pub fn play(&mut self, frame: &Frame, speed: f64) -> String {
        if !matches!(frame.edition, Edition::BlackHole | Edition::Infall)
            || speed != 1.
            || !self.surface.has_art()
        {
            return self.paint(frame);
        }
        // Round to the nearest sample. Truncation can repeat frame 62 when
        // converting 63 / 30 seconds back to a tick in single precision.
        let period = scene::SECONDS as usize * FPS;
        let tick = (frame.seconds * FPS as f32).round() as usize % period;
        let snapped = Frame {
            seconds: tick as f32 / FPS as f32,
            ..*frame
        };
        // Match the last queued pose exactly, even when the result arrives
        // between ticks. Transient frames must not replace the steady orbit.
        if frame.cinder.is_some_and(|c| c.motion() != 0.) {
            return self.paint(&snapped);
        }
        let view = (
            frame.edition,
            frame.model,
            self.zoom,
            frame.cinder.is_some(),
        );
        if self.cached_view != Some(view) {
            self.surface.reset_orbit();
            self.cached_view = Some(view);
        }

        self.surface
            .sample(tick, |canvas| snapped.draw(canvas, self.zoom));
        self.encode(&snapped)
    }

    pub fn paint(&mut self, frame: &Frame) -> String {
        if self.surface.has_art() {
            frame.draw(&mut self.surface.canvas, self.zoom);
        }
        self.encode(frame)
    }

    fn encode(&mut self, frame: &Frame) -> String {
        let mut out = String::with_capacity(12_000);
        out.push_str("\x1b[?2026h");
        let title = frame.title();
        if title != self.title {
            let _ = write!(out, "\x1b]0;{title}\x07");
            self.title = title;
        }
        let caption = frame.caption(self.size.width.saturating_sub(1));
        let style = if let Some(c) = frame.cinder {
            Style::sky_white(&caption, c.stage_age(), frame.exposure())
        } else {
            let t = frame.seconds % 3.;
            Style {
                stops: frame.colors().1,
                exposure: frame.exposure(),
                caption: &caption,
                age: t,
                fade: (t.min(3. - t) * 6.).clamp(0.16, 1.),
                dim_ink: 0x13151b,
            }
        };
        self.surface.encode(&mut out, &style);
        out.push_str("\x1b[0m\x1b[?2026l");
        out
    }
}
