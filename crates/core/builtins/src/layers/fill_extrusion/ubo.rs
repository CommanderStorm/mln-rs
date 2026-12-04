//! The fill extrusions' blocks.

use mln_gfx::shaders::block::uniform_block;

uniform_block! {
    /// The fill extrusion shader's per-drawable uniform block.
    pub struct FillExtrusionDrawableUBO {
        pub matrix: [f32; 4 * 4],
        pub pixel_coord_upper: [f32; 2],
        pub pixel_coord_lower: [f32; 2],
        pub height_factor: f32,
        pub tile_ratio: f32,

        // Interpolations
        pub base_t: f32,
        pub height_t: f32,
        pub color_t: f32,
        pub opacity_t: f32,
        pub pattern_from_t: f32,
        pub pattern_to_t: f32,
        /// Where `FillExtrusionPulledShader` finds a vertex's paint values in
        /// the buffer it reads them from, in words, six bits each from the
        /// lowest: how many a vertex takes, then the offset in them of its
        /// base, its height, its color and its opacity.
        pub paint_layout: u32,
        pub pad1: f32,
        pub pad2: [f32; 2],
    }
}

uniform_block! {
    /// The fill extrusion shader's per-tile uniform block.
    pub struct FillExtrusionTilePropsUBO {
        pub pattern_from: [f32; 4],
        pub pattern_to: [f32; 4],
        pub texsize: [f32; 2],
        /// The pixel ratios of the from and to images.
        pub pixel_ratio_from: f32,
        pub pixel_ratio_to: f32,
    }
}

uniform_block! {
    /// Evaluated properties that do not depend on the tile. `color`
    /// is the premultiplied color as r, g, b, a floats. `opacity` is what
    /// the draws multiply their color by, besides each extrusion's own
    /// opacity where it has one. `light_position` is the light in the map's
    /// frame, x east, y south and z up, and `globe_light_position` the same
    /// light in the unit sphere's frame, turned from the frame of the
    /// sphere's surface at the map's center.
    pub struct FillExtrusionPropsUBO {
        pub color: [f32; 4],
        pub light_color: [f32; 3],
        pub pad1: f32,
        pub light_position: [f32; 3],
        pub base: f32,
        pub height: f32,
        pub light_intensity: f32,
        pub vertical_gradient: f32,
        pub opacity: f32,
        pub fade: f32,
        pub from_scale: f32,
        pub to_scale: f32,
        pub pad2: f32,
        pub globe_light_position: [f32; 3],
        pub pad3: f32,
    }
}
