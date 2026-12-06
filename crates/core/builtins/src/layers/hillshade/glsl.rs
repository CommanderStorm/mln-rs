//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the hillshades'
//! programs.

use mln_engine::draw::ground::glsl::hillshade_shading;
use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

/// The DEM, which GL ES samples at `highp`.
const HILLSHADE_PREPARE_DECLARATIONS: GlslEsDeclarations =
    GlslEsDeclarations { highp_samplers: &["image"], ..GlslEsDeclarations::DEFAULT };

pub(crate) const HILLSHADE: GlslSource = GlslSource {
    vertex: r"

MLN_LOC(0) out vec2 v_pos;
// Past 0 on a cap to a pole, whose vertex at the pole has 1.
MLN_LOC(1) out float v_cap;

void main() {
#ifndef MLN_GL
    const HillshadeDrawableUBO drawable = MLN_ELEM(drawableVector);
#endif

    gl_Position = projectTile(vec2(a_pos), vec2(a_pos));

    v_pos = vec2(a_texture_pos) / 8192.0;
#ifndef MLN_GL
    v_pos.y = 1.0 - v_pos.y;
#endif
    v_cap = float(a_pos.y) < GLOBE_POLE_NORTH_Y || float(a_pos.y) > GLOBE_POLE_SOUTH_Y ? 1.0 : 0.0;
}
",
    fragment: concat!(
        r"

MLN_LOC(0) in vec2 v_pos;
MLN_LOC(1) in float v_cap;

",
        hillshade_shading!(),
        r"
void main() {
    vec4 pixel = texture(u_image, v_pos);
    int num_lights = MLN_ELEM(tilePropsVector).num_lights;
    // Without lights, the slopes as they were prepared, which the terrain's
    // surface shades.
    if (num_lights == 0) {
        fragColor = pixel;
        return;
    }

    // Scale the derivative based on the mercator distortion at this latitude
    vec2 latrange = MLN_ELEM(tilePropsVector).latrange;
#ifdef MLN_GL
    float lat_t = 1.0 - v_pos.y;
#else
    float lat_t = v_pos.y;
#endif
    float scaleFactor = cos(radians((latrange.x - latrange.y) * lat_t + latrange.y));

    // The derivative is scaled back from [0, 1] texture range to world-space slope
    // Texture range [0, 1] corresponds to slope range [-4, 4]
    vec2 deriv = ((pixel.rg - 128.0 / 255.0) * 8.0) / scaleFactor;
    // A cap to a pole has no DEM of its own, so it shades as flat ground.
    if (v_cap > 0.0) {
        deriv = vec2(0.0);
    }

    hillshade(deriv, MLN_ELEM(tilePropsVector).exaggeration, num_lights, MLN_ELEM(tilePropsVector).method);
}
"
    ),
};

pub(crate) const HILLSHADE_ES: GlslEsSource = HILLSHADE.es(&GlslEsDeclarations::DEFAULT);

pub(crate) const HILLSHADE_PREPARE: GlslSource = GlslSource {
    vertex: r"

MLN_LOC(0) out vec2 v_pos;

void main() {
    gl_Position = drawable.matrix * vec4(vec2(a_pos), 0.0, 1.0);

    highp vec2 epsilon = vec2(1.0) / tileProps.dimension;
    float scale = (tileProps.dimension.x - 2.0) / tileProps.dimension.x;
    v_pos = vec2(a_texture_pos) / 8192.0 * scale + epsilon;
}
",
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

MLN_LOC(0) in vec2 v_pos;

// The height in meters of the DEM at `coord`, by the rule of
// `mln_engine::tile::dem`. The channels aren't rounded: the decode is linear in
// them, so where a linear sampler interpolates them, it interpolates the
// heights.
float getElevation(vec2 coord) {
    vec3 rgb = texture(u_image, coord).rgb * 255.0;
    vec4 unpack = tileProps.unpack;
    return (rgb.r * unpack.x + rgb.g * unpack.y + rgb.b * unpack.z + unpack.w) * tileProps.unpack_scale;
}

void main() {
    vec2 epsilon = 1.0 / tileProps.dimension;
    float tileSize = tileProps.dimension.x - 2.0;

    // queried pixels (using Sobel operator kernel):
    // +-----------+
    // |   |   |   |
    // | a | b | c |
    // |   |   |   |
    // +-----------+
    // |   |   |   |
    // | d | e | f |
    // |   |   |   |
    // +-----------+
    // |   |   |   |
    // | g | h | i |
    // |   |   |   |
    // +-----------+

    float a = getElevation(v_pos + vec2(-epsilon.x, -epsilon.y));
    float b = getElevation(v_pos + vec2(0.0, -epsilon.y));
    float c = getElevation(v_pos + vec2(epsilon.x, -epsilon.y));
    float d = getElevation(v_pos + vec2(-epsilon.x, 0.0));
  //float e = getElevation(v_pos);
    float f = getElevation(v_pos + vec2(epsilon.x, 0.0));
    float g = getElevation(v_pos + vec2(-epsilon.x, epsilon.y));
    float h = getElevation(v_pos + vec2(0.0, epsilon.y));
    float i = getElevation(v_pos + vec2(epsilon.x, epsilon.y));

    // Convert the raw pixel-space derivative (slope) into world-space slope:
    // divide it by 8 times the meters a DEM pixel spans, the zoom 0 world's
    // width over the pixels across the zoom's tiles, which is
    // pow(2.0, 3.0 + log2_world_width - zoom) / tileSize.
    // The exaggeration factor is applied to scale the effect at lower zooms.
    float exaggerationFactor = tileProps.zoom < 2.0 ? 0.4 : tileProps.zoom < 4.5 ? 0.35 : 0.3;
    float exaggeration = tileProps.zoom < 15.0 ? (tileProps.zoom - 15.0) * exaggerationFactor : 0.0;

    vec2 deriv = vec2(
        (c + f + f + i) - (a + d + d + g),
        (g + h + h + i) - (a + b + b + c)
    ) * tileSize / pow(2.0, exaggeration + (3.0 + tileProps.log2_world_width - tileProps.zoom));

    // Encode the derivative into the color channels (r and g)
    // The derivative is scaled from world-space slope to the range [0, 1] for texture storage.
    // The maximum possible world-space derivative is assumed to be 4 (hence division by 8.0).
    // Flat ground is stored as 128/255, which 8 bits hold exactly, so that it
    // reads back as no slope at all.
    fragColor = clamp(vec4(
        deriv.x / 8.0 + 128.0 / 255.0,
        deriv.y / 8.0 + 128.0 / 255.0,
        1.0,
        1.0), 0.0, 1.0);
}
",
};

pub(crate) const HILLSHADE_PREPARE_ES: GlslEsSource = HILLSHADE_PREPARE.es(&HILLSHADE_PREPARE_DECLARATIONS);
