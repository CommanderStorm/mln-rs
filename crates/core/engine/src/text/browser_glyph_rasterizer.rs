//! The browser's local glyph rasterizer: draws a glyph with an
//! `OffscreenCanvas` 2D context, which `GlyphStore` turns into an SDF.
//!
//! A glyph is a 24px em drawn at 2x into a 60 × 60 bitmap, with a 3px
//! border, and the glyph's top measured per character. The font is each family of the font stack's
//! names, then the rasterizer's own CSS font family, which the browser falls
//! back from for a character the others lack. The weight and style come from
//! the stack's first name ([`font_name`](crate::text::font_name)).

use js_sys::Reflect;
use mln_style::bitmap::AlphaImage;
use mln_style::size::Size;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{OffscreenCanvas, OffscreenCanvasRenderingContext2d};

use crate::log_target;
use crate::text::constants::ONE_EM;
use crate::text::font_stack::FontStack;
use crate::text::glyph::{Glyph, GlyphID, GlyphMetrics};
use crate::text::local_fonts::LocalGlyphRasterizer;

// 2x bitmap with 1x logical metrics.
const TEXTURE_SCALE: u32 = 2;
const FONT_SIZE: f64 = ONE_EM as f64 * TEXTURE_SCALE as f64;
const LOGICAL_SIZE: u32 = 30;
const BITMAP_SIZE: u32 = LOGICAL_SIZE * TEXTURE_SCALE;
const RASTER_BUFFER: f64 = Glyph::BORDER_SIZE as f64 * TEXTURE_SCALE as f64;
const TOP_ADJUSTMENT: f64 = 26.5;

// Tiled batch grid: up to 128 glyphs (960 × 480) read back in one `getImageData`.
const TILE_COLS: usize = 16;
const TILE_ROWS: usize = 8;
const BATCH_CAPACITY: usize = TILE_COLS * TILE_ROWS;
const CANVAS_WIDTH: u32 = BITMAP_SIZE * TILE_COLS as u32;
const CANVAS_HEIGHT: u32 = BITMAP_SIZE * TILE_ROWS as u32;

/// Draws glyphs with the browser's fonts.
#[derive(Debug)]
pub struct BrowserGlyphRasterizer {
    /// The CSS font family after the stack's own, such as `sans-serif`.
    font_family: String,
}

thread_local! {
    /// The thread's canvas, created at its first glyph.
    #[expect(clippy::disallowed_types, reason = "thread-local !Send OffscreenCanvas on single-threaded wasm32")]
    static CANVAS: std::cell::RefCell<CanvasState> = const { std::cell::RefCell::new(CanvasState::Unmade) };
}

enum CanvasState {
    Unmade,
    Made(Canvas),
    /// The canvas couldn't be created.
    Failed,
}

struct Canvas {
    // Kept alive with its context.
    _canvas: OffscreenCanvas,
    context: OffscreenCanvasRenderingContext2d,
    /// The context's `font`, as last set.
    font: String,
}

impl BrowserGlyphRasterizer {
    /// A rasterizer that falls back to `font_family`, a CSS font family list.
    #[must_use]
    pub fn new(font_family: String) -> Self {
        BrowserGlyphRasterizer { font_family }
    }

    /// The CSS font of the glyphs of `font_stack`.
    fn font(&self, font_stack: &FontStack) -> String {
        let first = crate::text::font_name::parse(font_stack.first().map_or("", String::as_str));
        let style = if first.italic { "italic" } else { "normal" };
        let mut families: Vec<String> = Vec::new();
        for name in font_stack {
            let family = format!("\"{}\"", crate::text::font_name::parse(name).family.replace(['"', '\\'], ""));
            if !families.contains(&family) {
                families.push(family);
            }
        }
        families.push(self.font_family.clone());
        format!("{style} {} {FONT_SIZE}px {}", first.weight, families.join(", "))
    }
}

impl LocalGlyphRasterizer for BrowserGlyphRasterizer {
    fn rasterize_glyph(&self, font_stack: &FontStack, glyph_id: GlyphID) -> Option<Glyph> {
        self.rasterize_glyphs(font_stack, &[glyph_id]).into_iter().next().flatten()
    }

    fn rasterize_glyphs(&self, font_stack: &FontStack, glyph_ids: &[GlyphID]) -> Vec<Option<Glyph>> {
        if glyph_ids.is_empty() {
            return Vec::new();
        }
        let font = self.font(font_stack);
        CANVAS.with_borrow_mut(|state| {
            if matches!(state, CanvasState::Unmade) {
                *state = match Canvas::new() {
                    Ok(canvas) => CanvasState::Made(canvas),
                    Err(error) => {
                        tracing::warn!(target: log_target::GLYPH, error = ?error, "Unable to create a canvas for local glyphs");
                        CanvasState::Failed
                    }
                };
            }
            let CanvasState::Made(canvas) = state else {
                return vec![None; glyph_ids.len()];
            };
            canvas.draw_batch(&font, glyph_ids)
        })
    }
}

impl Canvas {
    fn new() -> Result<Self, JsValue> {
        let canvas = OffscreenCanvas::new(CANVAS_WIDTH, CANVAS_HEIGHT)?;
        let options = js_sys::Object::new();
        Reflect::set(&options, &"willReadFrequently".into(), &true.into())?;
        let context: OffscreenCanvasRenderingContext2d = canvas
            .get_context_with_context_options("2d", &options)?
            .ok_or_else(|| JsValue::from_str("no 2d context"))?
            .dyn_into()?;
        context.set_text_baseline("alphabetic");
        context.set_text_align("left");
        context.set_fill_style_str("black");
        Ok(Canvas { _canvas: canvas, context, font: String::new() })
    }

    /// Draws `glyph_ids` in `font` in tiled batches of up to [`BATCH_CAPACITY`]
    /// cells, issuing one `getImageData` readback per batch.
    fn draw_batch(&mut self, font: &str, glyph_ids: &[GlyphID]) -> Vec<Option<Glyph>> {
        if self.font != font {
            self.context.set_font(font);
            self.font = font.to_owned();
        }
        let mut results: Vec<Option<Glyph>> = (0..glyph_ids.len()).map(|_| None).collect();
        let mut base = 0;
        while base < glyph_ids.len() {
            let chunk = &glyph_ids[base..(base + BATCH_CAPACITY).min(glyph_ids.len())];
            if let Err(error) = self.draw_chunk(chunk, &mut results[base..base + chunk.len()]) {
                tracing::warn!(target: log_target::GLYPH, error = ?error, "Unable to draw a batch of local glyphs");
            }
            base += chunk.len();
        }
        results
    }

    fn draw_chunk(&self, glyph_ids: &[GlyphID], out: &mut [Option<Glyph>]) -> Result<(), JsValue> {
        let context = &self.context;
        let valid: Vec<(usize, GlyphID, char)> = glyph_ids
            .iter()
            .enumerate()
            .filter_map(|(idx, &id)| char::from_u32(u32::from(id.code)).map(|ch| (idx, id, ch)))
            .collect();
        if valid.is_empty() {
            return Ok(());
        }
        let cols = valid.len().min(TILE_COLS);
        let rows = valid.len().div_ceil(TILE_COLS);
        let read_w = cols as u32 * BITMAP_SIZE;
        let read_h = rows as u32 * BITMAP_SIZE;
        let size = f64::from(BITMAP_SIZE);
        let scale = f64::from(TEXTURE_SCALE);

        context.clear_rect(0.0, 0.0, f64::from(read_w), f64::from(read_h));

        let mut placed: Vec<(usize, usize, usize, GlyphID, GlyphMetrics)> = Vec::with_capacity(valid.len());
        let mut utf8_buf = [0u8; 4];
        for (slot, (orig_idx, glyph_id, ch)) in valid.into_iter().enumerate() {
            let col = slot % TILE_COLS;
            let row = slot / TILE_COLS;
            let x0 = f64::from(col as u32 * BITMAP_SIZE);
            let y0 = f64::from(row as u32 * BITMAP_SIZE);
            let text = ch.encode_utf8(&mut utf8_buf);
            let measured = match context.measure_text(text) {
                Ok(m) => m,
                Err(error) => {
                    tracing::warn!(target: log_target::GLYPH, glyph = glyph_id.code, error = ?error, "Unable to measure a glyph");
                    continue;
                }
            };
            let glyph_top = measured.actual_bounding_box_ascent().ceil().max(0.0);
            let glyph_bottom = measured.actual_bounding_box_descent().ceil().max(0.0);
            let needs_clip = measured.actual_bounding_box_left() > 0.0
                || measured.actual_bounding_box_right() > size
                || RASTER_BUFFER + glyph_top + glyph_bottom > size;
            if needs_clip {
                context.save();
                context.begin_path();
                context.rect(x0, y0, size, size);
                context.clip();
            }
            let draw_result = context.fill_text(text, x0, y0 + RASTER_BUFFER + glyph_top);
            if needs_clip {
                context.restore();
            }
            if let Err(error) = draw_result {
                tracing::warn!(target: log_target::GLYPH, glyph = glyph_id.code, error = ?error, "Unable to draw a glyph");
                continue;
            }
            let metrics = GlyphMetrics {
                width: LOGICAL_SIZE,
                height: LOGICAL_SIZE,
                left: f32::from(Glyph::BORDER_SIZE) + 0.5,
                top: (glyph_top / scale - TOP_ADJUSTMENT) as f32,
                advance: (measured.width() / scale).round() as u32,
                is_double_resolution: true,
            };
            placed.push((orig_idx, col, row, glyph_id, metrics));
        }

        if placed.is_empty() {
            return Ok(());
        }

        let rgba = context.get_image_data(0.0, 0.0, f64::from(read_w), f64::from(read_h))?.data().0;
        let cell_w = BITMAP_SIZE as usize;
        let cell_h = BITMAP_SIZE as usize;
        let stride = read_w as usize;
        for (orig_idx, col, row, glyph_id, metrics) in placed {
            let mut alpha = Vec::with_capacity(cell_w * cell_h);
            let base_y = row * cell_h;
            let base_x = col * cell_w;
            for y in 0..cell_h {
                let row_start = ((base_y + y) * stride + base_x) * 4;
                let row_end = row_start + cell_w * 4;
                if let Some(slice) = rgba.get(row_start..row_end) {
                    alpha.extend(slice.as_chunks::<4>().0.iter().map(|texel| texel[3]));
                }
            }
            if alpha.len() == cell_w * cell_h {
                out[orig_idx] = Some(Glyph {
                    id: glyph_id,
                    bitmap: AlphaImage::from_vec(Size::new(BITMAP_SIZE, BITMAP_SIZE), alpha),
                    metrics,
                });
            }
        }
        Ok(())
    }
}
