// What GlyphStore shapes and rasterizes font files with: `Shaper`
// behind a trait, so that a host can load it elsewhere.
//
// Natively, and for any build with the `font-face-shaper` feature, the
// engine is `Shaper` in-process, ready at once. The browser build
// (examples/web) turns the feature off, which leaves HarfRust, skrifa and
// the glyph rasterizer out of its module, and sets an engine that loads them
// as a second wasm module the first time a style declares font faces
// (ffi/web-shaper).

use std::sync::Arc;

use crate::text::ShapedText;
use crate::text::glyph::{FontData, Glyph, GlyphFont, GlyphID};
use crate::text::tiny_sdf::{SdfScratch, transform_raster_to_sdf_with};

/// A font file loaded for shaping: what `Shaper` does for `GlyphStore`.
pub trait FontFaceShaper {
    /// Appends the glyphs of `text`, one run of one direction in logical
    /// order, in visual order, and their positions.
    fn shape(&self, text: &[char], rtl: bool, shaped: &mut ShapedText);

    /// The glyph the font maps `c` to, unshaped: `None` unless it has one
    /// that `rasterize` draws.
    fn glyph_of(&self, c: char) -> Option<GlyphID>;

    /// Rasterizes the glyph: its coverage at 24 px, before the SDF transform.
    fn rasterize(&self, glyph: GlyphID) -> Glyph;

    /// Shapes a batch of `(text, rtl)` runs in one call, returning one
    /// [`ShapedText`] per run in the same order.
    fn shape_batch(&self, runs: &[(&[char], bool)]) -> Vec<ShapedText> {
        runs.iter()
            .map(|&(text, rtl)| {
                let mut shaped = ShapedText::default();
                self.shape(text, rtl, &mut shaped);
                shaped
            })
            .collect()
    }

    /// Rasterizes a batch of glyphs and converts each coverage bitmap into a
    /// signed distance field, returning one [`Glyph`] per entry in the same
    /// order.
    fn rasterize_sdf_batch(&self, glyphs: &[GlyphID]) -> Vec<Glyph> {
        let mut scratch = SdfScratch::default();
        glyphs
            .iter()
            .map(|&glyph_id| {
                let mut glyph = self.rasterize(glyph_id);
                let radius = if glyph.metrics.is_double_resolution { 16.0 } else { 8.0 };
                glyph.bitmap = transform_raster_to_sdf_with(&glyph.bitmap, radius, 0.25, &mut scratch);
                glyph
            })
            .collect()
    }
}

/// Loads font files as `FontFaceShaper`s.
pub trait FontFaceEngine: Send + Sync {
    /// Gets the engine ready to `load`, if it isn't yet, and then calls
    /// `ready` with whether it is: before returning, or later from any
    /// thread. It may be called again, before or after `ready` was called.
    fn prepare(&self, ready: Box<dyn FnOnce(Result<(), String>) + Send>);

    /// Loads a font, a variable font at the OpenType `weight`, once
    /// `prepare` reported the engine ready: `None` when `data` isn't a font
    /// the engine can read. The shaper may keep `data` (the response's
    /// bytes) instead of copying it.
    fn load(&self, font: GlyphFont, data: FontData, weight: u16) -> Option<Box<dyn FontFaceShaper>>;

    /// Whether [`load_background`](Self::load_background) can decode and open
    /// font files on a worker thread off the render thread.
    fn supports_background_load(&self) -> bool {
        false
    }

    /// Decodes and opens a font file on a worker thread. Only called when
    /// [`supports_background_load`](Self::supports_background_load) is `true`.
    fn load_background(
        &self,
        _font: GlyphFont,
        _data: FontData,
        _weight: u16,
    ) -> Option<Arc<dyn FontFaceShaper + Send + Sync>> {
        None
    }
}

/// The engine of a renderer that wasn't given one
/// (`Renderer::set_font_face_engine`): `Shaper` with the
/// `font-face-shaper` feature, else one that loads nothing.
#[cfg(feature = "font-face-shaper")]
#[must_use]
pub fn default_engine() -> Arc<dyn FontFaceEngine> {
    Arc::new(in_process::ShaperEngine)
}

/// Without the shaper, a style's font faces load nothing until a host sets
/// an engine: their text is left out, as for a font file that fails to
/// parse.
#[cfg(not(feature = "font-face-shaper"))]
#[must_use]
pub(crate) fn default_engine() -> Arc<dyn FontFaceEngine> {
    struct NoEngine;
    impl FontFaceEngine for NoEngine {
        fn prepare(&self, ready: Box<dyn FnOnce(Result<(), String>) + Send>) {
            ready(Err("this build has no font-face shaper (mln_engine's font-face-shaper feature), \
                       and the renderer was given no engine"
                .to_owned()));
        }

        fn load(&self, _type: GlyphFont, _data: FontData, _weight: u16) -> Option<Box<dyn FontFaceShaper>> {
            None
        }
    }
    Arc::new(NoEngine)
}

#[cfg(feature = "font-face-shaper")]
mod in_process {
    use super::{FontFaceEngine, FontFaceShaper};
    use crate::text::glyph::{FontData, Glyph, GlyphFont, GlyphID};
    use crate::text::{ShapedText, Shaper};

    /// `Shaper` in this thread.
    pub(super) struct ShaperEngine;

    impl FontFaceEngine for ShaperEngine {
        fn prepare(&self, ready: Box<dyn FnOnce(Result<(), String>) + Send>) {
            ready(Ok(()));
        }

        fn load(&self, font: GlyphFont, data: FontData, weight: u16) -> Option<Box<dyn FontFaceShaper>> {
            let shaper = Shaper::at_weight(font, data, f32::from(weight));
            shaper.valid().then(|| -> Box<dyn FontFaceShaper> { Box::new(shaper) })
        }

        fn supports_background_load(&self) -> bool {
            true
        }

        fn load_background(
            &self,
            font: GlyphFont,
            data: FontData,
            weight: u16,
        ) -> Option<std::sync::Arc<dyn FontFaceShaper + Send + Sync>> {
            let shaper = Shaper::at_weight(font, data, f32::from(weight));
            shaper.valid().then(|| -> std::sync::Arc<dyn FontFaceShaper + Send + Sync> { std::sync::Arc::new(shaper) })
        }
    }

    impl FontFaceShaper for Shaper {
        fn shape(&self, text: &[char], rtl: bool, shaped: &mut ShapedText) {
            Shaper::shape(self, text, rtl, shaped);
        }

        fn glyph_of(&self, c: char) -> Option<GlyphID> {
            Shaper::glyph_of(self, c)
        }

        fn rasterize(&self, glyph: GlyphID) -> Glyph {
            self.rasterize_glyph(glyph)
        }
    }
}
