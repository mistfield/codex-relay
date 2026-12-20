//! True-colour accents. Text and geometry stay fixed during motion.
//! Both account names are readable on the very first frame.
use super::PERIOD_MS;
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

type Rgb = [u8; 3];

const LEAF: Rgb = [158, 206, 106];
const APRICOT: Rgb = [255, 181, 112];
const HONEY: Rgb = [255, 230, 174];
const SKY: Rgb = [125, 207, 255];
const MINT: Rgb = [186, 255, 244];
const LILAC: Rgb = [187, 154, 247];
const TRACK: Rgb = [72, 84, 116];

fn mix(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    std::array::from_fn(|i| {
        (a[i] as f32 + (b[i] as f32 - a[i] as f32) * amount.clamp(0., 1.)).round() as u8
    })
}

fn ink(out: &mut String, [r, g, b]: Rgb) {
    let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
}

fn glow(distance: f32, radius: f32) -> f32 {
    let x = (1. - distance.abs() / radius).max(0.);
    x * x * (3. - 2. * x)
}

fn pulse(ms: u64) -> f32 {
    let phase = (ms % PERIOD_MS) as f32 / PERIOD_MS as f32;
    0.5 + 0.5 * (std::f32::consts::TAU * phase).cos()
}

/// The status keeps its own green even with a monochrome ANSI palette.
/// Only the crescent breathes. At rest the label never changes brightness.
pub(super) fn active(icon: Option<char>, label: &str, ms: u64) -> String {
    let mut out = String::with_capacity(72);
    if let Some(icon) = icon {
        let amount = if icon == '☾' { 0. } else { pulse(ms) };
        ink(&mut out, mix(LEAF, [198, 241, 154], amount));
        let _ = write!(out, "{icon}  ");
    }
    ink(&mut out, LEAF);
    out.push_str(label);
    out.push_str("\x1b[0m");
    out
}

fn sparkle(out: &mut String, icon: char, ms: u64) {
    ink(out, mix(LILAC, [235, 244, 255], pulse(ms).powi(2)));
    let _ = write!(out, "{icon}  ");
}

/// Keep the hourglass the same colour through the handoff to the queue.
/// Only the full checking label gets a glint, so the timer stays steady.
pub(super) fn waiting(icon: Option<char>, label: &str, sweep_ms: Option<u64>) -> String {
    let capacity = if sweep_ms.is_some() {
        220
    } else {
        label.len() + 32
    };
    let mut out = String::with_capacity(capacity);
    ink(&mut out, APRICOT);
    if let Some(icon) = icon {
        let _ = write!(out, "{icon}  ");
    }
    if let Some(ms) = sweep_ms {
        let head = (ms % 1150) as f32 / 29. - 4.5;
        let mut last = APRICOT;
        for (i, ch) in label.chars().enumerate() {
            let next = mix(APRICOT, HONEY, glow(head - i as f32, 4.5));
            if next != last {
                ink(&mut out, next);
                last = next;
            }
            out.push(ch);
        }
    } else {
        out.push_str(label);
    }
    out.push_str("\x1b[0m");
    out
}

/// One sweep from the star to the account number. Keep every cell in place.
pub(super) fn selected(star: char, account: &str, ms: u64) -> String {
    let mut out = String::with_capacity(256);
    let head = ms as f32 / 36. - 1.;
    sparkle(&mut out, star, ms);
    for (i, ch) in "account ".chars().enumerate() {
        ink(&mut out, mix(SKY, MINT, glow(head - i as f32 - 2., 3.)));
        out.push(ch);
    }
    ink(&mut out, mix(SKY, [237, 255, 253], glow(head - 10., 4.)));
    let _ = write!(out, "\x1b[1m{account}\x1b[0m");
    ink(&mut out, SKY);
    out.push_str(" selected\x1b[0m");
    out
}

/// The light travels along the arrow and comes to rest at the destination.
/// This is a direction cue, independent of the duration of the history read.
pub(super) fn switching(star: char, from: &str, to: &str, width: usize, ms: u64) -> Option<String> {
    let span = width.checked_sub("✦  switching   → ".width() + from.width() + to.width() + 1)?;
    let span = span.min(7);
    if span < 3 || from.is_empty() || to.is_empty() {
        return None;
    }
    let sweep = (ms % PERIOD_MS) as f32 / 620.;
    let position = sweep * (span + 2) as f32 - 1.;
    let mut out = String::with_capacity(340);
    sparkle(&mut out, star, ms);
    ink(&mut out, SKY);
    out.push_str("switching  ");
    ink(&mut out, LILAC);
    let _ = write!(out, "{from} ");
    for i in 0..span {
        let distance = position - i as f32;
        let base = mix(LILAC, SKY, i as f32 / span as f32);
        let trail = mix(TRACK, base, 0.22 + 0.74 * glow(distance - 1., 3.6));
        ink(&mut out, mix(trail, MINT, glow(distance, 1.6)));
        out.push('─');
    }
    let arrival = glow(position - span as f32 - 0.6, 2.5);
    ink(&mut out, mix(SKY, MINT, arrival));
    out.push_str("→ ");
    ink(&mut out, mix(SKY, [237, 255, 253], arrival));
    let _ = write!(out, "\x1b[1m{to}\x1b[0m");
    Some(out)
}
