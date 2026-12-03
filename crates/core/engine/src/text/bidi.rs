//! Lines and runs of text in visual order.
//!
//! The `unicode-bidi` crate resolves levels and visual runs (UAX #9), and
//! this module writes them: runs in visual order, RTL runs reversed by
//! character with each character replaced by its `Bidi_Mirroring_Glyph`
//! (rule L4, which unicode-bidi leaves to the renderer; `crate::text::bidi_mirroring`,
//! from the same Unicode version as unicode-bidi's tables), and BiDi controls
//! removed.
//!
//! The line splitters take line break points as offsets into the text, in
//! characters. Each must end a nonempty line within the text (`0 < point <=
//! len`); the end of each paragraph is a line break point whether or not the
//! caller passes it.

use std::ops::Range;

use mln_style::collections::VecSet;
use unicode_bidi::{BidiClass, BidiInfo};

use crate::text::bidi_mirroring::BIDI_MIRRORING_GLYPH;
use crate::text::tagged_string::{SectionIndex, StyledText};

/// Whether the first character in `text` with a strong direction runs right
/// to left.
#[must_use]
pub fn starts_right_to_left(text: &[char]) -> bool {
    for &ch in text {
        match unicode_bidi::bidi_class(ch) {
            BidiClass::L => return false,
            BidiClass::R | BidiClass::AL => return true,
            _ => {}
        }
    }
    false
}

/// The character's `Bidi_Mirroring_Glyph`, or the character itself if it has
/// none.
fn mirror(c: char) -> char {
    u16::try_from(u32::from(c))
        .ok()
        .and_then(|c| BIDI_MIRRORING_GLYPH.binary_search_by_key(&c, |&(from, _)| from).ok())
        .and_then(|i| char::from_u32(u32::from(BIDI_MIRRORING_GLYPH[i].1)))
        .unwrap_or(c)
}

/// Whether `c` is a BiDi control that visual-order text leaves out.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        // ZWNJ, ZWJ, LRM and RLM
        '\u{200C}'..='\u{200F}'
        // LRE, RLE, PDF, LRO and RLO
        | '\u{202A}'..='\u{202E}'
        // LRI, RLI, FSI and PDI
        | '\u{2066}'..='\u{2069}'
    )
}

/// Appends the run `src` to `out` in visual order without BiDi controls: an
/// RTL run reversed, each character mirrored, and an LTR run as it is.
fn write_run(src: &[char], rtl: bool, out: &mut Vec<char>) {
    let kept = |&&c: &&char| !is_bidi_control(c);
    if rtl {
        out.extend(src.iter().rev().filter(kept).map(|&c| mirror(c)));
    } else {
        out.extend(src.iter().filter(kept));
    }
}

/// Whether the bidi analysis leaves all of `text` at level 0, left to right
/// in logical order: no character in it runs right to left, is an Arabic
/// number, or opens an embedding, override or isolate.
fn is_pure_ltr(text: &[char]) -> bool {
    use BidiClass::{AL, AN, FSI, LRE, LRI, LRO, R, RLE, RLI, RLO};
    !text.iter().any(|&c| matches!(unicode_bidi::bidi_class(c), R | AL | AN | LRE | RLE | LRO | RLO | LRI | RLI | FSI))
}

/// The ends of the paragraphs of `text`: after each paragraph separator,
/// and at the end of the text, which may also end the last separator's
/// paragraph.
fn paragraph_ends(text: &[char]) -> impl Iterator<Item = usize> {
    let separators = text.iter().enumerate().filter(|&(_, &c)| unicode_bidi::bidi_class(c) == BidiClass::B);
    separators.map(|(i, _)| i + 1).chain([text.len()])
}

/// The lines of text `len` characters long that end at `line_breaks` and at
/// `paragraph_ends`, so that no line crosses a paragraph boundary.
fn lines(
    len: usize,
    mut line_breaks: VecSet<usize>,
    paragraph_ends: impl IntoIterator<Item = usize>,
) -> impl Iterator<Item = Range<usize>> {
    debug_assert!(
        line_breaks.iter().all(|&point| 0 < point && point <= len),
        "line breaks {line_breaks:?} outside 1..={len}"
    );
    for end in paragraph_ends {
        line_breaks.insert(end);
    }
    let mut start = 0;
    // A release build drops points outside the text rather than panic.
    line_breaks.into_iter().filter(move |&end| 0 < end && end <= len).map(move |end| {
        let line = start..end;
        start = end;
        line
    })
}

/// A run of text in one direction, in logical order.
#[derive(Clone, Debug, PartialEq)]
pub struct BiDiRun {
    pub(crate) text: Vec<char>,
    pub(crate) rtl: bool,
}

/// The bidi analysis of text given as characters. unicode-bidi reads text
/// as UTF-8 or UTF-16 and indexes it by code unit, so the text goes through
/// UTF-8, and this maps between its byte offsets and the characters'
/// indices.
struct Analysis<'text> {
    info: BidiInfo<'text>,
    /// The byte offset of each character and of the end of the text; empty
    /// when the text is ASCII, where the two are the same.
    offsets: Vec<usize>,
}

impl<'text> Analysis<'text> {
    fn new(text: &[char], utf8: &'text mut String) -> Self {
        utf8.reserve(text.iter().map(|c| c.len_utf8()).sum());
        utf8.extend(text);
        let offsets = if utf8.len() == text.len() {
            Vec::new()
        } else {
            let mut offsets = Vec::with_capacity(text.len() + 1);
            offsets.push(0);
            offsets.extend(text.iter().scan(0, |offset, c| {
                *offset += c.len_utf8();
                Some(*offset)
            }));
            offsets
        };
        Analysis { info: BidiInfo::new(utf8, None), offsets }
    }

    /// The byte offset of the character at `index`, or of the text's end.
    fn byte(&self, index: usize) -> usize {
        if self.offsets.is_empty() { index } else { self.offsets[index] }
    }

    /// The index of the character that starts at byte `offset`, or of the
    /// text's end.
    fn char(&self, offset: usize) -> usize {
        if self.offsets.is_empty() { offset } else { self.offsets.partition_point(|&o| o < offset) }
    }

    fn chars(&self, bytes: Range<usize>) -> Range<usize> {
        self.char(bytes.start)..self.char(bytes.end)
    }

    /// The text's paragraphs, as ranges of characters.
    fn paragraphs(&self) -> impl Iterator<Item = Range<usize>> {
        self.info.paragraphs.iter().map(|paragraph| self.chars(paragraph.range.clone()))
    }

    /// The lines of the text that end at `line_breaks` and at the ends of its
    /// paragraphs.
    fn lines(&self, line_breaks: VecSet<usize>) -> impl Iterator<Item = Range<usize>> {
        lines(self.char(self.info.text.len()), line_breaks, self.paragraphs().map(|paragraph| paragraph.end))
    }

    /// The visual runs of `line`, a nonempty line of the text within one
    /// paragraph: whether each runs right to left, and its logical range, in
    /// visual order.
    fn line_runs(&self, line: Range<usize>) -> Vec<(bool, Range<usize>)> {
        let line = self.byte(line.start)..self.byte(line.end);
        let paragraphs = &self.info.paragraphs;
        let paragraph = &paragraphs[paragraphs.partition_point(|p| p.range.end <= line.start)];
        let (levels, runs) = self.info.visual_runs(paragraph, line);
        runs.into_iter().map(|run| (levels[run.start].is_rtl(), self.chars(run))).collect()
    }
}

/// Splits `text`, in logical order, into lines at `line_breaks`, and writes
/// each line in visual order.
pub(crate) fn reorder_lines(text: &[char], line_breaks: VecSet<usize>) -> Vec<Vec<char>> {
    if is_pure_ltr(text) {
        return lines(text.len(), line_breaks, paragraph_ends(text))
            .map(|line| {
                let mut out = Vec::with_capacity(line.len());
                write_run(&text[line], false, &mut out);
                out
            })
            .collect();
    }
    let mut utf8 = String::new();
    let analysis = Analysis::new(text, &mut utf8);
    analysis
        .lines(line_breaks)
        .map(|line| {
            let mut out = Vec::with_capacity(line.len());
            for (rtl, run) in analysis.line_runs(line) {
                write_run(&text[run], rtl, &mut out);
            }
            out
        })
        .collect()
}

/// Like [`reorder_lines`], with each character's style, except that LTR runs
/// keep their BiDi controls, and an RTL run's first character takes the
/// style of the chunk after it unless either style is a block.
pub(crate) fn reorder_styled_lines(input: &StyledText, line_breaks: VecSet<usize>) -> Vec<StyledText> {
    reorder_styled_lines_with_blocks(input, line_breaks, &input.text, &[])
}

/// Like [`reorder_styled_lines`], but the bidi analysis reads `bidi_text`,
/// which is as long as the input's text, and a right-to-left run keeps the
/// order of the text in the styles that `block_styles` marks, which a shaper
/// already laid out in visual order.
pub(crate) fn reorder_styled_lines_with_blocks(
    input: &StyledText,
    line_breaks: VecSet<usize>,
    bidi_text: &[char],
    block_styles: &[bool],
) -> Vec<StyledText> {
    debug_assert_eq!(bidi_text.len(), input.text.len());
    let input_text = &input.text;
    let style_indices = &input.styles;
    let is_block = |style: SectionIndex| block_styles.get(style as usize).copied().unwrap_or(false);

    if is_pure_ltr(bidi_text) {
        return lines(bidi_text.len(), line_breaks, paragraph_ends(bidi_text))
            .map(|line| StyledText { text: input_text[line.clone()].to_vec(), styles: style_indices[line].to_vec() })
            .collect();
    }
    let mut utf8 = String::new();
    let analysis = Analysis::new(bidi_text, &mut utf8);
    let mut out = Vec::new();
    for line_range in analysis.lines(line_breaks) {
        let mut line = StyledText { text: Vec::new(), styles: Vec::with_capacity(line_range.len()) };

        for (is_reversed, run) in analysis.line_runs(line_range) {
            let logical_start = run.start;
            let logical_end = run.end;
            if is_reversed {
                // Within this reversed section, iterate logically
                // backwards. Each time we see a change in style, render
                // a reversed chunk of everything since the last change.
                //
                let mut style_run_start = logical_end;
                let mut current_style_index = style_indices[style_run_start - 1];
                let mut add_chunk = |start: usize, end: usize, style: SectionIndex| {
                    // A block's text is already in visual order.
                    let mut reversed = Vec::new();
                    if is_block(style) {
                        reversed.extend_from_slice(&input_text[start..end]);
                    } else {
                        write_run(&input_text[start..end], true, &mut reversed);
                    }
                    line.text.extend_from_slice(&reversed);
                    line.styles.extend(std::iter::repeat_n(style, reversed.len()));
                };
                let mut i = logical_end - 1;
                while i >= logical_start {
                    if current_style_index != style_indices[i] || i == logical_start {
                        // The run's first character joins the chunk
                        // after it even when its style differs, except
                        // next to a block, which
                        // holds only its own text.
                        let split_first = i == logical_start
                            && current_style_index != style_indices[i]
                            && (is_block(current_style_index) || is_block(style_indices[i]));
                        let style_run_end = if i == logical_start && !split_first { i } else { i + 1 };
                        add_chunk(style_run_end, style_run_start, current_style_index);
                        current_style_index = style_indices[i];
                        style_run_start = style_run_end;
                        if split_first {
                            add_chunk(i, i + 1, current_style_index);
                            style_run_start = i;
                        }
                    }
                    if i == 0 {
                        break;
                    }
                    i -= 1;
                }
            } else {
                line.text.extend_from_slice(&input_text[logical_start..logical_end]);
                line.styles.extend_from_slice(&style_indices[logical_start..logical_end]);
            }
        }

        out.push(line);
    }
    out
}

/// Splits text in logical order into runs of one direction each, and
/// returns the runs in visual order: each paragraph's runs in visual order,
/// the paragraphs in logical order. Each run keeps its logical order, so a
/// shaper such as HarfBuzz can lay it out in its direction. Text with no runs
/// is one LTR run.
#[must_use]
pub fn visual_runs(text: &[char]) -> Vec<BiDiRun> {
    let mut runs = Vec::new();
    if text.is_empty() {
        return runs;
    }
    if is_pure_ltr(text) {
        let mut start = 0;
        for end in paragraph_ends(text) {
            if start < end {
                runs.push(BiDiRun { text: text[start..end].to_vec(), rtl: false });
            }
            start = end;
        }
        return runs;
    }

    let mut utf8 = String::new();
    let analysis = Analysis::new(text, &mut utf8);
    for paragraph in analysis.paragraphs() {
        for (rtl, run) in analysis.line_runs(paragraph) {
            if run.is_empty() {
                continue;
            }
            runs.push(BiDiRun { text: text[run].to_vec(), rtl });
        }
    }

    if runs.is_empty() {
        runs.push(BiDiRun { text: text.to_vec(), rtl: false });
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::arabic::shape_arabic;

    fn u(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn set(v: &[usize]) -> VecSet<usize> {
        v.iter().copied().collect()
    }

    fn styled(text: Vec<char>, styles: Vec<SectionIndex>) -> StyledText {
        StyledText { text, styles }
    }

    const LIBRARY: &str = "مكتبة الإسكندرية\u{200E}\u{200E} Maktabat al-Iskandarīyah";

    #[test]
    fn lines_come_out_in_visual_order() {
        // (text, line breaks, lines)
        let cases: [(&str, &[usize], &[&str]); 5] = [
            ("سلام۳۹", &[], &["۳۹ﻡﻼﺳ"]),
            (LIBRARY, &[], &[" Maktabat al-Iskandarīyahﺔﻳﺭﺪﻨﻜﺳﻹﺍ ﺔﺒﺘﻜﻣ"]),
            (LIBRARY, &[18, 30], &[" ﺔﻳﺭﺪﻨﻜﺳﻹﺍ ﺔﺒﺘﻜﻣ", "Maktabat al-", "Iskandarīyah"]),
            // Line breaks count characters, whatever their length in UTF-8.
            ("é😀ab\nש😀", &[2], &["é😀", "ab\n", "😀ש"]),
            // Left-to-right text stays in logical order, without its controls,
            // and CR and LF each end a paragraph.
            ("a\u{200D}b\u{200E}\u{202C}\u{2069}c\r\nd", &[2], &["a", "bc\r", "\n", "d"]),
        ];
        for (text, breaks, lines) in cases {
            let lines: Vec<Vec<char>> = lines.iter().map(|line| u(line)).collect();
            assert_eq!(reorder_lines(&shape_arabic(&u(text)), set(breaks)), lines, "{text:?} at {breaks:?}");
        }
    }

    #[test]
    fn styled_lines_keep_each_character_s_style() {
        // The line breaks split and interleave sections that are contiguous
        // in the input.
        let input = styled(
            shape_arabic(&u(LIBRARY)).into_owned(),
            vec![
                0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 4, 5, 5, 5, 5, 6, 6, 6, 6, 6,
                6, 6, 6, 6, 6, 7, 7, 7,
            ],
        );
        let expected: Vec<StyledText> = vec![
            styled(u("ﺔﺒﺘﻜﻣ"), vec![0, 0, 0, 0, 0]),
            styled(u(" \u{200E}\u{200E}ﺔﻳﺭﺪﻨﻜﺳﻹﺍ "), vec![2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1]),
            styled(u("Maktabat al-"), vec![2, 3, 3, 3, 3, 3, 4, 5, 5, 5, 5, 6]),
            styled(u("Iskandarīyah"), vec![6, 6, 6, 6, 6, 6, 6, 6, 6, 7, 7, 7]),
        ];
        assert_eq!(reorder_styled_lines(&input, set(&[5, 18, 30])), expected);

        // Left-to-right lines keep their controls.
        let input = styled(u("a\u{200D}b\u{202C}c\nd"), vec![0, 0, 1, 1, 1, 1, 2]);
        let expected =
            [styled(u("a\u{200D}"), vec![0, 0]), styled(u("b\u{202C}c\n"), vec![1, 1, 1, 1]), styled(u("d"), vec![2])];
        assert_eq!(reorder_styled_lines(&input, set(&[2])), expected);
    }

    #[test]
    fn visual_runs_come_left_to_right_each_in_logical_order() {
        // (text, runs as (text, right to left))
        let cases = [
            ("Erbil هەولێر", vec![("Erbil ", false), ("هەولێر", true)]),
            ("هەولێر Erbil", vec![("Erbil", false), ("هەولێر ", true)]),
            ("a😀 שלום x", vec![("a😀 ", false), ("שלום", true), (" x", false)]),
            ("a\u{200E}\u{2069}b\r\nc", vec![("a\u{200E}\u{2069}b\r", false), ("\n", false), ("c", false)]),
        ];
        for (text, expected) in cases {
            let runs: Vec<(Vec<char>, bool)> =
                visual_runs(&u(text)).into_iter().map(|run| (run.text, run.rtl)).collect();
            let expected: Vec<(Vec<char>, bool)> = expected.into_iter().map(|(text, rtl)| (u(text), rtl)).collect();
            assert_eq!(runs, expected, "{text:?}");
        }
    }

    #[test]
    fn blocks_keep_their_order_in_right_to_left_runs() {
        // "XY" stands for glyphs that a shaper already laid out right to
        // left. Bidi sees them as Hebrew letters, and moves them without
        // reversing them.
        let input = styled(u("XY Erbil"), vec![0, 0, 1, 1, 1, 1, 1, 1]);
        let lines = reorder_styled_lines_with_blocks(&input, set(&[]), &u("אא Erbil"), &[true, false]);
        assert_eq!(lines, [styled(u("Erbil XY"), vec![1, 1, 1, 1, 1, 1, 0, 0])]);
    }

    #[test]
    fn block_at_the_start_of_a_run_takes_only_its_own_text() {
        // The run "-XY" reads right to left, and its first character, "-",
        // is not part of the block.
        let input = styled(u("-XY"), vec![0, 1, 1]);
        let lines = reorder_styled_lines_with_blocks(&input, set(&[]), &u("-אא"), &[false, true]);
        assert_eq!(lines, [styled(u("XY-"), vec![1, 1, 0])]);
    }

    #[test]
    fn starts_right_to_left_at_the_first_strong_character() {
        assert!(!starts_right_to_left(&u("1 abc שלום")));
        assert!(starts_right_to_left(&u("1 שלום abc")));
        assert!(starts_right_to_left(&u("(سلام)")));
        // A supplementary letter (Adlam).
        assert!(starts_right_to_left(&u("\u{1E900}")));
        assert!(!starts_right_to_left(&u("123 !?")));
    }

    #[test]
    fn runs_are_written_without_controls_and_rtl_runs_reversed_and_mirrored() {
        // (run, right to left, written)
        let cases = [
            ("א<ב(ג", true, "ג)ב>א"),
            ("א\u{1E900}ב", true, "ב\u{1E900}א"),
            ("«≤a»", true, "«a≥»"),
            ("a\u{200D}b\u{202A}c\u{2069}(\u{200F}", false, "abc("),
        ];
        for (run, rtl, expected) in cases {
            let mut out = Vec::new();
            write_run(&u(run), rtl, &mut out);
            assert_eq!(out, u(expected), "{run:?}");
        }
    }

    #[test]
    fn mirroring_table_is_sorted_and_symmetric() {
        assert!(BIDI_MIRRORING_GLYPH.windows(2).all(|w| w[0].0 < w[1].0));
        for &(from, to) in &BIDI_MIRRORING_GLYPH {
            let (from, to) = (char::from_u32(from.into()).unwrap(), char::from_u32(to.into()).unwrap());
            assert_eq!(mirror(to), from, "U+{:04X}", u32::from(from));
        }
    }
}
