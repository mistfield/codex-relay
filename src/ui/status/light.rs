//! True-colour accents for Kitty. Text and geometry stay fixed during motion.
//! Both account names are readable on the very first frame.
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

type Rgb = [u8; 3];

const AMBER: Rgb = [224, 175, 104];
const HONEY: Rgb = [255, 239, 189];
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

/// A single soft glint sweeps the label. Idle sections use one SGR sequence.
pub(super) fn checking(icon: char, ms: u64) -> String {
    let head = (ms % 1150) as f32 / 29. - 4.5;
    let mut out = String::with_capacity(220);
    let mut last = AMBER;
    ink(&mut out, last);
    let _ = write!(out, "{icon}  ");
    for (i, ch) in "checking accounts".chars().enumerate() {
        let next = mix(AMBER, HONEY, glow(head - i as f32, 4.5));
        if next != last {
            ink(&mut out, next);
            last = next;
        }
        out.push(ch);
    }
    out.push_str("\x1b[0m");
    out
}

/// The light travels along the arrow and comes to rest at the destination.
/// This is a direction cue, independent of the duration of the history read.
pub(super) fn switching(from: &str, to: &str, width: usize, ms: u64) -> Option<String> {
    let span = width.checked_sub("✦  switching   → ".width() + from.width() + to.width() + 1)?;
    let span = span.min(7);
    if span < 3 || from.is_empty() || to.is_empty() {
        return None;
    }
    let sweep = (ms % 1550) as f32 / 620.;
    let position = sweep * (span + 2) as f32 - 1.;
    let mut out = String::with_capacity(340);
    ink(&mut out, mix(LILAC, MINT, glow(sweep, 0.42)));
    out.push_str("✦  ");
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
