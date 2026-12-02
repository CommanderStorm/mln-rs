use std::range::RangeInclusive;
use std::sync::Arc;

use mln_engine::text::glyph::{FontFace, FontFaces, GlyphIDType};
use mln_style::i18n;

/// A run of code points that one font face draws.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GlyphTypeSpan {
    range: RangeInclusive<u32>,
    type_: GlyphIDType,
    /// Whether a fallback face draws it, only where PBFs can't.
    fallback: bool,
}

/// Which font draws each character of one font stack's text, as the style
/// spec resolves fonts. The faces that name one of the stack's fonts win, in
/// the stack's order; then glyph PBFs, if the style has them. The fallback
/// faces, which have no name, come before the PBFs only for the text they
/// can't shape (`i18n::char_in_supported_script`); in a style without PBFs,
/// they and then the device's fonts draw the rest, if the faces include
/// them ([`FontFace::system`](mln_engine::text::glyph::FontFace::system)), except
/// the characters that line breaking and vertical writing place on their
/// own, such as spaces and CJK (`i18n::breaks_or_stands_upright`). Else the
/// rest takes its glyphs one at a time, from PBFs or local fonts
/// (`glyph_store.rs`). Marks and joiners stay with the font of the
/// character before them.
///
/// The spans are sorted and disjoint, so a lookup is a binary search.
#[derive(Debug, Default)]
pub(super) struct GlyphTypeTable {
    spans: Vec<GlyphTypeSpan>,
    /// Whether the style has glyph PBFs.
    glyph_pbfs: bool,
    /// What draws the characters that no face does.
    rest: GlyphIDType,
}

impl GlyphTypeTable {
    fn new(stack: &[String], faces: &FontFaces, glyph_pbfs: bool) -> Self {
        let named =
            stack.iter().flat_map(|name| faces.iter().filter(move |face| !name.is_empty() && face.name == *name));
        let fallbacks = faces.iter().filter(|face| face.name.is_empty());
        let candidates: Vec<&FontFace> = named.chain(fallbacks).collect();
        // The ranges as far as a code point reaches.
        let ranges = || {
            candidates.iter().flat_map(|face| &face.ranges).filter_map(|&(first, last)| {
                let last = last.min(u32::from(char::MAX));
                (first <= last).then_some((first, last))
            })
        };
        // Which face draws a code point stays the same between consecutive
        // bounds.
        let mut bounds: Vec<u32> = ranges().flat_map(|(first, last)| [first, last + 1]).collect();
        bounds.sort_unstable();
        bounds.dedup();
        let mut spans: Vec<GlyphTypeSpan> = Vec::new();
        for pair in bounds.windows(2) {
            let (first, last) = (pair[0], pair[1] - 1);
            let Some(face) = candidates.iter().find(|face| face.ranges.iter().any(|r| first >= r.0 && first <= r.1))
            else {
                continue;
            };
            let fallback = face.name.is_empty();
            match spans.last_mut() {
                Some(span) if span.type_ == face.type_ && span.range.last + 1 == first => {
                    span.range = (span.range.start..=last).into();
                }
                _ => spans.push(GlyphTypeSpan { range: (first..=last).into(), type_: face.type_, fallback }),
            }
        }
        let system = faces.iter().any(|face| face.type_ == GlyphIDType::SYSTEM);
        let rest = if system && !glyph_pbfs { GlyphIDType::SYSTEM } else { GlyphIDType::FontPBF };
        GlyphTypeTable { spans, glyph_pbfs, rest }
    }

    /// The glyph type of `c`, after a character of type `previous`.
    pub(super) fn get(&self, c: char, previous: GlyphIDType) -> GlyphIDType {
        if i18n::is_variation_selector(c) || (previous != GlyphIDType::FontPBF && i18n::extends_previous(c)) {
            return previous;
        }
        if self.spans.is_empty() {
            return self.rest_for(c);
        }
        let code_point = u32::from(c);
        let index = self.spans.partition_point(|span| span.range.last < code_point);
        match self.spans.get(index) {
            Some(span)
                if span.range.start <= code_point
                    && !(span.fallback && self.glyph_pbfs && i18n::char_in_supported_script(c)) =>
            {
                span.type_
            }
            _ => self.rest_for(c),
        }
    }

    /// The type of `c` where no face draws it.
    fn rest_for(&self, c: char) -> GlyphIDType {
        if self.rest == GlyphIDType::SYSTEM && i18n::breaks_or_stands_upright(c) {
            GlyphIDType::FontPBF
        } else {
            self.rest
        }
    }
}

/// The glyph type tables of the font stacks that one layout's text uses, a
/// few at most, so it searches them in order.
pub(super) struct GlyphTypeTables {
    faces: Option<Arc<FontFaces>>,
    glyph_pbfs: bool,
    tables: Vec<(Vec<String>, GlyphTypeTable)>,
}

impl GlyphTypeTables {
    pub(super) fn new(faces: Option<Arc<FontFaces>>, glyph_pbfs: bool) -> Self {
        GlyphTypeTables { faces: faces.filter(|faces| !faces.is_empty()), glyph_pbfs, tables: Vec::new() }
    }

    pub(super) fn get(&mut self, stack: &[String]) -> &GlyphTypeTable {
        let Some(faces) = &self.faces else {
            static EMPTY: GlyphTypeTable =
                GlyphTypeTable { spans: Vec::new(), glyph_pbfs: true, rest: GlyphIDType::FontPBF };
            return &EMPTY;
        };
        let glyph_pbfs = self.glyph_pbfs;
        let index = self.tables.iter().position(|(known, _)| known.as_slice() == stack).unwrap_or_else(|| {
            self.tables.push((stack.to_vec(), GlyphTypeTable::new(stack, faces, glyph_pbfs)));
            self.tables.len() - 1
        });
        &self.tables[index].1
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use mln_engine::text::glyph::{FontFace, FontFaces, GlyphIDType};
    use mln_style::i18n::char_in_supported_script;

    use super::GlyphTypeTable;

    /// The faces' rule, read off them for each character.
    fn scan(c: char, stack: &[String], faces: &FontFaces, glyph_pbfs: bool, previous: GlyphIDType) -> GlyphIDType {
        if mln_style::i18n::is_variation_selector(c)
            || (previous != GlyphIDType::FontPBF && mln_style::i18n::extends_previous(c))
        {
            return previous;
        }
        let covers = |face: &FontFace| face.ranges.iter().any(|&(first, last)| (first..=last).contains(&u32::from(c)));
        let named =
            stack.iter().flat_map(|name| faces.iter().filter(move |face| !name.is_empty() && face.name == *name));
        // PBFs draw the text they can, before a fallback face.
        let fallbacks =
            faces.iter().filter(|face| face.name.is_empty() && !(glyph_pbfs && char_in_supported_script(c)));
        let system = !glyph_pbfs && faces.iter().any(|face| face.type_ == GlyphIDType::SYSTEM);
        let rest = if system && !mln_style::i18n::breaks_or_stands_upright(c) {
            GlyphIDType::SYSTEM
        } else {
            GlyphIDType::FontPBF
        };
        named.chain(fallbacks).find(|face| covers(face)).map_or(rest, |face| face.type_)
    }

    fn face(name: &str, type_: u16, ranges: &[(u32, u32)]) -> FontFace {
        let mut face = FontFace::new(name, "font.ttf", ranges.to_vec());
        face.type_ = GlyphIDType::face(NonZeroU16::new(type_).unwrap());
        face
    }

    #[test]
    fn glyph_type_table_matches_the_faces_for_every_character() {
        let mut faces: FontFaces = vec![
            face("", 1, &[(0x3000, 0x30FF), (0x4E00, 0x9FFF)]),
            face("Noto Sans", 2, &[(0x0600, 0x06FF), (0x4E00, 0x4FFF)]),
            face("Open Sans", 3, &[(0x0000, 0x007F), (0x0500, 0x0650)]),
            face("Noto Sans", 4, &[(0x0700, 0x07FF), (0xFE00, 0xFE00)]),
            face("", 5, &[(0x0640, 0x0800), (0xF000, 0x1_0FFFF)]),
            face("", 6, &[(0x0900, 0x0800), (0x1_0000, 0x1_0FFF)]),
            face("", 1, &[(0x3100, 0x31FF)]),
            face("Noto Sans", 8, &[(0x1_F600, 0x1_F64F), (0x2_0000, 0x2_A6DF)]),
            face("Open Sans", 9, &[(0x1_F000, 0xFFFF_FFFF)]),
        ];
        let stacks: [&[&str]; 5] =
            [&[], &["Open Sans"], &["Noto Sans", "Open Sans"], &["Open Sans", "Noto Sans"], &["Missing", ""]];
        let check = |faces: &FontFaces| {
            for (stack, glyph_pbfs) in stacks.iter().flat_map(|stack| [(stack, true), (stack, false)]) {
                let stack: Vec<String> = stack.iter().map(|name| (*name).to_owned()).collect();
                let table = GlyphTypeTable::new(&stack, faces, glyph_pbfs);
                // The BMP, and around the bounds beyond it.
                let beyond = [0x1_0000, 0x1_0FFF, 0x1_F000, 0x1_F600, 0x1_F64F, 0x2_0000, 0x2_A6DF, 0x10_FFFF]
                    .into_iter()
                    .flat_map(|bound: u32| bound.saturating_sub(1)..=bound + 1);
                for c in (0..=0xFFFF).chain(beyond).filter_map(char::from_u32) {
                    for previous in [GlyphIDType::FontPBF, GlyphIDType::face(NonZeroU16::new(7).unwrap())] {
                        let expected = scan(c, &stack, faces, glyph_pbfs, previous);
                        assert_eq!(table.get(c, previous), expected, "{c:?} in {stack:?}, PBFs {glyph_pbfs}");
                    }
                }
            }
        };
        check(&faces);
        faces.push(FontFace::system(vec![(0x0900, 0x097F), (0x1780, 0x17FF)]));
        check(&faces);
    }

    #[test]
    fn fallback_faces_draw_only_what_pbfs_cannot() {
        let faces: FontFaces = vec![face("", 1, &[(0x0000, 0xFFFF)])];
        let table = GlyphTypeTable::new(&["Open Sans".to_owned()], &faces, true);
        let devanagari = GlyphIDType::face(NonZeroU16::new(1).unwrap());
        assert_eq!(table.get('a', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
        assert_eq!(table.get('\u{4E2D}', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
        assert_eq!(table.get('\u{0915}', GlyphIDType::FontPBF), devanagari);
    }

    #[test]
    fn the_devices_fonts_draw_what_pbfs_cannot_or_all_without_pbfs() {
        let faces: FontFaces = vec![FontFace::system(vec![(0x0900, 0x097F)])];
        let stack = ["Open Sans".to_owned()];
        let with_pbfs = GlyphTypeTable::new(&stack, &faces, true);
        assert_eq!(with_pbfs.get('a', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
        assert_eq!(with_pbfs.get('\u{0915}', GlyphIDType::FontPBF), GlyphIDType::SYSTEM);
        // A script the device has no font for stays with the PBFs.
        assert_eq!(with_pbfs.get('\u{1780}', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
        let without_pbfs = GlyphTypeTable::new(&stack, &faces, false);
        for c in ['a', '\u{0915}', '\u{1780}', '\u{0627}'] {
            assert_eq!(without_pbfs.get(c, GlyphIDType::FontPBF), GlyphIDType::SYSTEM, "{c:?}");
        }
        // Line breaking and vertical writing place these on their own.
        for c in [' ', '\n', '-', '\u{4E2D}', '\u{AC00}'] {
            assert_eq!(without_pbfs.get(c, GlyphIDType::SYSTEM), GlyphIDType::FontPBF, "{c:?}");
        }
        // A joiner stays with the shaped text before it.
        assert_eq!(with_pbfs.get('\u{200D}', GlyphIDType::SYSTEM), GlyphIDType::SYSTEM);
        assert_eq!(with_pbfs.get('\u{200D}', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
    }

    #[test]
    fn variation_selectors_stay_with_their_base() {
        let faces: FontFaces = vec![face("Noto Sans", 2, &[(0x4E00, 0x9FFF)])];
        let table = GlyphTypeTable::new(&["Noto Sans".to_owned()], &faces, true);
        let han = GlyphIDType::face(NonZeroU16::new(2).unwrap());
        for selector in ['\u{FE00}', '\u{FE0F}', '\u{E0100}'] {
            assert_eq!(table.get(selector, han), han, "{selector:?}");
        }
    }

    #[test]
    fn glyph_type_table_is_empty_without_a_face_for_the_stack() {
        let faces: FontFaces = vec![face("Noto Sans", 2, &[(0x0600, 0x06FF)])];
        let table = GlyphTypeTable::new(&["Open Sans".to_owned()], &faces, true);
        assert_eq!(table.spans, Vec::new());
        assert_eq!(table.get('\u{0620}', GlyphIDType::FontPBF), GlyphIDType::FontPBF);
    }
}
