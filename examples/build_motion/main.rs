//! Rebuild the optional Rio motion font from the classic HUD font.
#[path = "../../src/ui/status/glyphs.rs"]
mod glyphs;
mod shapes;

use anyhow::{Context, Result, bail, ensure};
use glyphs::{CLOCK_SLOTS, FRAMES, POUR_FRAMES, TURN_FRAMES, V4_STEP};
use std::{f64::consts::TAU, fs, path::Path};
use write_fonts::{
    FontBuilder, dump_table,
    from_obj::ToOwnedTable,
    read::{
        FontRef, TableProvider,
        tables::glyf::{CurvePoint, Glyph},
    },
    tables::{
        cmap::Cmap,
        glyf::{Bbox, Contour, GlyfLocaBuilder, SimpleGlyph},
        head::Head,
        hhea::Hhea,
        hmtx::{Hmtx, LongMetric},
        maxp::Maxp,
        name::{Name, NameRecord},
        os2::Os2,
        post::Post,
    },
    types::{Fixed, GlyphId, LongDateTime, NameId, Tag},
};

const STATIC_MOON: char = '\u{e90c}';
const WIDTH: u16 = 1000;

fn crescent(source: &FontRef<'_>) -> Result<Vec<CurvePoint>> {
    let id = source
        .cmap()?
        .map_codepoint(STATIC_MOON)
        .context("missing classic moon")?;
    let Some(Glyph::Simple(moon)) = source
        .loca(None)?
        .get(id, &source.glyf()?)
        .and_then(|g| g.into_glyph())
    else {
        bail!("expected a simple classic moon glyph");
    };
    let end = moon
        .end_pts_of_contours()
        .first()
        .context("missing crescent")?
        .get();
    let count = usize::from(end) + 1;
    let points: Vec<_> = moon.points().take(count).collect();
    ensure!(points.len() == count, "incomplete crescent");
    Ok(points)
}

fn names() -> Name {
    let mut records = Vec::new();
    // Mac Roman and Windows Unicode names, in platform and name ID order.
    for (platform, encoding, language) in [(1, 0, 0), (3, 1, 0x409)] {
        for (id, value) in [
            (NameId::FAMILY_NAME, "CodexHUDMotion"),
            (NameId::SUBFAMILY_NAME, "Regular"),
            (NameId::UNIQUE_ID, "CodexHUDMotion-Regular"),
            (NameId::FULL_NAME, "CodexHUDMotion Regular"),
            (NameId::VERSION_STRING, "Version 1.2"),
            (NameId::POSTSCRIPT_NAME, "CodexHUDMotion-Regular"),
        ] {
            records.push(NameRecord::new(
                platform,
                encoding,
                language,
                id,
                value.to_owned().into(),
            ));
        }
    }
    Name::new(records)
}

#[derive(Default)]
struct MotionFont {
    glyphs: Vec<(String, SimpleGlyph)>,
    mapping: Vec<(char, GlyphId)>,
}

impl MotionFont {
    fn add(&mut self, name: String, contours: Vec<Contour>) -> GlyphId {
        let id = GlyphId::new(self.glyphs.len() as u32);
        let mut glyph = SimpleGlyph {
            contours,
            ..Default::default()
        };
        glyph.recompute_bounding_box();
        self.glyphs.push((name, glyph));
        id
    }

    fn draw(crescent: &[CurvePoint]) -> Self {
        let mut font = Self::default();
        font.add(".notdef".into(), vec![]);
        let space = font.add("space".into(), vec![]);
        font.mapping.push((' ', space));
        for n in 0..FRAMES {
            let phase = TAU * f64::from(n) / f64::from(FRAMES);
            let moon = font.add(format!("moon{n:02}"), shapes::moon(crescent, phase));
            let star = font.add(format!("star{n:02}"), shapes::star(phase));
            font.mapping.push((glyphs::moon(n), moon));
            font.mapping.push((glyphs::star(n), star));
            // A terminal can reload the font while an older shell is running.
            if n % V4_STEP == 0 {
                font.mapping.push((glyphs::classic_moon(n), moon));
            }
            if n == 0 {
                font.mapping.push((STATIC_MOON, moon));
            }
        }
        // Six repetitions share one set of 48 outlines in the old clock range.
        let poses = POUR_FRAMES + TURN_FRAMES;
        for n in 0..poses {
            let id = font.add(format!("hourglass{n:02}"), shapes::hourglass(n));
            for slot in (u64::from(n)..CLOCK_SLOTS).step_by(poses as usize) {
                font.mapping.push((glyphs::clock(slot), id));
            }
        }
        font
    }

    fn encode(self, source: &FontRef<'_>) -> Result<Vec<u8>> {
        let mut outlines = GlyfLocaBuilder::new();
        let mut max_points = 0;
        let mut max_contours = 0;
        for (_, glyph) in &self.glyphs {
            outlines.add_glyph(glyph)?;
            let points: usize = glyph.contours.iter().map(Contour::len).sum();
            max_points = max_points.max(points);
            max_contours = max_contours.max(glyph.contours.len());
        }
        let maxp = Maxp {
            num_glyphs: self.glyphs.len().try_into()?,
            max_points: Some(max_points.try_into()?),
            max_contours: Some(max_contours.try_into()?),
            ..source.maxp()?.to_owned_table()
        };
        let (glyf, loca, format) = outlines.build();
        let bounds = self
            .glyphs
            .iter()
            .filter(|(_, g)| !g.contours.is_empty())
            .map(|(_, g)| g.bbox)
            .reduce(Bbox::union)
            .context("no outlines")?;

        // Keep the classic font's vertical metrics. Derive horizontal bearings
        // from each outline, with one shared advance width for the whole font.
        let time = LongDateTime::new(3_800_000_000);
        let head = Head {
            font_revision: Fixed::from_f64(1.2),
            created: time,
            modified: time,
            x_min: bounds.x_min,
            x_max: bounds.x_max,
            y_min: bounds.y_min,
            y_max: bounds.y_max,
            index_to_loc_format: format as i16,
            ..source.head()?.to_owned_table()
        };
        let hhea = Hhea {
            advance_width_max: WIDTH.into(),
            min_left_side_bearing: bounds.x_min.into(),
            min_right_side_bearing: (WIDTH as i16 - bounds.x_max).into(),
            x_max_extent: bounds.x_max.into(),
            number_of_h_metrics: 1,
            ..source.hhea()?.to_owned_table()
        };
        let bearings = self
            .glyphs
            .iter()
            .skip(1)
            .map(|(_, g)| g.bbox.x_min)
            .collect();
        let hmtx = Hmtx::new(vec![LongMetric::new(WIDTH, 0)], bearings);
        let mut post = Post::new_v2(self.glyphs.iter().map(|(name, _)| name.as_str()));
        post.is_fixed_pitch = 1;
        let os2 = Os2 {
            x_avg_char_width: WIDTH as i16,
            ach_vend_id: Tag::new(b"????"),
            us_last_char_index: glyphs::star(FRAMES - 1) as u16,
            sx_height: Some(0),
            s_cap_height: Some(0),
            ..source.os2()?.to_owned_table()
        };
        // OS/2 v3 and v4 share a layout. Preserve v3 for the published font.
        let mut os2 = dump_table(&os2)?;
        os2[..2].copy_from_slice(&3_u16.to_be_bytes());
        Ok(FontBuilder::new()
            .add_table(&head)?
            .add_table(&hhea)?
            .add_table(&maxp)?
            .add_raw(Tag::new(b"OS/2"), os2)
            .add_table(&hmtx)?
            .add_table(&Cmap::from_mappings(self.mapping)?)?
            .add_table(&loca)?
            .add_table(&glyf)?
            .add_table(&names())?
            .add_table(&post)?
            .build())
    }
}

fn build() -> Result<Vec<u8>> {
    let source = FontRef::new(include_bytes!("../../assets/CodexHUDv4.ttf"))?;
    MotionFont::draw(&crescent(&source)?).encode(&source)
}

fn main() -> Result<()> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/CodexHUDMotion.ttf");
    let bytes = build()?;
    if fs::read(&path).as_deref().ok() == Some(&bytes) {
        println!("Already up to date: {}", path.display());
        return Ok(());
    }
    fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    println!("Built {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn rebuild_matches_the_shipped_font() -> Result<()> {
        let expected = include_bytes!("../../assets/CodexHUDMotion.ttf");
        let actual = build()?;
        ensure!(
            actual == expected,
            "motion font changed, rebuild with `cargo run --locked --example build_motion`"
        );
        Ok(())
    }

    #[test]
    fn all_poses_have_outlines_and_classic_slots_reuse_them() -> Result<()> {
        let bytes = build()?;
        let font = FontRef::new(&bytes)?;
        let cmap = font.cmap()?;
        let loca = font.loca(None)?;
        let glyf = font.glyf()?;
        let id = |ch| cmap.map_codepoint(ch).expect("missing HUD character");
        let mut unique = HashSet::new();
        for ch in ('\u{ea40}'..='\u{ea87}').chain('\u{e910}'..='\u{e93f}') {
            let gid = id(ch);
            assert!(unique.insert(gid), "duplicate pose at {ch:?}");
            assert!(loca.get(gid, &glyf).unwrap().glyph().is_some());
        }
        assert_eq!(unique.len(), 36 + 36 + 48);
        for n in 0..12 {
            assert_eq!(id(glyphs::classic_moon(3 * n)), id(glyphs::moon(3 * n)));
        }
        assert_eq!(id(STATIC_MOON), id(glyphs::moon(0)));
        for tick in 0..288 {
            assert_eq!(id(glyphs::clock(tick)), id(glyphs::clock(tick % 48)));
        }
        Ok(())
    }
}
