//! A 5×7 bitmap font of the characters tile labels use, drawn as quads.

use mln_plugin::{Color, Vec2};

use crate::quads::Quads;

/// How many dots wide and high a glyph is.
const GLYPH_WIDTH: u8 = 5;
const GLYPH_HEIGHT: usize = 7;
/// How far one glyph's left edge is from the next's, in dots.
const ADVANCE: f32 = 6.0;

/// The rows of `c`'s glyph, top first, each a dot per bit from the left
/// (bit 4) to the right (bit 0); `None` for a character the font lacks.
const fn glyph(c: char) -> Option<[u8; GLYPH_HEIGHT]> {
    Some(match c {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '/' => [0b00000, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        'z' => [0b00000, 0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        'w' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010],
        ' ' => [0; GLYPH_HEIGHT],
        _ => return None,
    })
}

/// The size of `text` drawn with dots `dot` pixels wide, from the left edge
/// of its first glyph to the right edge of its last.
pub(crate) fn text_size(text: &str, dot: f32) -> Vec2 {
    let glyphs = text.chars().filter(|&c| glyph(c).is_some()).count();
    let width = if glyphs == 0 { 0.0 } else { (glyphs as f32 - 1.0) * ADVANCE + f32::from(GLYPH_WIDTH) };
    Vec2::new(width * dot, GLYPH_HEIGHT as f32 * dot)
}

/// Draws `text` with its top-left corner at `at`, with dots `dot` pixels
/// wide, in `color`. Leaves out the characters the font lacks.
pub(crate) fn text(quads: &mut Quads, at: Vec2, dot: f32, text: &str, color: Color) {
    let glyphs = text.chars().filter_map(glyph);
    for (index, rows) in glyphs.enumerate() {
        let left = at.x + index as f32 * ADVANCE * dot;
        for (row, &bits) in rows.iter().enumerate() {
            let top = at.y + row as f32 * dot;
            // Each run of dots in a row is one quad.
            let mut column = 0;
            while column < GLYPH_WIDTH {
                let lit = |column: u8| bits & (1 << (GLYPH_WIDTH - 1 - column)) != 0;
                if !lit(column) {
                    column += 1;
                    continue;
                }
                let start = column;
                while column < GLYPH_WIDTH && lit(column) {
                    column += 1;
                }
                let min = Vec2::new(left + f32::from(start) * dot, top);
                let max = Vec2::new(left + f32::from(column) * dot, top + dot);
                quads.rect(min, max, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_size_spans_the_glyphs_the_font_has() {
        for (text, dot, width) in [("", 1.0, 0.0), ("1", 1.0, 5.0), ("12", 2.0, 22.0), ("1?2", 1.0, 11.0)] {
            assert_eq!(text_size(text, dot), Vec2::new(width, 7.0 * dot), "{text:?}");
        }
    }
}
