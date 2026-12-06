//! The style specification's layer types: their render halves, whose style
//! halves are `mln_style::layers`', through the engine's layer contract
//! (`mln_engine::layer`). Each type's module holds its render layer, its
//! programs, their blocks and shaders, and its layout, bucket and meshes;
//! symbol's holds its participant in placement too, through the engine's
//! placement contract (`mln_engine::placement`).

mod atlas_binding;
pub mod background;
pub mod circle;
mod color_ramp;
pub mod color_relief;
pub mod fill;
pub mod fill_extrusion;
pub mod heatmap;
pub mod hillshade;
pub mod line;
mod pattern;
mod pattern_layout;
mod quads;
pub mod raster;
mod segments;
mod subdivision;
pub mod symbol;
mod tessellator;

use mln_engine::RegistryBuilder;
use mln_engine::draw::{Depth, Draw};
use mln_gfx::{ColorMode, DepthMaskType};
use mln_style::bitmap::PremultipliedImage;
use mln_style::expression::functions::RegisterError;
use mln_style::sort;

/// Adds the style specification's layer types. Fails for a name that an
/// earlier call took.
pub fn register_layer_types(builder: &mut RegistryBuilder) -> Result<(), RegisterError> {
    builder.add_layer_type::<fill::layer::RenderFillLayer>()?;
    builder.add_layer_type::<line::layer::RenderLineLayer>()?;
    builder.add_layer_type::<circle::layer::RenderCircleLayer>()?;
    builder.add_layer_type::<raster::layer::RenderRasterLayer>()?;
    builder.add_layer_type::<background::layer::RenderBackgroundLayer>()?;
    builder.add_layer_type::<hillshade::layer::RenderHillshadeLayer>()?;
    builder.add_layer_type::<color_relief::layer::RenderColorReliefLayer>()?;
    builder.add_layer_type::<fill_extrusion::layer::RenderFillExtrusionLayer>()?;
    builder.add_layer_type::<heatmap::layer::RenderHeatmapLayer>()?;
    builder.add_placing_layer_type::<symbol::placement::SymbolPlacement>()
}

/// Orders features by their sort keys, as a layer's `*-sort-key` asks: a
/// later feature goes before earlier ones with an equal key, and features
/// with a NaN key go first.
fn sort_by_sort_key<T>(features: &mut [T], sort_key: impl Fn(&T) -> f32) {
    features.reverse();
    // Stable, so the reversal orders the features with equal keys.
    sort::sort_by(features, |a, b| {
        let (a, b) = (sort_key(a), sort_key(b));
        a.partial_cmp(&b).unwrap_or_else(|| b.is_nan().cmp(&a.is_nan()))
    });
}

/// Whether every texel of `image` is opaque, so that a draw of it at full
/// opacity covers what is under it.
fn opaque_image(image: &PremultipliedImage) -> bool {
    !image.data.is_empty() && image.data.as_chunks::<4>().0.iter().all(|texel| texel[3] == u8::MAX)
}

/// How a draw of a 2D layer that is `opaque` blends and draws: an opaque
/// one draws unblended, which its alpha of 1 makes the same as blending it,
/// and writes the layer's depth, in the opaque pass where its layer draws
/// there; another blends, in the translucent pass.
fn opaque_2d(opaque: bool, order: i64) -> (ColorMode, Draw) {
    let (color_mode, mask) = if opaque {
        (ColorMode::unblended(), DepthMaskType::ReadWrite)
    } else {
        (ColorMode::alpha_blended(), DepthMaskType::ReadOnly)
    };
    let draw = Draw { order, opaque, depth: Depth::Layer { sub_layer: 0, mask }, ..Draw::DEFAULT };
    (color_mode, draw)
}

#[cfg(test)]
mod test_support;
