//! The browser build's font-face shaper: `mln_engine`'s `Shaper` in a wasm
//! module of its own. The map's Web Worker (examples/web) imports it the
//! first time a style declares font faces, a second instance beside its own,
//! and calls it through JavaScript as its map's `FontFaceEngine`
//! (examples/web/src/shaper.rs). Maps without font faces never download
//! it.

#![cfg(target_arch = "wasm32")]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use std::num::NonZeroU16;

use mln_engine::text::glyph::{FontData, GlyphFont, GlyphID};
use mln_engine::text::tiny_sdf::{SdfScratch, transform_raster_to_sdf_with};
use mln_engine::text::{ShapedText, Shaper};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn error(message: &str);
}

/// A panic traps the instance, and the caller's binding turns the trap into
/// an error; the message goes to the console first.
#[wasm_bindgen(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| error(&info.to_string())));
}

/// Opens face `face_index` of the font in `data`, a variable font at the
/// OpenType `weight`; `undefined` unless `data` is a font with that face.
/// The face keeps `data` instead of copying it.
#[wasm_bindgen(js_name = openFace)]
#[must_use]
pub fn open_face(font: u16, data: Vec<u8>, face_index: u32, weight: u16) -> Option<Face> {
    let data = FontData::from(data).with_face_index(face_index);
    let font = GlyphFont::face(NonZeroU16::new(font)?);
    let shaper = Shaper::at_weight(font, data, f32::from(weight));
    shaper.valid().then_some(Face { shaper, font })
}

/// A font file `openFace` opened.
#[wasm_bindgen]
pub struct Face {
    shaper: Shaper,
    font: GlyphFont,
}

#[wasm_bindgen]
impl Face {
    /// Shapes `text`: per glyph, its index, then its x offset, y offset and
    /// advance.
    pub fn shape(&self, text: &str, rtl: bool) -> Vec<f32> {
        let text: Vec<char> = text.chars().collect();
        let mut shaped = ShapedText::default();
        self.shaper.shape(&text, rtl, &mut shaped);
        shaped
            .glyphs
            .iter()
            .zip(&shaped.adjusts)
            .flat_map(|(id, adjust)| [f32::from(id.code), adjust.x_offset, adjust.y_offset, adjust.advance])
            .collect()
    }

    /// The glyph the font maps `c` to, unshaped; `undefined` unless the
    /// face draws one.
    #[wasm_bindgen(js_name = glyphOf)]
    #[must_use]
    pub fn glyph_of(&self, c: char) -> Option<u16> {
        self.shaper.glyph_of(c).map(|glyph| glyph.code)
    }

    /// Rasterizes the glyph `code` as `[metrics, bitmap]`, the metrics a
    /// `Float64Array` of width, height, left, top, advance, double resolution
    /// (0 or 1), and the bitmap's width and height, the bitmap a
    /// `Uint8Array`.
    pub fn rasterize(&self, code: u16) -> js_sys::Array {
        let glyph = self.shaper.rasterize_glyph(GlyphID::with_type(code, self.font));
        let m = &glyph.metrics;
        let size = glyph.bitmap.size;
        let metrics = [
            f64::from(m.width),
            f64::from(m.height),
            f64::from(m.left),
            f64::from(m.top),
            f64::from(m.advance),
            f64::from(u8::from(m.is_double_resolution)),
            f64::from(size.width),
            f64::from(size.height),
        ];
        let metrics = js_sys::Float64Array::from(&metrics[..]);
        let bitmap = js_sys::Uint8Array::from(&glyph.bitmap.data[..]);
        js_sys::Array::of2(&metrics, &bitmap)
    }

    /// Shapes a batch of concatenated UTF-8 runs in one Wasm call, returning
    /// `[counts: Uint32Array, glyphs: Float32Array]` where each glyph takes
    /// 4 floats (`[code, x_offset, y_offset, advance]`).
    #[wasm_bindgen(js_name = shapeBatch)]
    pub fn shape_batch(&self, texts: &str, byte_lengths: &[u32], rtls: &[u8]) -> js_sys::Array {
        let mut counts = Vec::with_capacity(byte_lengths.len());
        let mut glyphs = Vec::new();
        let mut chars = Vec::new();
        let mut shaped = ShapedText::default();
        let mut offset = 0usize;
        for (&len, &rtl) in byte_lengths.iter().zip(rtls) {
            let end = offset.saturating_add(len as usize);
            chars.clear();
            shaped.glyphs.clear();
            shaped.adjusts.clear();
            if let Some(slice) = texts.get(offset..end) {
                chars.extend(slice.chars());
                self.shaper.shape(&chars, rtl != 0, &mut shaped);
            }
            offset = end;
            counts.push(shaped.glyphs.len() as u32);
            glyphs.reserve(shaped.glyphs.len() * 4);
            for (id, adjust) in shaped.glyphs.iter().zip(&shaped.adjusts) {
                glyphs.push(f32::from(id.code));
                glyphs.push(adjust.x_offset);
                glyphs.push(adjust.y_offset);
                glyphs.push(adjust.advance);
            }
        }
        let counts = js_sys::Uint32Array::from(&counts[..]);
        let glyphs = js_sys::Float32Array::from(&glyphs[..]);
        js_sys::Array::of2(&counts, &glyphs)
    }

    /// Rasterizes and SDF-transforms a batch of glyph codes in one Wasm call,
    /// returning `[metrics: Float64Array, bitmaps: Uint8Array]` with 8 metric
    /// values per glyph and all SDF bitmaps concatenated.
    #[wasm_bindgen(js_name = rasterizeSdfBatch)]
    pub fn rasterize_sdf_batch(&self, codes: &[u16]) -> js_sys::Array {
        let mut metrics = Vec::with_capacity(codes.len() * 8);
        let mut bitmaps = Vec::new();
        let mut scratch = SdfScratch::default();
        for &code in codes {
            let glyph = self.shaper.rasterize_glyph(GlyphID::with_type(code, self.font));
            let radius = if glyph.metrics.is_double_resolution { 16.0 } else { 8.0 };
            let sdf = transform_raster_to_sdf_with(&glyph.bitmap, radius, 0.25, &mut scratch);
            let m = &glyph.metrics;
            let size = sdf.size;
            metrics.extend_from_slice(&[
                f64::from(m.width),
                f64::from(m.height),
                f64::from(m.left),
                f64::from(m.top),
                f64::from(m.advance),
                f64::from(u8::from(m.is_double_resolution)),
                f64::from(size.width),
                f64::from(size.height),
            ]);
            bitmaps.extend_from_slice(&sdf.data);
        }
        let metrics = js_sys::Float64Array::from(&metrics[..]);
        let bitmaps = js_sys::Uint8Array::from(&bitmaps[..]);
        js_sys::Array::of2(&metrics, &bitmaps)
    }
}
