//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the fills'
//! programs.

use mln_gfx::shaders::block::UniformBlock;
use mln_gfx::shaders::source::Precision::Low;
use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

use super::ubo::FillPatternTilePropsUBO;
use crate::layers::pattern::glsl::pattern_pos;

/// The precisions of the fills' values.
const FILL_DECLARATIONS: GlslEsDeclarations =
    GlslEsDeclarations { attributes: &[(Low, &["opacity"])], ..GlslEsDeclarations::DEFAULT };

/// The precisions of the pattern fills' values.
const FILL_PATTERN_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[(FillPatternTilePropsUBO::BLOCK, Low, &["sdf"])],
    attributes: &[(Low, &["opacity"])],
    ..GlslEsDeclarations::DEFAULT
};

/// `round_corner`, where a vertex of a fill with rounded corners is.
macro_rules! round_corner {
    () => {
        r"
// Where the vertex at `pos` is with the corners rounded `distance` tile units
// from them: `arc` is how it moves with the distance (`FillArcVertex`).
highp vec2 round_corner(highp vec2 pos, highp vec4 arc, highp float distance) {
    return pos + arc.xy / 16384.0 * clamp(distance, arc.w, arc.z);
}
"
    };
}

pub(crate) const FILL: GlslSource = GlslSource {
    vertex: concat!(
        round_corner!(),
        r"

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(0) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) out lowp float v_opacity;
#endif

void main() {
#if !defined(HAS_UNIFORM_u_color)
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#if defined(HAS_UNIFORM_u_arc)
    highp vec2 rounded_pos = vec2(a_pos);
#else
    highp vec2 rounded_pos = round_corner(vec2(a_pos), vec4(a_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    gl_Position = projectTile(rounded_pos, rounded_pos);
}
"
    ),
    fragment: r"

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(0) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) in lowp float v_opacity;
#endif

void main() {
#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif

#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

    fragColor = color * opacity;
}
",
};

pub(crate) const FILL_ES: GlslEsSource = FILL.es(&FILL_DECLARATIONS);

pub(crate) const FILL_OUTLINE: GlslSource = GlslSource {
    vertex: concat!(
        round_corner!(),
        r"

#if !defined(HAS_UNIFORM_u_outline_color)
MLN_LOC(0) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) out lowp float v_opacity;
#endif

MLN_LOC(2) out highp vec2 v_pos;

void main() {
#if !defined(HAS_UNIFORM_u_outline_color)
    v_color = unpack_mix_color(a_outline_color, MLN_ELEM(drawableVector).outline_color_t);
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#if defined(HAS_UNIFORM_u_arc)
    highp vec2 rounded_pos = vec2(a_pos);
#else
    highp vec2 rounded_pos = round_corner(vec2(a_pos), vec4(a_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    gl_Position = projectTile(rounded_pos, rounded_pos);

#ifdef MLN_GL
    v_pos = (gl_Position.xy / gl_Position.w + 1.0) / 2.0 * paintParams.world_size;
#else
    // From the top left, as gl_FragCoord is.
    v_pos = (vec2(1.0, -1.0) * gl_Position.xy / gl_Position.w + 1.0) / 2.0 * paintParams.world_size;
#endif
}
"
    ),
    fragment: r"

#if !defined(HAS_UNIFORM_u_outline_color)
MLN_LOC(0) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) in lowp float v_opacity;
#endif

MLN_LOC(2) in highp vec2 v_pos;

void main() {
#if defined(HAS_UNIFORM_u_outline_color)
    highp vec4 color = props.outline_color;
#else
    highp vec4 color = v_color;
#endif

#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

    float dist = length(v_pos - gl_FragCoord.xy);
    float alpha = 1.0 - smoothstep(0.0, 1.0, dist);
    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const FILL_OUTLINE_ES: GlslEsSource = FILL_OUTLINE.es(&FILL_DECLARATIONS);

pub(crate) const FILL_PATTERN: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        round_corner!(),
        r"

MLN_LOC(0) out vec2 v_pos_a;
MLN_LOC(1) out vec2 v_pos_b;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(2) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(3) flat out highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(4) flat out highp vec4 v_pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) out lowp float v_opacity;
#endif

void main() {
#if !defined(HAS_UNIFORM_u_color)
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#if defined(HAS_UNIFORM_u_pattern_from)
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = vec4(a_pattern_from);
    v_pattern_from = pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = vec4(a_pattern_to);
    v_pattern_to = pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

#if defined(HAS_UNIFORM_u_pattern_pixel_ratio)
    float pixel_ratio_a = MLN_ELEM(tilePropsVector).pixel_ratio_from;
    float pixel_ratio_b = MLN_ELEM(tilePropsVector).pixel_ratio_to;
#else
    float pixel_ratio_a = a_pattern_pixel_ratio.x;
    float pixel_ratio_b = a_pattern_pixel_ratio.x;
#endif
    float tileZoomRatio = MLN_ELEM(drawableVector).tile_ratio;
    float fromScale = props.from_scale;
    float toScale = props.to_scale;

    vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

#if defined(HAS_UNIFORM_u_arc)
    highp vec2 rounded_pos = vec2(a_pos);
#else
    highp vec2 rounded_pos = round_corner(vec2(a_pos), vec4(a_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    v_pos_a = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, fromScale * display_size_a, tileZoomRatio, rounded_pos);
    v_pos_b = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, toScale * display_size_b, tileZoomRatio, rounded_pos);

    gl_Position = projectTile(rounded_pos, rounded_pos);
}
",
    ),
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

MLN_LOC(0) in vec2 v_pos_a;
MLN_LOC(1) in vec2 v_pos_b;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(2) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(3) flat in highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(4) flat in highp vec4 v_pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(5) in lowp float v_opacity;
#endif

void main() {
#if defined(HAS_UNIFORM_u_pattern_from)
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = v_pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = v_pattern_to;
#endif

#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;
    vec2 texsize = MLN_ELEM(tilePropsVector).texsize;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (props.fade < 1.0) {
        vec2 imagecoord = mod(v_pos_a, 1.0);
        highp vec2 pos = atlas_pos(pattern_tl_a / texsize, (pattern_br_a - pattern_tl_a) / texsize * imagecoord);
        color1 = texture(u_image, pos);
    }
    vec4 color2 = vec4(0.0);
    if (props.fade > 0.0) {
        vec2 imagecoord_b = mod(v_pos_b, 1.0);
        highp vec2 pos2 = atlas_pos(pattern_tl_b / texsize, (pattern_br_b - pattern_tl_b) / texsize * imagecoord_b);
        color2 = texture(u_image, pos2);
    }

    if (MLN_ELEM(tilePropsVector).sdf > 0.5) {
        highp float sdf_edge = (256.0 - 64.0) / 256.0;
        highp float sdf_gamma_a = max(fwidth(color1.a) * 0.5, 1.0 / 255.0 / 16.0);
        highp float sdf_gamma_b = max(fwidth(color2.a) * 0.5, 1.0 / 255.0 / 16.0);
        float sdf_alpha_a = smoothstep(sdf_edge - sdf_gamma_a, sdf_edge + sdf_gamma_a, color1.a);
        float sdf_alpha_b = smoothstep(sdf_edge - sdf_gamma_b, sdf_edge + sdf_gamma_b, color2.a);
        fragColor = mix(color * sdf_alpha_a, color * sdf_alpha_b, props.fade) * opacity;
    } else {
        fragColor = mix(color1, color2, props.fade) * opacity;
    }
}
",
};

pub(crate) const FILL_PATTERN_ES: GlslEsSource = FILL_PATTERN.es(&FILL_PATTERN_DECLARATIONS);

pub(crate) const FILL_OUTLINE_PATTERN: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        round_corner!(),
        r"

MLN_LOC(0) out vec2 v_pos_a;
MLN_LOC(1) out vec2 v_pos_b;
MLN_LOC(2) out vec2 v_pos;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(3) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(4) flat out highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(5) flat out highp vec4 v_pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) out lowp float v_opacity;
#endif

void main() {
#if !defined(HAS_UNIFORM_u_color)
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#if defined(HAS_UNIFORM_u_pattern_from)
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = vec4(a_pattern_from);
    v_pattern_from = pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = vec4(a_pattern_to);
    v_pattern_to = pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

#if defined(HAS_UNIFORM_u_pattern_pixel_ratio)
    float pixel_ratio_a = MLN_ELEM(tilePropsVector).pixel_ratio_from;
    float pixel_ratio_b = MLN_ELEM(tilePropsVector).pixel_ratio_to;
#else
    float pixel_ratio_a = a_pattern_pixel_ratio.x;
    float pixel_ratio_b = a_pattern_pixel_ratio.x;
#endif
    float tileZoomRatio = MLN_ELEM(drawableVector).tile_ratio;
    float fromScale = props.from_scale;
    float toScale = props.to_scale;

    vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

#if defined(HAS_UNIFORM_u_arc)
    highp vec2 rounded_pos = vec2(a_pos);
#else
    highp vec2 rounded_pos = round_corner(vec2(a_pos), vec4(a_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    gl_Position = projectTile(rounded_pos, rounded_pos);

    v_pos_a = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, fromScale * display_size_a, tileZoomRatio, rounded_pos);
    v_pos_b = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, toScale * display_size_b, tileZoomRatio, rounded_pos);
#ifdef MLN_GL
    v_pos = (gl_Position.xy / gl_Position.w + 1.0) / 2.0 * paintParams.world_size;
#else
    // From the top left, as gl_FragCoord is.
    v_pos = (vec2(1.0, -1.0) * gl_Position.xy / gl_Position.w + 1.0) / 2.0 * paintParams.world_size;
#endif
}
",
    ),
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

MLN_LOC(0) in vec2 v_pos_a;
MLN_LOC(1) in vec2 v_pos_b;
MLN_LOC(2) in vec2 v_pos;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(3) in highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(4) flat in highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(5) flat in highp vec4 v_pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) in lowp float v_opacity;
#endif

void main() {
#if defined(HAS_UNIFORM_u_pattern_from)
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = v_pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = v_pattern_to;
#endif

#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = props.opacity;
#else
    lowp float opacity = v_opacity;
#endif

#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;
    vec2 texsize = MLN_ELEM(tilePropsVector).texsize;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (props.fade < 1.0) {
        vec2 imagecoord = mod(v_pos_a, 1.0);
        highp vec2 pos = atlas_pos(pattern_tl_a / texsize, (pattern_br_a - pattern_tl_a) / texsize * imagecoord);
        color1 = texture(u_image, pos);
    }
    vec4 color2 = vec4(0.0);
    if (props.fade > 0.0) {
        vec2 imagecoord_b = mod(v_pos_b, 1.0);
        highp vec2 pos2 = atlas_pos(pattern_tl_b / texsize, (pattern_br_b - pattern_tl_b) / texsize * imagecoord_b);
        color2 = texture(u_image, pos2);
    }

    float dist = length(v_pos - gl_FragCoord.xy);
    float alpha = 1.0 - smoothstep(0.0, 1.0, dist);

    if (MLN_ELEM(tilePropsVector).sdf > 0.5) {
        highp float sdf_edge = (256.0 - 64.0) / 256.0;
        highp float sdf_gamma_a = max(fwidth(color1.a) * 0.5, 1.0 / 255.0 / 16.0);
        highp float sdf_gamma_b = max(fwidth(color2.a) * 0.5, 1.0 / 255.0 / 16.0);
        float sdf_alpha_a = smoothstep(sdf_edge - sdf_gamma_a, sdf_edge + sdf_gamma_a, color1.a);
        float sdf_alpha_b = smoothstep(sdf_edge - sdf_gamma_b, sdf_edge + sdf_gamma_b, color2.a);
        fragColor = mix(color * sdf_alpha_a, color * sdf_alpha_b, props.fade) * alpha * opacity;
    } else {
        fragColor = mix(color1, color2, props.fade) * alpha * opacity;
    }
}
",
};

pub(crate) const FILL_OUTLINE_PATTERN_ES: GlslEsSource = FILL_OUTLINE_PATTERN.es(&FILL_PATTERN_DECLARATIONS);

/// `outline_corner`, the corner of an instanced outline's quad, in OpenGL's
/// clip space.
macro_rules! outline_corner {
    () => {
        r"
// The width of the outline in pixels.
const float LINE_WIDTH = 2.0;

// A corner of the quad that draws the segment from `start` to `end`, of clip
// space, as a wide line covers it: LINE_WIDTH pixels across its minor axis
// (vertically when it runs more across the screen than up it), from one end
// to the other, with the attributes of its end as a wide line's fragments get
// them: `pos`, the end in pixels from the bottom left, and `t`, how far along
// the segment that is, from 0 at its start to 1 at its end.
vec4 outline_corner(highp vec4 start, highp vec4 end, vec2 corner, out highp vec2 pos, out highp float t) {
    pos = vec2(0.0);
    t = 0.0;
    // The part of the segment in front of the camera, which the GPU clips
    // further: its ends have to be on screen to widen it.
    highp float near_w = max(start.w, end.w) * 1e-4;
    if (start.w <= near_w && end.w <= near_w) {
        return vec4(0.0);
    }
    highp vec4 a = start;
    highp vec4 b = end;
    highp float ta = 0.0;
    highp float tb = 1.0;
    if (a.w < near_w) {
        ta = (a.w - near_w) / (a.w - b.w);
        a = mix(start, end, ta);
    }
    if (b.w < near_w) {
        tb = (start.w - near_w) / (start.w - b.w);
        b = mix(start, end, tb);
    }

    highp vec2 world = paintParams.world_size;
    highp vec2 sa = (a.xy / a.w + 1.0) / 2.0 * world;
    highp vec2 sb = (b.xy / b.w + 1.0) / 2.0 * world;
    highp vec2 d = sb - sa;
    if (d == vec2(0.0)) {
        return vec4(0.0);
    }
    highp vec2 across = abs(d.x) >= abs(d.y) ? vec2(0.0, 1.0) : vec2(1.0, 0.0);
    highp vec2 offset = across * (corner.y - 0.5) * LINE_WIDTH;

    bool at_end = corner.x != 0.0;
    highp vec4 clip = at_end ? b : a;
    pos = at_end ? sb : sa;
    t = at_end ? tb : ta;
    return clip + vec4(offset * 2.0 / world * clip.w, 0.0, 0.0);
}
"
    };
}

pub(crate) const FILL_OUTLINE_INSTANCED: GlslSource = GlslSource {
    vertex: concat!(
        r"

#if !defined(HAS_UNIFORM_u_outline_color)
MLN_LOC(0) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) out lowp float v_opacity;
#endif

MLN_LOC(2) out highp vec2 v_pos;
",
        outline_corner!(),
        round_corner!(),
        r"
void main() {
#if !defined(HAS_UNIFORM_u_outline_color)
    v_color = unpack_mix_color(a_outline_color, MLN_ELEM(drawableVector).outline_color_t);
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#if defined(HAS_UNIFORM_u_outline_pos_arc)
    highp vec2 start = vec2(a_outline_pos);
#else
    highp vec2 start = round_corner(vec2(a_outline_pos), vec4(a_outline_pos_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
#if defined(HAS_UNIFORM_u_outline_end_arc)
    highp vec2 end = vec2(a_outline_end);
#else
    highp vec2 end = round_corner(vec2(a_outline_end), vec4(a_outline_end_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    highp vec2 pos;
    highp float t;
    gl_Position = outline_corner(projectTile(start, start), projectTile(end, end), vec2(a_pos), pos, t);

#ifdef MLN_GL
    v_pos = pos;
#else
    // From the top left, as gl_FragCoord is.
    v_pos = vec2(pos.x, paintParams.world_size.y - pos.y);
#endif
}
"
    ),
    fragment: FILL_OUTLINE.fragment,
};

pub(crate) const FILL_OUTLINE_INSTANCED_ES: GlslEsSource = FILL_OUTLINE_INSTANCED.es(&FILL_DECLARATIONS);

pub(crate) const FILL_OUTLINE_PATTERN_INSTANCED: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        r"

MLN_LOC(0) out vec2 v_pos_a;
MLN_LOC(1) out vec2 v_pos_b;
MLN_LOC(2) out vec2 v_pos;

#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(3) out highp vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_pattern_from)
MLN_LOC(4) flat out highp vec4 v_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
MLN_LOC(5) flat out highp vec4 v_pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) out lowp float v_opacity;
#endif
",
        outline_corner!(),
        round_corner!(),
        r"
void main() {
#if !defined(HAS_UNIFORM_u_color)
    v_color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
#endif

#if defined(HAS_UNIFORM_u_pattern_from)
    highp vec4 pattern_from = MLN_ELEM(tilePropsVector).pattern_from;
#else
    highp vec4 pattern_from = vec4(a_pattern_from);
    v_pattern_from = pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    highp vec4 pattern_to = MLN_ELEM(tilePropsVector).pattern_to;
#else
    highp vec4 pattern_to = vec4(a_pattern_to);
    v_pattern_to = pattern_to;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    v_opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
#endif

#if defined(HAS_UNIFORM_u_pattern_pixel_ratio)
    float pixel_ratio_a = MLN_ELEM(tilePropsVector).pixel_ratio_from;
    float pixel_ratio_b = MLN_ELEM(tilePropsVector).pixel_ratio_to;
#else
    float pixel_ratio_a = a_pattern_pixel_ratio.x;
    float pixel_ratio_b = a_pattern_pixel_ratio.x;
#endif
    vec2 display_size_a = (pattern_from.zw - pattern_from.xy) / pixel_ratio_a;
    vec2 display_size_b = (pattern_to.zw - pattern_to.xy) / pixel_ratio_b;

#if defined(HAS_UNIFORM_u_outline_pos_arc)
    highp vec2 start = vec2(a_outline_pos);
#else
    highp vec2 start = round_corner(vec2(a_outline_pos), vec4(a_outline_pos_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
#if defined(HAS_UNIFORM_u_outline_end_arc)
    highp vec2 end = vec2(a_outline_end);
#else
    highp vec2 end = round_corner(vec2(a_outline_end), vec4(a_outline_end_arc), MLN_ELEM(drawableVector).corner_distance);
#endif
    highp vec2 pos;
    highp float t;
    gl_Position = outline_corner(projectTile(start, start), projectTile(end, end), vec2(a_pos), pos, t);

    vec2 position = mix(start, end, t);
    v_pos_a = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, props.from_scale * display_size_a, MLN_ELEM(drawableVector).tile_ratio, position);
    v_pos_b = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper, MLN_ELEM(drawableVector).pixel_coord_lower, props.to_scale * display_size_b, MLN_ELEM(drawableVector).tile_ratio, position);
#ifdef MLN_GL
    v_pos = pos;
#else
    // From the top left, as gl_FragCoord is.
    v_pos = vec2(pos.x, paintParams.world_size.y - pos.y);
#endif
}
"
    ),
    fragment: FILL_OUTLINE_PATTERN.fragment,
};

pub(crate) const FILL_OUTLINE_PATTERN_INSTANCED_ES: GlslEsSource =
    FILL_OUTLINE_PATTERN_INSTANCED.es(&FILL_PATTERN_DECLARATIONS);

/// The outlines of the instanced outlines as quads without vertex
/// inputs. A vertex reads its segment's ends and paint values from storage
/// buffers, by its index. (Vulkan and D3D12 only; GL ES vertex stages read no
/// storage buffers.)
pub(crate) const FILL_OUTLINE_PULLED: GlslSource = GlslSource {
    vertex: concat!(
        r"

#if !defined(HAS_UNIFORM_u_outline_color)
MLN_LOC(0) out vec4 v_color;
#endif

#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(1) out float v_opacity;
#endif

MLN_LOC(2) out vec2 v_pos;

vec2 tile_position(const uint word) {
    return vec2(int(word << 16u) >> 16, int(word) >> 16);
}
",
        outline_corner!(),
        r"
void main() {
    const FillOutlineDrawableUBO drawable = MLN_ELEM(drawableVector);

    // Four vertices a segment, in the order of the instanced quad's corners. The draw's
    // first segment is its instance index (`RenderStaticData::pulled_quads_segments`).
    const uint segment = uint(gl_InstanceIndex) + uint(gl_VertexIndex) / 4u;
    const uint quad_corner = uint(gl_VertexIndex) % 4u;

    // The segment's paint values are its start's.
    const uint paint_layout = drawable.paint_layout;
    const uint paint = segment * (paint_layout & 0xffu);
#if !defined(HAS_UNIFORM_u_outline_color)
    const uint color_at = paint + ((paint_layout >> 8u) & 0xffu);
    const vec4 outline_color = vec4(outlinePaint.words[color_at], outlinePaint.words[color_at + 1u],
                                    outlinePaint.words[color_at + 2u], outlinePaint.words[color_at + 3u]);
    v_color = unpack_mix_color(outline_color, drawable.outline_color_t);
#endif

#if !defined(HAS_UNIFORM_u_opacity)
    const uint opacity_at = paint + ((paint_layout >> 16u) & 0xffu);
    const vec2 opacity = vec2(outlinePaint.words[opacity_at], outlinePaint.words[opacity_at + 1u]);
    v_opacity = unpack_mix_float(opacity, drawable.opacity_t);
#endif

    // The fill's vertices and the ends of the outline segments that start at
    // them, a word each: x and y in its halves.
    const vec2 start = tile_position(outlineVertices.words[segment]);
    const vec2 end = tile_position(outlineEnds.words[segment]);
    const vec2 corner = vec2(float(quad_corner >> 1u), float(quad_corner & 1u));
    vec2 pos;
    float t;
    gl_Position = outline_corner(projectTile(start, start), projectTile(end, end), corner, pos, t);

    // From the top left, as gl_FragCoord is.
    v_pos = vec2(pos.x, paintParams.world_size.y - pos.y);
}
"
    ),
    fragment: FILL_OUTLINE.fragment,
};
