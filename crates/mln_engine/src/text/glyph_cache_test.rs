use std::sync::Arc;

use mln_style::bitmap::AlphaImage;
use mln_style::size::Size;

use super::{GlyphCache, GlyphCacheRange, MIN_SWEEP};
use crate::text::glyph::{Glyph, GlyphID, GlyphIDType, GlyphMetrics, GlyphRange};
use crate::text::glyph_pbf::parse_glyph_pbf;

fn glyph(id: char, value: u8) -> Glyph {
    let mut bitmap = AlphaImage::new(Size::new(4, 4));
    bitmap.fill(value);
    Glyph {
        id: GlyphID::from_char(id).unwrap(),
        metrics: GlyphMetrics { width: 4, height: 4, ..Default::default() },
        bitmap,
    }
}

fn range(id: char, glyph: &Arc<Glyph>) -> GlyphCacheRange {
    GlyphCacheRange::from([(GlyphID::from_char(id).unwrap(), Arc::clone(glyph))])
}

#[test]
fn equal_glyphs_and_ranges_intern_once() {
    let cache = GlyphCache::new();
    let a = cache.intern_glyph(glyph('a', 1));
    assert!(Arc::ptr_eq(&a, &cache.intern_glyph(glyph('a', 1))));
    assert!(Arc::ptr_eq(&cache.intern_range(range('a', &a)), &cache.intern_range(range('a', &a))));
}

/// Glyphs that differ in their id, metrics or bitmap stay apart, and so do
/// ranges of different glyphs.
#[test]
fn glyphs_that_differ_stay_apart() {
    let cache = GlyphCache::new();
    let a = cache.intern_glyph(glyph('a', 1));
    let shifted = Glyph { metrics: GlyphMetrics { left: 1.0, ..glyph('a', 1).metrics }, ..glyph('a', 1) };
    for other in [glyph('b', 1), shifted, glyph('a', 2)] {
        let other = cache.intern_glyph(other);
        assert!(!Arc::ptr_eq(&a, &other), "{other:?}");
        assert!(!Arc::ptr_eq(&cache.intern_range(range('a', &a)), &cache.intern_range(range('a', &other))));
    }
}

#[test]
fn glyphs_and_ranges_go_with_their_last_owner() {
    let cache = GlyphCache::new();
    let kept = cache.intern_glyph(glyph('a', 1));
    cache.intern_glyph(glyph('b', 1));
    assert_eq!(1, cache.live_glyphs());

    let range = Arc::downgrade(&cache.intern_range(range('a', &kept)));
    assert_eq!(0, range.strong_count());
}

/// The table drops the entries of glyphs gone as it grows, so a cache that
/// glyphs pass through stays as large as the glyphs alive.
#[test]
fn the_entries_of_glyphs_gone_are_swept() {
    let cache = GlyphCache::new();
    let kept = cache.intern_glyph(glyph('a', 0));
    for value in 1..=255 {
        for id in 'b'..='z' {
            cache.intern_glyph(glyph(id, value));
        }
    }
    let entries = cache.inner.lock().glyphs.buckets.values().map(Vec::len).sum::<usize>();
    assert!(entries < MIN_SWEEP, "{entries} entries");
    assert!(Arc::ptr_eq(&kept, &cache.intern_glyph(glyph('a', 0))), "the live glyph stays");
}

/// Two threads that parse the same glyph PBF get the same glyphs.
#[test]
fn a_range_parsed_on_two_threads_interns_the_same_glyphs() {
    let cache = GlyphCache::new();
    let data = crate::tests::testdata("test/fixtures/resources/glyphs.pbf");
    let intern = || -> Vec<Arc<Glyph>> {
        let parsed = parse_glyph_pbf(&GlyphRange::new(0, 255, GlyphIDType::FontPBF), &data).unwrap();
        parsed.into_iter().map(|glyph| cache.intern_glyph(glyph)).collect()
    };

    let (first, second) = std::thread::scope(|scope| {
        let a = scope.spawn(intern);
        let b = scope.spawn(intern);
        (a.join().unwrap(), b.join().unwrap())
    });

    assert_ne!(first, Vec::<Arc<Glyph>>::new());
    assert_eq!(first.len(), second.len());
    assert!(first.iter().zip(&second).all(|(a, b)| Arc::ptr_eq(a, b)));
}
