// Text shapes with HarfRust on the face's font, with its own character map
// and advances, at 24 px in 26.6 fixed point, and:
// - the font's tables, including the AAT ones (morx, kerx, trak and the
//   rest) and `kern`: some system fonts, like Apple's Tibetan font Kailasa,
//   shape only through `morx`;
// - user features `frac=0`, `numr=0`, `dnom=0`, so that no automatic
//   fraction features apply;
// - no glyph extents, which keeps HarfRust's fallback mark positioning from
//   moving marks.
// A variable font shapes at its weight (regular unless made
// `Shaper::at_weight`), with its GSUB/GPOS feature variations.

use std::cell::Cell;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use harfrust::{
    Buffer, Direction, Feature, FontFuncs, GlyphExtents, GlyphId, Language, Script, ShapeOptions, ShapePlan,
    ShaperFont, Tag,
};
use mln_style::hash::HashMap;
use parking_lot::Mutex;
use smallvec::SmallVec;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::text::face::{Face, SDF_FONT_SIZE};
use crate::text::glyph::{FontData, Glyph, GlyphFont, GlyphID};

/// Where a shaped glyph goes, in pixels at 24 px: its offset from the pen,
/// and how far it moves the pen.
#[derive(Clone, Copy, PartialEq, Debug, Default, mln_wire::Wire)]
pub struct GlyphAdjust {
    pub x_offset: f32,
    pub y_offset: f32,
    pub advance: f32,
}

impl GlyphAdjust {
    #[must_use]
    pub fn new(x_offset: f32, y_offset: f32, advance: f32) -> Self {
        GlyphAdjust { x_offset, y_offset, advance }
    }
}

/// Shaped text: its glyphs in visual order, and where each goes.
#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct ShapedText {
    pub glyphs: Vec<GlyphID>,
    pub adjusts: Vec<GlyphAdjust>,
}

/// The language all text shapes in: "c", the C locale's.
fn default_language() -> Option<&'static Language> {
    static LANG: OnceLock<Option<Language>> = OnceLock::new();
    LANG.get_or_init(|| Language::new("c")).as_ref()
}

thread_local! {
    /// Reusable HarfRust buffer so shaping avoids per-run allocations.
    static SHAPE_BUFFER: Cell<Buffer> = Cell::new(Buffer::new());
}

/// The script of `c`, as an ISO 15924 tag. Combining marks inherit the
/// script of their bases, regardless of their own script. Uses the Unicode
/// version of HarfRust's own tables.
#[must_use]
pub(crate) fn unicode_script(c: char) -> [u8; 4] {
    if c.general_category() == GeneralCategory::NonspacingMark {
        return Script::INHERITED.tag().to_be_bytes();
    }
    harfrust::unicode::script(u32::from(c)).tag().to_be_bytes()
}

/// Shape plans by script tag and right-to-left direction.
type ShapePlans = HashMap<([u8; 4], bool), Arc<ShapePlan>>;

/// A font file that shapes text with HarfRust and draws its glyphs.
pub struct Shaper {
    font: GlyphFont,
    face: Face,
    /// Shape plans, cached per segment properties (script and direction).
    plans: Mutex<ShapePlans>,
}

/// The user features that turn off the fraction features.
fn no_fraction_features() -> [Feature; 3] {
    [
        Feature::new(Tag::new(b"frac"), 0, ..),
        Feature::new(Tag::new(b"numr"), 0, ..),
        Feature::new(Tag::new(b"dnom"), 0, ..),
    ]
}

/// The font's own glyph mapping and advances, without glyph extents.
struct NoGlyphExtents;

impl FontFuncs for NoGlyphExtents {
    fn glyph_extents(&self, _font: &ShaperFont<'_, '_>, _glyph: GlyphId) -> Option<GlyphExtents> {
        None
    }
}

impl Shaper {
    /// A shaper for the font in `data`, whose glyphs are of `font`. It
    /// keeps `data` instead of copying it.
    pub fn new(font: GlyphFont, data: impl Into<FontData>) -> Self {
        Shaper::at_weight(font, data, crate::text::weight::REGULAR_WEIGHT)
    }

    /// [`Shaper::new`], with a variable font at the OpenType `weight` within
    /// its `wght` axis rather than at regular weight.
    pub fn at_weight(font: GlyphFont, data: impl Into<FontData>, weight: f32) -> Self {
        Shaper { font, face: Face::new(data, weight), plans: Mutex::new(HashMap::default()) }
    }

    /// Whether the data is a font the shaper reads.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.face.is_valid()
    }

    /// The glyph the font maps `c` to, unshaped: `None` unless it has one
    /// that the shaper draws, a glyph other than `.notdef` with an outline
    /// it reads.
    #[must_use]
    pub fn glyph_of(&self, c: char) -> Option<GlyphID> {
        Some(GlyphID::with_type(self.face.glyph_of(c)?, self.font))
    }

    /// The glyph's coverage at 24 px, before the signed distance field.
    #[must_use]
    pub fn rasterize_glyph(&self, glyph: GlyphID) -> Glyph {
        self.face.rasterize_glyph(glyph)
    }

    fn plan(
        &self,
        font: &harfrust::Font,
        script: [u8; 4],
        rtl: bool,
        language: &Language,
        features: &[Feature],
    ) -> Arc<ShapePlan> {
        let mut plans = self.plans.lock();
        Arc::clone(plans.entry((script, rtl)).or_insert_with(|| {
            Arc::new(ShapePlan::new(font, direction(rtl), Some(to_script(script)), Some(language), features))
        }))
    }

    /// Appends the glyphs of `text`, one run of one direction in logical
    /// order, and where each goes. Glyphs come back in visual order, so a
    /// right-to-left run's glyphs come back reversed.
    pub fn shape(&self, text: &[char], rtl: bool, shaped: &mut ShapedText) {
        struct TextPart {
            range: Range<usize>,
            script: [u8; 4],
        }

        // No script, for a part that holds no letters yet.
        const INVALID: [u8; 4] = [0; 4];

        if text.is_empty() {
            return;
        }
        // An invalid font shapes nothing.
        let Some(font) = self.face.font() else {
            return;
        };

        let is_neutral = |script: &[u8; 4]| matches!(script, b"Zyyy" | b"Zinh" | b"Zzzz");

        let mut text_parts: SmallVec<[TextPart; 4]> = SmallVec::new();
        if rtl {
            // A right-to-left run may hold more than one script, such as
            // Hebrew and Arabic. Each script is shaped on its own, so the
            // font applies that script's rules, such as Arabic joining.
            // Spaces, punctuation, and marks belong to the letters before
            // them, or to the first letters.
            for (idx, &ch) in text.iter().enumerate() {
                let script = unicode_script(ch);
                let part_script = if is_neutral(&script) { INVALID } else { script };
                match text_parts.last_mut() {
                    Some(last) if part_script == INVALID || last.script == script || last.script == INVALID => {
                        if last.script == INVALID {
                            last.script = part_script;
                        }
                        last.range.end = idx + 1;
                    }
                    _ => text_parts.push(TextPart { range: idx..idx + 1, script: part_script }),
                }
            }
            for text_part in &mut text_parts {
                if text_part.script == INVALID {
                    text_part.script = *b"Arab";
                }
            }
            // HarfRust returns each part's glyphs in visual order, and the
            // run's later parts lie to the left of its earlier ones.
            text_parts.reverse();
        } else {
            for (idx, &ch) in text.iter().enumerate() {
                let script = unicode_script(ch);
                match text_parts.last_mut() {
                    Some(last) if last.script == script || script == *b"Zinh" => last.range.end = idx + 1,
                    _ => text_parts.push(TextPart { range: idx..idx + 1, script }),
                }
            }
        }

        let Some(language) = default_language() else {
            return;
        };
        let shaper_font = ShaperFont::new(font).with_scale(SDF_FONT_SIZE * 64).with_font_funcs(Some(&NoGlyphExtents));
        let features = no_fraction_features();

        SHAPE_BUFFER.with(|cell| {
            let mut buffer = cell.take();
            for text_part in &text_parts {
                buffer.clear();
                buffer.set_direction(direction(rtl));
                buffer.set_script(Some(to_script(text_part.script)));
                buffer.set_language(Some(language.clone()));
                // Each character is a cluster of its own, with no pre- or
                // post-context.
                for (cluster, &c) in (0..).zip(&text[text_part.range.clone()]) {
                    buffer.push(u32::from(c), cluster);
                }

                let plan = self.plan(font, text_part.script, rtl, language, &features);
                let options = ShapeOptions::new().plan(Some(&plan)).features(&features);
                // hb_shape cannot fail on a valid buffer; HarfRust only fails on
                // plan/buffer mismatches, which cannot happen here.
                if harfrust::shape(&shaper_font, &mut buffer, options).is_err() {
                    continue;
                }

                let glyph_info = buffer.glyph_infos();
                let glyph_pos = buffer.glyph_positions();
                shaped.glyphs.reserve(glyph_info.len());
                shaped.adjusts.reserve(glyph_info.len());
                for (info, pos) in glyph_info.iter().zip(glyph_pos) {
                    shaped.glyphs.push(GlyphID::with_type(info.glyph_id as u16, self.font));
                    shaped.adjusts.push(GlyphAdjust {
                        x_offset: pos.x_offset as f32 / 64.0,
                        y_offset: pos.y_offset.wrapping_neg() as f32 / 64.0,
                        advance: pos.x_advance as f32 / 64.0,
                    });
                }
            }
            cell.set(buffer);
        });
    }
}

/// The direction of a run.
fn direction(rtl: bool) -> Direction {
    if rtl { Direction::RightToLeft } else { Direction::LeftToRight }
}

/// A script tag as a HarfRust script.
fn to_script(tag: [u8; 4]) -> Script {
    Script::from_iso15924_tag(Tag::new(&tag)).unwrap_or(Script::UNKNOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_segmentation_classifies_characters() {
        assert_eq!(&unicode_script('a'), b"Latn");
        assert_eq!(&unicode_script(' '), b"Zyyy");
        assert_eq!(&unicode_script('\u{0301}'), b"Zinh");
        assert_eq!(&unicode_script('\u{0941}'), b"Zinh"); // Devanagari vowel sign U (Mn)
        assert_eq!(&unicode_script('\u{0627}'), b"Arab");
        assert_eq!(&unicode_script('\u{4E2D}'), b"Hani");
        assert_eq!(&unicode_script('\u{AC00}'), b"Hang");
        assert_eq!(&unicode_script('\u{20000}'), b"Hani"); // CJK Extension B
        assert_eq!(&unicode_script('\u{1F600}'), b"Zyyy");
    }
}
