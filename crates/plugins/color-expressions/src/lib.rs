//! Pure color style expression plugins written solely on [`mln_plugin`]:
//!
//! - [`MixColorPlugin`] (`org.maplibre.mix-color`): blends two straight-RGBA
//!   colors with `t` clamped to `[0, 1]`.
//! - [`ContrastColorPlugin`] (`org.maplibre.contrast-color`): picks black/white
//!   or the higher-contrast candidate for an opaque background by WCAG 2.1
//!   contrast ratio.
//!
//! They register identically on an in-process `mln_engine::RegistryBuilder`
//! (`add_expression_plugin`) and on a C Plugin ABI host
//! (`mln_plugin_c::RegistryBuilder::register_expression`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use mln_plugin::{Color, ExprArg, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin};

/// Style expression name for [`MixColorPlugin`].
pub const MIX_COLOR_EXPRESSION: &str = "org.maplibre.mix-color";

/// Style expression name for [`ContrastColorPlugin`].
pub const CONTRAST_COLOR_EXPRESSION: &str = "org.maplibre.contrast-color";

/// `["org.maplibre.mix-color", colorA, colorB, t] -> color`.
///
/// Linearly blends two straight-RGBA colors with `t` clamped to `[0, 1]`.
#[derive(Clone, Copy, Debug, Default)]
pub struct MixColorPlugin;

impl MixColorPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ExpressionPlugin for MixColorPlugin {
    fn name(&self) -> &'static str {
        MIX_COLOR_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(
            ExprParams::Fixed(vec![ExprType::Color, ExprType::Color, ExprType::Number]),
            ExprType::Color,
        )]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> Result<ExprValue, String> {
        let [ExprArg::Color(a), ExprArg::Color(b), ExprArg::Number(t)] = args else {
            return Err("org.maplibre.mix-color expects (color, color, number)".into());
        };
        if !t.is_finite() {
            return Err("org.maplibre.mix-color factor must be finite".into());
        }
        let t = t.clamp(0.0, 1.0) as f32;
        let inv = 1.0 - t;
        Ok(ExprValue::Color(Color::rgba(
            a.r * inv + b.r * t,
            a.g * inv + b.g * t,
            a.b * inv + b.b * t,
            a.a * inv + b.a * t,
        )))
    }
}

/// `["org.maplibre.contrast-color", bg]` / `["org.maplibre.contrast-color", bg, a, b] -> color`.
///
/// Picks the color with the higher WCAG 2.1 contrast ratio against an opaque
/// background `bg`. Translucent candidates are alpha-composited over `bg`
/// (after clamping extended-sRGB channels to `[0, 1]`, matching renderer
/// premultiplication) before scoring.
#[derive(Clone, Copy, Debug, Default)]
pub struct ContrastColorPlugin;

impl ContrastColorPlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ExpressionPlugin for ContrastColorPlugin {
    fn name(&self) -> &'static str {
        CONTRAST_COLOR_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Color]), ExprType::Color),
            ExprOverloadDesc::new(
                ExprParams::Fixed(vec![ExprType::Color, ExprType::Color, ExprType::Color]),
                ExprType::Color,
            ),
        ]
    }

    fn evaluate(&self, overload_index: usize, args: &[ExprArg<'_>], _cx: &ExprEvalCx<'_>) -> Result<ExprValue, String> {
        match (overload_index, args) {
            (0, [ExprArg::Color(bg)]) => {
                if bg.a < 1.0 {
                    return Err("org.maplibre.contrast-color background must be opaque".into());
                }
                let black = contrast_ratio(*bg, Color::BLACK);
                let white = contrast_ratio(*bg, Color::WHITE);
                Ok(ExprValue::Color(if white >= black { Color::WHITE } else { Color::BLACK }))
            }
            (1, [ExprArg::Color(bg), ExprArg::Color(a), ExprArg::Color(b)]) => {
                if bg.a < 1.0 {
                    return Err("org.maplibre.contrast-color background must be opaque".into());
                }
                let ra = contrast_ratio(*bg, composite_over(*a, *bg));
                let rb = contrast_ratio(*bg, composite_over(*b, *bg));
                Ok(ExprValue::Color(if ra >= rb { *a } else { *b }))
            }
            _ => Err("org.maplibre.contrast-color expects (color) or (color, color, color)".into()),
        }
    }
}

/// WCAG 2.1 relative luminance for an sRGB color.
fn relative_luminance(c: Color) -> f64 {
    fn channel(v: f32) -> f64 {
        let v = f64::from(v.clamp(0.0, 1.0));
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }
    0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
}

/// Composites straight-RGBA `fg` over opaque `bg` after clipping extended-sRGB
/// channels to `[0, 1]` (matching renderer premultiplication) so translucent
/// candidates are scored by their actual rendered color.
fn composite_over(fg: Color, bg: Color) -> Color {
    let a = fg.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Color::rgba(
        fg.r.clamp(0.0, 1.0) * a + bg.r.clamp(0.0, 1.0) * inv,
        fg.g.clamp(0.0, 1.0) * a + bg.g.clamp(0.0, 1.0) * inv,
        fg.b.clamp(0.0, 1.0) * a + bg.b.clamp(0.0, 1.0) * inv,
        1.0,
    )
}

fn contrast_ratio(a: Color, b: Color) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}
