//! `org.maplibre.tile-debug-color`: a tile-dependent style expression plugin
//! that hashes canonical `(z, x, y)` into a deterministic per-tile color.

use mln_plugin::{
    Color, ExprArg, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin,
};

/// Style expression name for [`TileDebugColorPlugin`].
pub const TILE_DEBUG_COLOR_EXPRESSION: &str = "org.maplibre.tile-debug-color";

/// `["org.maplibre.tile-debug-color"]` / `["org.maplibre.tile-debug-color", alpha] -> color`
/// (`TILE` capability).
///
/// Produces a deterministic per-tile color hashed from canonical `(z, x, y)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TileDebugColorPlugin;

impl TileDebugColorPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ExpressionPlugin for TileDebugColorPlugin {
    fn name(&self) -> &'static str {
        TILE_DEBUG_COLOR_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Color).with_capabilities(ExprCapabilities::TILE),
            ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number]), ExprType::Color)
                .with_capabilities(ExprCapabilities::TILE),
        ]
    }

    fn evaluate(&self, overload_index: usize, args: &[ExprArg<'_>], cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        let alpha = match (overload_index, args) {
            (0, []) => 1.0_f32,
            (1, [ExprArg::Number(a)]) => {
                if !a.is_finite() {
                    return Err("org.maplibre.tile-debug-color alpha must be finite".into());
                }
                a.clamp(0.0, 1.0) as f32
            }
            _ => return Err("org.maplibre.tile-debug-color expects () or (number)".into()),
        };
        let tile = cx.tile.ok_or("org.maplibre.tile-debug-color requires canonical tile context")?;
        // Mix (z, x, y) with splitmix64 so neighboring tiles get well-separated hues.
        let mut h = (u64::from(tile.z) << 48) ^ (u64::from(tile.x) << 24) ^ u64::from(tile.y);
        h = h.wrapping_add(0x9E37_79B9_7F4A_7C15);
        h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        h ^= h >> 31;

        let hue = ((h & 0xFFFF) as f32 / 65536.0) * 6.0;
        let sat = 0.65_f32;
        let val = 0.85_f32;
        let c = val * sat;
        let x = c * (1.0 - (hue % 2.0 - 1.0).abs());
        let m = val - c;
        let (r, g, b) = match hue as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        Ok(ExprValue::Color(Color::rgba(r + m, g + m, b + m, alpha)))
    }
}
