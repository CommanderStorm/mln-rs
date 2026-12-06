//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the lines'
//! programs.

use mln_gfx::shaders::block::{Block, UniformBlock};
use mln_gfx::shaders::source::Precision::{self, Low, Medium};
use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

use super::ubo::{
    LineDrawableUBO, LineEvaluatedPropsUBO, LineGradientDrawableUBO, LinePatternDrawableUBO, LinePatternTilePropsUBO,
    LineSDFDrawableUBO,
};

/// The precisions of the members of the lines' evaluated properties.
const LINE_PROPS: [(&Block, Precision, &[&str]); 2] = [
    (LineEvaluatedPropsUBO::BLOCK, Medium, &["gapwidth", "width"]),
    (LineEvaluatedPropsUBO::BLOCK, Low, &["blur", "opacity", "offset", "floorwidth"]),
];

/// The precisions of the plain lines' values.
const LINE_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[
        (LineDrawableUBO::BLOCK, Medium, &["ratio"]),
        (LineDrawableUBO::BLOCK, Low, &["color_t", "blur_t", "opacity_t", "gapwidth_t", "offset_t", "width_t"]),
        LINE_PROPS[0],
        LINE_PROPS[1],
    ],
    attributes: &[(Medium, &["gapwidth", "width"]), (Low, &["blur", "offset", "opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// The precisions of the gradient lines' values.
const LINE_GRADIENT_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[
        (LineGradientDrawableUBO::BLOCK, Medium, &["ratio"]),
        (LineGradientDrawableUBO::BLOCK, Low, &["blur_t", "opacity_t", "gapwidth_t", "offset_t", "width_t"]),
        LINE_PROPS[0],
        LINE_PROPS[1],
    ],
    attributes: &[(Medium, &["gapwidth", "width"]), (Low, &["blur", "offset", "opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// The precisions of the pattern lines' values.
const LINE_PATTERN_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[
        (LinePatternDrawableUBO::BLOCK, Medium, &["ratio"]),
        (
            LinePatternDrawableUBO::BLOCK,
            Low,
            &[
                "blur_t",
                "opacity_t",
                "gapwidth_t",
                "offset_t",
                "width_t",
                "pattern_from_t",
                "pattern_to_t",
                "floorwidth_t",
            ],
        ),
        (LinePatternTilePropsUBO::BLOCK, Medium, &["scale"]),
        LINE_PROPS[0],
        LINE_PROPS[1],
    ],
    attributes: &[(Medium, &["gapwidth", "width"]), (Low, &["blur", "offset", "opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// The precisions of the members of the dashed lines' draws.
const LINE_SDF_DRAWABLE: [(&Block, Precision, &[&str]); 2] = [
    (LineSDFDrawableUBO::BLOCK, Medium, &["ratio"]),
    (
        LineSDFDrawableUBO::BLOCK,
        Low,
        &["color_t", "blur_t", "opacity_t", "gapwidth_t", "offset_t", "width_t", "floorwidth_t"],
    ),
];

/// The precisions of the dashed lines' values.
const LINE_SDF_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[LINE_SDF_DRAWABLE[0], LINE_SDF_DRAWABLE[1], LINE_PROPS[0], LINE_PROPS[1]],
    attributes: &[(Medium, &["gapwidth", "width"]), (Low, &["blur", "floorwidth", "offset", "opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// The precisions of the dashed gradient lines' values.
const LINE_GRADIENT_SDF_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[LINE_SDF_DRAWABLE[0], LINE_SDF_DRAWABLE[1], LINE_PROPS[0], LINE_PROPS[1]],
    attributes: &[(Medium, &["gapwidth", "offset", "width"]), (Low, &["blur", "floorwidth", "opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// The line programs' `LINE_NORMAL_SCALE` and `MAX_LINE_DISTANCE`.
macro_rules! line_constants {
    () => {
        r#"
// The maximum allowed miter limit is 2.0 at the moment. The extrude normal is stored
// in a byte (-128..127). We scale regular normals up to length 63, but there are also
// "special" normals that have a bigger length (of up to 126 in this case).
#define LINE_NORMAL_SCALE (1.0 / 63.0)

// The attribute conveying progress along a line is scaled to [0, 2^15).
#define MAX_LINE_DISTANCE 32767.0
"#
    };
}

pub(crate) const LINE: GlslSource = GlslSource {
    vertex: concat!(
        line_constants!(),
        r"

MLN_LOC(0) out vec2 v_normal;
MLN_LOC(1) out vec2 v_width2;
MLN_LOC(2) out float v_gamma_scale;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(3) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) out lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) out lowp float v_opacity;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(6) out highp float v_tile_x;
#endif

void main() {
#ifndef HAS_UNIFORM_u_color
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#ifndef HAS_UNIFORM_u_blur
    v_blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
#endif

#ifndef HAS_UNIFORM_u_opacity
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#ifndef HAS_UNIFORM_u_gapwidth
    mediump float gapwidth = unpack_mix_float(a_gapwidth, MLN_ELEM(drawableVector).gapwidth_t) / 2.0;
#else
    mediump float gapwidth = props.gapwidth / 2.0;
#endif

#ifndef HAS_UNIFORM_u_offset
    lowp float offset = unpack_mix_float(a_offset, MLN_ELEM(drawableVector).offset_t) * -1.0;
#else
    lowp float offset = props.offset * -1.0;
#endif

#ifndef HAS_UNIFORM_u_width
    mediump float width = unpack_mix_float(a_width, MLN_ELEM(drawableVector).width_t);
#else
    mediump float width = props.width;
#endif

    // the distance over which the line edge fades out.
    // Retina devices need a smaller distance to avoid aliasing.
    float ANTIALIASING = 1.0 / DEVICE_PIXEL_RATIO / 2.0;

    vec2 a_extrude = vec2(a_data.xy) - 128.0;
    vec2 pos_normal = vec2(a_pos_normal);
    vec2 pos = floor(pos_normal * 0.5);

    // x is 1 if it's a round cap, 0 otherwise
    // y is 1 if the normal points up, and -1 if it points down
    // We store these in the least significant bit of a_pos_normal
    mediump vec2 normal = pos_normal - 2.0 * pos;
    normal.y = normal.y * 2.0 - 1.0;
    v_normal = normal;

    float halfwidth = width / 2.0;

    float inset = gapwidth + (gapwidth > 0.0 ? ANTIALIASING : 0.0);
    float outset = gapwidth + halfwidth * (gapwidth > 0.0 ? 2.0 : 1.0) + (halfwidth == 0.0 ? 0.0 : ANTIALIASING);

    // Scale the extrusion vector down to a normal and then up by the line width
    // of this vertex.
    mediump vec2 dist = outset * a_extrude * LINE_NORMAL_SCALE;

    // Offset the line to the side: along the miter vector of a join, which
    // every vertex of the join shares, and the vertex's normal elsewhere.
    mediump vec2 offset2 = offset * vec2(a_offset_normal) * LINE_NORMAL_SCALE * normal.y;

    mediump float ratio = MLN_ELEM(drawableVector).ratio;
#ifdef PROJECTION_GLOBE
    float adjustedThickness = projectLineThickness(pos.y);
    vec4 projected_no_extrude = projectTile(pos + offset2 / ratio * adjustedThickness);
    vec2 extrudedPos = pos + (offset2 + dist) / ratio * adjustedThickness;
    gl_Position = projectTile(extrudedPos);
    v_tile_x = antimeridianClipX(extrudedPos);
    vec4 projected_extrude = gl_Position - projected_no_extrude;
#else
    vec4 projected_extrude = MLN_ELEM(drawableVector).matrix * vec4(dist / ratio, 0.0, 0.0);
    gl_Position = applyLayerDepth(MLN_ELEM(drawableVector).matrix * vec4(pos + offset2 / ratio, 0.0, 1.0) + projected_extrude);
#endif

    // calculate how much the perspective view squishes or stretches the extrude
    float extrude_length_without_perspective = length(dist);
    float extrude_length_with_perspective = length(projected_extrude.xy / gl_Position.w * paintParams.units_to_pixels);
    v_gamma_scale = extrude_length_without_perspective / extrude_length_with_perspective;

    v_width2 = vec2(outset, inset);
}
",
    ),
    fragment: r"

MLN_LOC(0) in vec2 v_normal;
MLN_LOC(1) in vec2 v_width2;
MLN_LOC(2) in float v_gamma_scale;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(3) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) in lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) in lowp float v_opacity;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(6) in highp float v_tile_x;
#endif

void main() {
#ifdef PROJECTION_GLOBE
    if (clippedAtAntimeridian(v_tile_x)) {
        discard;
    }
#endif

#ifdef HAS_UNIFORM_u_color
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif

#ifdef HAS_UNIFORM_u_blur
    lowp float blur = props.blur;
#else
    lowp float blur = v_blur;
#endif

#ifdef HAS_UNIFORM_u_opacity
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

    // Calculate the distance of the pixel from the line in pixels.
    float dist = length(v_normal) * v_width2.s;

    // Calculate the antialiasing fade factor. This is either when fading in
    // the line in case of an offset line (v_width2.t) or when fading out
    // (v_width2.s)
    float blur2 = (blur + 1.0 / DEVICE_PIXEL_RATIO) * v_gamma_scale;
    float alpha = clamp(min(dist - (v_width2.t - blur2), v_width2.s - dist) / blur2, 0.0, 1.0);

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const LINE_ES: GlslEsSource = LINE.es(&LINE_DECLARATIONS);

pub(crate) const LINE_GRADIENT: GlslSource = GlslSource {
    vertex: concat!(
        line_constants!(),
        r"

MLN_LOC(0) out vec2 v_normal;
MLN_LOC(1) out vec2 v_width2;
MLN_LOC(2) out float v_gamma_scale;
MLN_LOC(3) out highp float v_lineprogress;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) out lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) out lowp float v_opacity;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(6) out highp float v_tile_x;
#endif

void main() {
#ifndef HAS_UNIFORM_u_blur
    v_blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
#endif

#ifndef HAS_UNIFORM_u_opacity
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#ifndef HAS_UNIFORM_u_gapwidth
    mediump float gapwidth = unpack_mix_float(a_gapwidth, MLN_ELEM(drawableVector).gapwidth_t) / 2.0;
#else
    mediump float gapwidth = props.gapwidth / 2.0;
#endif

#ifndef HAS_UNIFORM_u_offset
    lowp float offset = unpack_mix_float(a_offset, MLN_ELEM(drawableVector).offset_t) * -1.0;
#else
    lowp float offset = props.offset * -1.0;
#endif

#ifndef HAS_UNIFORM_u_width
    mediump float width = unpack_mix_float(a_width, MLN_ELEM(drawableVector).width_t);
#else
    mediump float width = props.width;
#endif

    // the distance over which the line edge fades out.
    // Retina devices need a smaller distance to avoid aliasing.
    float ANTIALIASING = 1.0 / DEVICE_PIXEL_RATIO / 2.0;

    vec4 data = vec4(a_data);
    vec2 a_extrude = data.xy - 128.0;
    vec2 pos_normal = vec2(a_pos_normal);
    vec2 pos = floor(pos_normal * 0.5);
    v_lineprogress = (floor(data.z / 4.0) + data.w * 64.0) * 2.0 / MAX_LINE_DISTANCE;

    // x is 1 if it's a round cap, 0 otherwise
    // y is 1 if the normal points up, and -1 if it points down
    // We store these in the least significant bit of a_pos_normal
    mediump vec2 normal = pos_normal - 2.0 * pos;
    normal.y = normal.y * 2.0 - 1.0;
    v_normal = normal;

    float halfwidth = width / 2.0;

    float inset = gapwidth + (gapwidth > 0.0 ? ANTIALIASING : 0.0);
    float outset = gapwidth + halfwidth * (gapwidth > 0.0 ? 2.0 : 1.0) + (halfwidth == 0.0 ? 0.0 : ANTIALIASING);

    // Scale the extrusion vector down to a normal and then up by the line width
    // of this vertex.
    mediump vec2 dist = outset * a_extrude * LINE_NORMAL_SCALE;

    // Offset the line to the side: along the miter vector of a join, which
    // every vertex of the join shares, and the vertex's normal elsewhere.
    mediump vec2 offset2 = offset * vec2(a_offset_normal) * LINE_NORMAL_SCALE * normal.y;

    mediump float ratio = MLN_ELEM(drawableVector).ratio;
#ifdef PROJECTION_GLOBE
    float adjustedThickness = projectLineThickness(pos.y);
    vec4 projected_no_extrude = projectTile(pos + offset2 / ratio * adjustedThickness);
    vec2 extrudedPos = pos + (offset2 + dist) / ratio * adjustedThickness;
    gl_Position = projectTile(extrudedPos);
    v_tile_x = antimeridianClipX(extrudedPos);
    vec4 projected_extrude = gl_Position - projected_no_extrude;
#else
    vec4 projected_extrude = MLN_ELEM(drawableVector).matrix * vec4(dist / ratio, 0.0, 0.0);
    gl_Position = applyLayerDepth(MLN_ELEM(drawableVector).matrix * vec4(pos + offset2 / ratio, 0.0, 1.0) + projected_extrude);
#endif

    // calculate how much the perspective view squishes or stretches the extrude
    float extrude_length_without_perspective = length(dist);
    float extrude_length_with_perspective = length(projected_extrude.xy / gl_Position.w * paintParams.units_to_pixels);
    v_gamma_scale = extrude_length_without_perspective / extrude_length_with_perspective;

    v_width2 = vec2(outset, inset);
}
",
    ),
    fragment: r"

MLN_LOC(0) in vec2 v_normal;
MLN_LOC(1) in vec2 v_width2;
MLN_LOC(2) in float v_gamma_scale;
MLN_LOC(3) in highp float v_lineprogress;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) in lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) in lowp float v_opacity;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(6) in highp float v_tile_x;
#endif

void main() {
#ifdef PROJECTION_GLOBE
    if (clippedAtAntimeridian(v_tile_x)) {
        discard;
    }
#endif

#ifdef HAS_UNIFORM_u_blur
    lowp float blur = props.blur;
#else
    lowp float blur = v_blur;
#endif

#ifdef HAS_UNIFORM_u_opacity
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

    // Calculate the distance of the pixel from the line in pixels.
    float dist = length(v_normal) * v_width2.s;

    // Calculate the antialiasing fade factor. This is either when fading in
    // the line in case of an offset line (v_width2.t) or when fading out
    // (v_width2.s)
    float blur2 = (blur + 1.0 / DEVICE_PIXEL_RATIO) * v_gamma_scale;
    float alpha = clamp(min(dist - (v_width2.t - blur2), v_width2.s - dist) / blur2, 0.0, 1.0);

    // For gradient lines, lineprogress is the ratio along the entire line,
    // scaled to [0, 2^15), and the gradient ramp is stored in a texture.
    vec4 color = texture(u_image, vec2(v_lineprogress, 0.5));

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const LINE_GRADIENT_ES: GlslEsSource = LINE_GRADIENT.es(&LINE_GRADIENT_DECLARATIONS);

pub(crate) const LINE_PATTERN: GlslSource = GlslSource {
    vertex: concat!(
        line_constants!(),
        r"

MLN_LOC(0) out vec2 v_normal;
MLN_LOC(1) out vec2 v_width2;
MLN_LOC(2) out float v_gamma_scale;
MLN_LOC(3) out float v_linesofar;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) out lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) out lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(6) flat out highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(7) flat out highp vec4 v_pattern_to;
#endif
#if !defined(HAS_UNIFORM_u_width)
MLN_LOC(8) out float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) out highp float v_tile_x;
#endif

void main() {
#ifndef HAS_UNIFORM_u_blur
    v_blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
#endif

#ifndef HAS_UNIFORM_u_opacity
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#ifndef HAS_UNIFORM_u_gapwidth
    mediump float gapwidth = unpack_mix_float(a_gapwidth, MLN_ELEM(drawableVector).gapwidth_t) / 2.0;
#else
    mediump float gapwidth = props.gapwidth / 2.0;
#endif

#ifndef HAS_UNIFORM_u_offset
    lowp float offset = unpack_mix_float(a_offset, MLN_ELEM(drawableVector).offset_t) * -1.0;
#else
    lowp float offset = props.offset * -1.0;
#endif

#ifndef HAS_UNIFORM_u_width
    mediump float width = unpack_mix_float(a_width, MLN_ELEM(drawableVector).width_t);
#else
    mediump float width = props.width;
#endif

#ifndef HAS_UNIFORM_u_pattern_from
    v_pattern_from = vec4(a_pattern_from);
#endif

#ifndef HAS_UNIFORM_u_pattern_to
    v_pattern_to = vec4(a_pattern_to);
#endif
#ifndef HAS_UNIFORM_u_width
    v_floorwidth = unpack_mix_float(a_width, MLN_ELEM(drawableVector).floorwidth_t);
#endif

    // the distance over which the line edge fades out.
    // Retina devices need a smaller distance to avoid aliasing.
    float ANTIALIASING = 1.0 / DEVICE_PIXEL_RATIO / 2.0;
    const float LINE_DISTANCE_SCALE = 2.0;

    vec4 data = vec4(a_data);
    vec2 a_extrude = data.xy - 128.0;
    vec2 pos_normal = vec2(a_pos_normal);
    vec2 pos = floor(pos_normal * 0.5);

    // x is 1 if it's a round cap, 0 otherwise
    // y is 1 if the normal points up, and -1 if it points down
    // We store these in the least significant bit of a_pos_normal
    mediump vec2 normal = pos_normal - 2.0 * pos;
    normal.y = normal.y * 2.0 - 1.0;
    v_normal = normal;

    float halfwidth = width / 2.0;

    float inset = gapwidth + (gapwidth > 0.0 ? ANTIALIASING : 0.0);
    float outset = gapwidth + halfwidth * (gapwidth > 0.0 ? 2.0 : 1.0) + (halfwidth == 0.0 ? 0.0 : ANTIALIASING);

    // Scale the extrusion vector down to a normal and then up by the line width
    // of this vertex.
    mediump vec2 dist = outset * a_extrude * LINE_NORMAL_SCALE;

    // Offset the line to the side: along the miter vector of a join, which
    // every vertex of the join shares, and the vertex's normal elsewhere.
    mediump vec2 offset2 = offset * vec2(a_offset_normal) * LINE_NORMAL_SCALE * normal.y;

    mediump float ratio = MLN_ELEM(drawableVector).ratio;
#ifdef PROJECTION_GLOBE
    float adjustedThickness = projectLineThickness(pos.y);
    vec4 projected_no_extrude = projectTile(pos + offset2 / ratio * adjustedThickness);
    vec2 extrudedPos = pos + (offset2 + dist) / ratio * adjustedThickness;
    gl_Position = projectTile(extrudedPos);
    v_tile_x = antimeridianClipX(extrudedPos);
    vec4 projected_extrude = gl_Position - projected_no_extrude;
#else
    vec4 projected_extrude = MLN_ELEM(drawableVector).matrix * vec4(dist / ratio, 0.0, 0.0);
    gl_Position = applyLayerDepth(MLN_ELEM(drawableVector).matrix * vec4(pos + offset2 / ratio, 0.0, 1.0) + projected_extrude);
#endif

    // calculate how much the perspective view squishes or stretches the extrude
    float extrude_length_without_perspective = length(dist);
    float extrude_length_with_perspective = length(projected_extrude.xy / gl_Position.w * paintParams.units_to_pixels);
    v_gamma_scale = extrude_length_without_perspective / extrude_length_with_perspective;

    v_width2 = vec2(outset, inset);
    v_linesofar = (floor(data.z / 4.0) + data.w * 64.0) * LINE_DISTANCE_SCALE;
}
",
    ),
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

MLN_LOC(0) in vec2 v_normal;
MLN_LOC(1) in vec2 v_width2;
MLN_LOC(2) in float v_gamma_scale;
MLN_LOC(3) in float v_linesofar;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(4) in lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) in lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(6) flat in highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(7) flat in highp vec4 v_pattern_to;
#endif
#if !defined(HAS_UNIFORM_u_width)
MLN_LOC(8) in float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) in highp float v_tile_x;
#endif

void main() {
#ifdef PROJECTION_GLOBE
    if (clippedAtAntimeridian(v_tile_x)) {
        discard;
    }
#endif

#ifdef HAS_UNIFORM_u_blur
    lowp float blur = props.blur;
#else
    lowp float blur = v_blur;
#endif

#ifdef HAS_UNIFORM_u_opacity
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

#ifdef HAS_UNIFORM_u_pattern_from
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = v_pattern_from;
#endif

#ifdef HAS_UNIFORM_u_pattern_to
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = v_pattern_to;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

    vec4 tile_scale = MLN_ELEM(tilePropsVector).scale;
    float pixelRatio = tile_scale.x;
    float tileZoomRatio = tile_scale.y;
    float fromScale = tile_scale.z;
    float toScale = tile_scale.w;

    vec2 display_size_a = vec2((pattern_br_a.x - pattern_tl_a.x) / pixelRatio, (pattern_br_a.y - pattern_tl_a.y) / pixelRatio);
    vec2 display_size_b = vec2((pattern_br_b.x - pattern_tl_b.x) / pixelRatio, (pattern_br_b.y - pattern_tl_b.y) / pixelRatio);

    vec2 pattern_size_a = vec2(display_size_a.x * fromScale / tileZoomRatio, display_size_a.y);
    vec2 pattern_size_b = vec2(display_size_b.x * toScale / tileZoomRatio, display_size_b.y);

#if defined(HAS_UNIFORM_u_width)
    float floorwidth = props.floorwidth;
#else
    float floorwidth = v_floorwidth;
#endif
    float aspect_a = display_size_a.y / floorwidth;
    float aspect_b = display_size_b.y / floorwidth;

    // Calculate the distance of the pixel from the line in pixels.
    float dist = length(v_normal) * v_width2.x;

    // Calculate the antialiasing fade factor. This is either when fading in
    // the line in case of an offset line (v_width2.y) or when fading out
    // (v_width2.x)
    float blur2 = (blur + 1.0 / DEVICE_PIXEL_RATIO) * v_gamma_scale;
    float alpha = clamp(min(dist - (v_width2.y - blur2), v_width2.x - dist) / blur2, 0.0, 1.0);

    float y = 0.5 * v_normal.y + 0.5;

    vec2 texel_size = 1.0 / MLN_ELEM(tilePropsVector).texsize;
    vec2 half_texel = 0.5 * texel_size;
    float fade = MLN_ELEM(tilePropsVector).fade;
    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color_a = vec4(0.0);
    if (fade < 1.0) {
        float x_a = mod(v_linesofar / pattern_size_a.x * aspect_a, 1.0);
        highp vec2 pos_a = atlas_pos((pattern_tl_a - 1.0) * texel_size, (pattern_br_a - pattern_tl_a + 2.0) * texel_size * vec2(x_a, y));
        pos_a = clamp(pos_a, (pattern_tl_a - 1.0) * texel_size + half_texel, (pattern_br_a + 1.0) * texel_size - half_texel);
        color_a = texture(u_image, pos_a);
    }
    vec4 color_b = vec4(0.0);
    if (fade > 0.0) {
        float x_b = mod(v_linesofar / pattern_size_b.x * aspect_b, 1.0);
        highp vec2 pos_b = atlas_pos((pattern_tl_b - 1.0) * texel_size, (pattern_br_b - pattern_tl_b + 2.0) * texel_size * vec2(x_b, y));
        pos_b = clamp(pos_b, (pattern_tl_b - 1.0) * texel_size + half_texel, (pattern_br_b + 1.0) * texel_size - half_texel);
        color_b = texture(u_image, pos_b);
    }

    vec4 color = mix(color_a, color_b, fade);

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const LINE_PATTERN_ES: GlslEsSource = LINE_PATTERN.es(&LINE_PATTERN_DECLARATIONS);

pub(crate) const LINE_SDF: GlslSource = GlslSource {
    vertex: concat!(
        line_constants!(),
        r"

MLN_LOC(0) out vec2 v_normal;
MLN_LOC(1) out vec2 v_width2;
MLN_LOC(2) out float v_gamma_scale;
MLN_LOC(3) out highp vec2 v_tex_a;
MLN_LOC(4) out highp vec2 v_tex_b;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(5) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(6) out lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(7) out lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_floorwidth)
MLN_LOC(8) out lowp float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) out highp float v_tile_x;
#endif

#if !defined(HAS_UNIFORM_u_dasharray)
MLN_LOC(10) flat out highp float v_dash_width;
#endif

void main() {
#ifndef HAS_UNIFORM_u_color
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#ifndef HAS_UNIFORM_u_blur
    v_blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
#endif

#ifndef HAS_UNIFORM_u_opacity
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#ifndef HAS_UNIFORM_u_floorwidth
    lowp float floorwidth = unpack_mix_float(a_floorwidth, MLN_ELEM(drawableVector).floorwidth_t);
    v_floorwidth = floorwidth;
#else
    lowp float floorwidth = props.floorwidth;
#endif

#ifndef HAS_UNIFORM_u_offset
    lowp float offset = unpack_mix_float(a_offset, MLN_ELEM(drawableVector).offset_t) * -1.0;
#else
    lowp float offset = props.offset * -1.0;
#endif

#ifndef HAS_UNIFORM_u_width
    mediump float width = unpack_mix_float(a_width, MLN_ELEM(drawableVector).width_t);
#else
    mediump float width = props.width;
#endif

#ifndef HAS_UNIFORM_u_gapwidth
    mediump float gapwidth = unpack_mix_float(a_gapwidth, MLN_ELEM(drawableVector).gapwidth_t) / 2.0;
#else
    mediump float gapwidth = props.gapwidth / 2.0;
#endif

    // the distance over which the line edge fades out.
    // Retina devices need a smaller distance to avoid aliasing.
    float ANTIALIASING = 1.0 / DEVICE_PIXEL_RATIO / 2.0;
    const float LINE_DISTANCE_SCALE = 2.0;

    vec4 data = vec4(a_data);
    vec2 a_extrude = data.xy - 128.0;
    float linesofar = (floor(data.z / 4.0) + data.w * 64.0) * LINE_DISTANCE_SCALE;
    vec2 pos_normal = vec2(a_pos_normal);
    vec2 pos = floor(pos_normal * 0.5);

    // x is 1 if it's a round cap, 0 otherwise
    // y is 1 if the normal points up, and -1 if it points down
    // We store these in the least significant bit of a_pos_normal
    mediump vec2 normal = pos_normal - 2.0 * pos;
    normal.y = normal.y * 2.0 - 1.0;
    v_normal = normal;

    float halfwidth = width / 2.0;

    float inset = gapwidth + (gapwidth > 0.0 ? ANTIALIASING : 0.0);
    float outset = gapwidth + halfwidth * (gapwidth > 0.0 ? 2.0 : 1.0) + (halfwidth == 0.0 ? 0.0 : ANTIALIASING);

    // Scale the extrusion vector down to a normal and then up by the line width
    // of this vertex.
    mediump vec2 dist = outset * a_extrude * LINE_NORMAL_SCALE;

    // Offset the line to the side: along the miter vector of a join, which
    // every vertex of the join shares, and the vertex's normal elsewhere.
    mediump vec2 offset2 = offset * vec2(a_offset_normal) * LINE_NORMAL_SCALE * normal.y;

    mediump float ratio = MLN_ELEM(drawableVector).ratio;
#ifdef PROJECTION_GLOBE
    float adjustedThickness = projectLineThickness(pos.y);
    vec4 projected_no_extrude = projectTile(pos + offset2 / ratio * adjustedThickness);
    vec2 extrudedPos = pos + (offset2 + dist) / ratio * adjustedThickness;
    gl_Position = projectTile(extrudedPos);
    v_tile_x = antimeridianClipX(extrudedPos);
    vec4 projected_extrude = gl_Position - projected_no_extrude;
#else
    vec4 projected_extrude = MLN_ELEM(drawableVector).matrix * vec4(dist / ratio, 0.0, 0.0);
    gl_Position = applyLayerDepth(MLN_ELEM(drawableVector).matrix * vec4(pos + offset2 / ratio, 0.0, 1.0) + projected_extrude);
#endif

    // calculate how much the perspective view squishes or stretches the extrude
    float extrude_length_without_perspective = length(dist);
    float extrude_length_with_perspective = length(projected_extrude.xy / gl_Position.w * paintParams.units_to_pixels);
    v_gamma_scale = extrude_length_without_perspective / extrude_length_with_perspective;

    v_width2 = vec2(outset, inset);

#ifdef HAS_UNIFORM_u_dasharray
    highp vec2 patternscale_a = MLN_ELEM(drawableVector).patternscale_a;
    highp vec2 patternscale_b = MLN_ELEM(drawableVector).patternscale_b;
    highp float tex_y_a = MLN_ELEM(drawableVector).tex_y_a;
    highp float tex_y_b = MLN_ELEM(drawableVector).tex_y_b;
#else
    // The dash attribute: the pattern's middle row, row span and length.
    highp float atlas_height = MLN_ELEM(drawableVector).atlas_height;
    highp vec2 patternscale_a = vec2(MLN_ELEM(drawableVector).patternscale_a.x / a_dasharray.z, -a_dasharray.y / 2.0 / atlas_height);
    highp vec2 patternscale_b = vec2(MLN_ELEM(drawableVector).patternscale_b.x / a_dasharray.z, patternscale_a.y);
    highp float tex_y_a = (a_dasharray.x + 0.5) / atlas_height;
    highp float tex_y_b = tex_y_a;
    v_dash_width = a_dasharray.z;
#endif
    v_tex_a = vec2(linesofar * patternscale_a.x / floorwidth, normal.y * patternscale_a.y + tex_y_a);
    v_tex_b = vec2(linesofar * patternscale_b.x / floorwidth, normal.y * patternscale_b.y + tex_y_b);
}
",
    ),
    fragment: r"

MLN_LOC(0) in vec2 v_normal;
MLN_LOC(1) in vec2 v_width2;
MLN_LOC(2) in float v_gamma_scale;
MLN_LOC(3) in highp vec2 v_tex_a;
MLN_LOC(4) in highp vec2 v_tex_b;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(5) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(6) in lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(7) in lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_floorwidth)
MLN_LOC(8) in lowp float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) in highp float v_tile_x;
#endif

#if !defined(HAS_UNIFORM_u_dasharray)
MLN_LOC(10) flat in highp float v_dash_width;
#endif

void main() {
#ifdef PROJECTION_GLOBE
    if (clippedAtAntimeridian(v_tile_x)) {
        discard;
    }
#endif

#ifdef HAS_UNIFORM_u_color
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif

#ifdef HAS_UNIFORM_u_blur
    lowp float blur = props.blur;
#else
    lowp float blur = v_blur;
#endif

#ifdef HAS_UNIFORM_u_opacity
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

#ifdef HAS_UNIFORM_u_floorwidth
    lowp float floorwidth = props.floorwidth;
#else
    lowp float floorwidth = v_floorwidth;
#endif

    // Calculate the distance of the pixel from the line in pixels.
    float dist = length(v_normal) * v_width2.x;

    // Calculate the antialiasing fade factor. This is either when fading in the
    // line in case of an offset line (`v_width2.y`) or when fading out (`v_width2.x`)
    float blur2 = (blur + 1.0 / DEVICE_PIXEL_RATIO) * v_gamma_scale;

    float sdfdist_a = texture(u_image, v_tex_a).a;
    float sdfdist_b = texture(u_image, v_tex_b).a;
    float sdfdist = mix(sdfdist_a, sdfdist_b, MLN_ELEM(tilePropsVector).mix);
#ifdef HAS_UNIFORM_u_dasharray
    highp float sdfgamma = MLN_ELEM(tilePropsVector).sdfgamma;
#else
    highp float sdfgamma = MLN_ELEM(tilePropsVector).sdfgamma / v_dash_width;
#endif
    float alpha = clamp(min(dist - (v_width2.y - blur2), v_width2.x - dist) / blur2, 0.0, 1.0) *
                  smoothstep(0.5 - sdfgamma / floorwidth, 0.5 + sdfgamma / floorwidth, sdfdist);

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const LINE_SDF_ES: GlslEsSource = LINE_SDF.es(&LINE_SDF_DECLARATIONS);

pub(crate) const LINE_GRADIENT_SDF: GlslSource = GlslSource {
    vertex: concat!(
        line_constants!(),
        r"

MLN_LOC(0) out vec2 v_normal;
MLN_LOC(1) out vec2 v_width2;
MLN_LOC(2) out float v_gamma_scale;
MLN_LOC(3) out highp vec2 v_tex_a;
MLN_LOC(4) out highp vec2 v_tex_b;
MLN_LOC(5) out highp float v_lineprogress;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(6) out lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(7) out lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_floorwidth)
MLN_LOC(8) out lowp float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) out highp float v_tile_x;
#endif

#if !defined(HAS_UNIFORM_u_dasharray)
MLN_LOC(10) flat out highp float v_dash_width;
#endif

void main() {
#ifndef HAS_UNIFORM_u_blur
    v_blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
#endif

#ifndef HAS_UNIFORM_u_opacity
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#ifndef HAS_UNIFORM_u_floorwidth
    lowp float floorwidth = unpack_mix_float(a_floorwidth, MLN_ELEM(drawableVector).floorwidth_t);
    v_floorwidth = floorwidth;
#else
    lowp float floorwidth = props.floorwidth;
#endif

#ifndef HAS_UNIFORM_u_offset
    mediump float offset = unpack_mix_float(a_offset, MLN_ELEM(drawableVector).offset_t) * -1.0;
#else
    lowp float offset = props.offset * -1.0;
#endif

#ifndef HAS_UNIFORM_u_width
    mediump float width = unpack_mix_float(a_width, MLN_ELEM(drawableVector).width_t);
#else
    mediump float width = props.width;
#endif

#ifndef HAS_UNIFORM_u_gapwidth
    mediump float gapwidth = unpack_mix_float(a_gapwidth, MLN_ELEM(drawableVector).gapwidth_t) / 2.0;
#else
    mediump float gapwidth = props.gapwidth / 2.0;
#endif

    // the distance over which the line edge fades out.
    // Retina devices need a smaller distance to avoid aliasing.
    float ANTIALIASING = 1.0 / DEVICE_PIXEL_RATIO / 2.0;
    const float LINE_DISTANCE_SCALE = 2.0;

    vec4 data = vec4(a_data);
    vec2 a_extrude = data.xy - 128.0;
    float linesofar = (floor(data.z / 4.0) + data.w * 64.0) * LINE_DISTANCE_SCALE;
    v_lineprogress = (floor(data.z / 4.0) + data.w * 64.0) * 2.0 / MAX_LINE_DISTANCE;
    vec2 pos_normal = vec2(a_pos_normal);
    vec2 pos = floor(pos_normal * 0.5);

    // x is 1 if it's a round cap, 0 otherwise
    // y is 1 if the normal points up, and -1 if it points down
    // We store these in the least significant bit of a_pos_normal
    mediump vec2 normal = pos_normal - 2.0 * pos;
    normal.y = normal.y * 2.0 - 1.0;
    v_normal = normal;

    float halfwidth = width / 2.0;

    float inset = gapwidth + (gapwidth > 0.0 ? ANTIALIASING : 0.0);
    float outset = gapwidth + halfwidth * (gapwidth > 0.0 ? 2.0 : 1.0) + (halfwidth == 0.0 ? 0.0 : ANTIALIASING);

    // Scale the extrusion vector down to a normal and then up by the line width
    // of this vertex.
    mediump vec2 dist = outset * a_extrude * LINE_NORMAL_SCALE;

    // Offset the line to the side: along the miter vector of a join, which
    // every vertex of the join shares, and the vertex's normal elsewhere.
    mediump vec2 offset2 = offset * vec2(a_offset_normal) * LINE_NORMAL_SCALE * normal.y;

    mediump float ratio = MLN_ELEM(drawableVector).ratio;
#ifdef PROJECTION_GLOBE
    float adjustedThickness = projectLineThickness(pos.y);
    vec4 projected_no_extrude = projectTile(pos + offset2 / ratio * adjustedThickness);
    vec2 extrudedPos = pos + (offset2 + dist) / ratio * adjustedThickness;
    gl_Position = projectTile(extrudedPos);
    v_tile_x = antimeridianClipX(extrudedPos);
    vec4 projected_extrude = gl_Position - projected_no_extrude;
#else
    vec4 projected_extrude = MLN_ELEM(drawableVector).matrix * vec4(dist / ratio, 0.0, 0.0);
    gl_Position = applyLayerDepth(MLN_ELEM(drawableVector).matrix * vec4(pos + offset2 / ratio, 0.0, 1.0) + projected_extrude);
#endif

    // calculate how much the perspective view squishes or stretches the extrude
    float extrude_length_without_perspective = length(dist);
    float extrude_length_with_perspective = length(projected_extrude.xy / gl_Position.w * paintParams.units_to_pixels);
    v_gamma_scale = extrude_length_without_perspective / extrude_length_with_perspective;

    v_width2 = vec2(outset, inset);

#ifdef HAS_UNIFORM_u_dasharray
    highp vec2 patternscale_a = MLN_ELEM(drawableVector).patternscale_a;
    highp vec2 patternscale_b = MLN_ELEM(drawableVector).patternscale_b;
    highp float tex_y_a = MLN_ELEM(drawableVector).tex_y_a;
    highp float tex_y_b = MLN_ELEM(drawableVector).tex_y_b;
#else
    // The dash attribute: the pattern's middle row, row span and length.
    highp float atlas_height = MLN_ELEM(drawableVector).atlas_height;
    highp vec2 patternscale_a = vec2(MLN_ELEM(drawableVector).patternscale_a.x / a_dasharray.z, -a_dasharray.y / 2.0 / atlas_height);
    highp vec2 patternscale_b = vec2(MLN_ELEM(drawableVector).patternscale_b.x / a_dasharray.z, patternscale_a.y);
    highp float tex_y_a = (a_dasharray.x + 0.5) / atlas_height;
    highp float tex_y_b = tex_y_a;
    v_dash_width = a_dasharray.z;
#endif
    v_tex_a = vec2(linesofar * patternscale_a.x / floorwidth, normal.y * patternscale_a.y + tex_y_a);
    v_tex_b = vec2(linesofar * patternscale_b.x / floorwidth, normal.y * patternscale_b.y + tex_y_b);
}
",
    ),
    fragment: r"

MLN_LOC(0) in vec2 v_normal;
MLN_LOC(1) in vec2 v_width2;
MLN_LOC(2) in float v_gamma_scale;
MLN_LOC(3) in highp vec2 v_tex_a;
MLN_LOC(4) in highp vec2 v_tex_b;
MLN_LOC(5) in highp float v_lineprogress;

#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(6) in lowp float v_blur;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(7) in lowp float v_opacity;
#endif

#if !defined(HAS_UNIFORM_u_floorwidth)
MLN_LOC(8) in lowp float v_floorwidth;
#endif

#ifdef PROJECTION_GLOBE
MLN_LOC(9) in highp float v_tile_x;
#endif

#if !defined(HAS_UNIFORM_u_dasharray)
MLN_LOC(10) flat in highp float v_dash_width;
#endif

void main() {
#ifdef PROJECTION_GLOBE
    if (clippedAtAntimeridian(v_tile_x)) {
        discard;
    }
#endif

#ifdef HAS_UNIFORM_u_blur
    lowp float blur = props.blur;
#else
    lowp float blur = v_blur;
#endif

#ifdef HAS_UNIFORM_u_opacity
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

#ifdef HAS_UNIFORM_u_floorwidth
    lowp float floorwidth = props.floorwidth;
#else
    lowp float floorwidth = v_floorwidth;
#endif

    // Calculate the distance of the pixel from the line in pixels.
    float dist = length(v_normal) * v_width2.x;

    // Calculate the antialiasing fade factor. This is either when fading in the
    // line in case of an offset line (`v_width2.y`) or when fading out (`v_width2.x`)
    float blur2 = (blur + 1.0 / DEVICE_PIXEL_RATIO) * v_gamma_scale;

    float sdfdist_a = texture(u_image_dash, v_tex_a).a;
    float sdfdist_b = texture(u_image_dash, v_tex_b).a;
    float sdfdist = mix(sdfdist_a, sdfdist_b, MLN_ELEM(tilePropsVector).mix);
#ifdef HAS_UNIFORM_u_dasharray
    highp float sdfgamma = MLN_ELEM(tilePropsVector).sdfgamma;
#else
    highp float sdfgamma = MLN_ELEM(tilePropsVector).sdfgamma / v_dash_width;
#endif
    float alpha = clamp(min(dist - (v_width2.y - blur2), v_width2.x - dist) / blur2, 0.0, 1.0) *
                  smoothstep(0.5 - sdfgamma / floorwidth, 0.5 + sdfgamma / floorwidth, sdfdist);

    // The gradient ramp is stored in a texture indexed by the ratio along the entire line.
    vec4 color = texture(u_image, vec2(v_lineprogress, 0.5));

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const LINE_GRADIENT_SDF_ES: GlslEsSource = LINE_GRADIENT_SDF.es(&LINE_GRADIENT_SDF_DECLARATIONS);
