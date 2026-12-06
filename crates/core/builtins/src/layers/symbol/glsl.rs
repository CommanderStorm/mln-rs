//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the symbols'
//! programs.

use mln_engine::draw::ground::glsl::ground_visibility;
use mln_gfx::shaders::source::Precision::Low;
use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

/// The precisions of the icons' values.
const SYMBOL_ICON_DECLARATIONS: GlslEsDeclarations =
    GlslEsDeclarations { members: &[], attributes: &[(Low, &["opacity"])], highp_samplers: &["ground_depth"] };

/// The precisions of the text's values.
const SYMBOL_SDF_DECLARATIONS: GlslEsDeclarations = GlslEsDeclarations {
    members: &[],
    attributes: &[(Low, &["halo_blur", "halo_width", "opacity"])],
    highp_samplers: &["ground_depth"],
};

/// `unpack_opacity`, a symbol's fade opacity from its packed attribute.
macro_rules! unpack_opacity {
    () => {
        r"
vec2 unpack_opacity(const float packedOpacity) {
    int intOpacity = int(packedOpacity) / 2;
    return vec2(float(intOpacity) / 127.0, mod(packedOpacity, 2.0));
}
"
    };
}

pub(crate) const SYMBOL_ICON: GlslSource = GlslSource {
    vertex: concat!(
        unpack_opacity!(),
        ground_visibility!(),
        r"

MLN_LOC(0) out highp vec2 v_tex;
// The fade opacity, times the opacity when it's per vertex.
MLN_LOC(1) out float v_fade_opacity;

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(2) flat out highp vec2 v_tex_origin;

void main() {
    vec4 pos_offset = vec4(a_pos_offset);
    vec2 translation = MLN_ELEM(drawableVector).translation;

    // How much of the symbol the ground in front of its anchor leaves.
#ifdef TERRAIN
    highp float ground_visible = ground_visibility(
        projectTileWithElevation(pos_offset.xy + translation, a_height_offset),
        paintParams.world_size.y / paintParams.pixel_ratio);
#else
    highp float ground_visible = 1.0;
#endif
    vec2 raw_fade_opacity = unpack_opacity(a_fade_opacity);
    float fade_change = raw_fade_opacity[1] > 0.5 ? paintParams.symbol_fade_change : -paintParams.symbol_fade_change;
    float fade_opacity = max(0.0, min(ground_visible, raw_fade_opacity[0] + fade_change));
#if defined(HAS_UNIFORM_u_opacity)
    float visibility = fade_opacity;
#else
    float visibility = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t) * fade_opacity;
#endif
    // A quad that draws nothing goes to one point off screen, so it's never
    // rasterized. All four vertices of a quad share its fade and opacity.
    if (visibility == 0.0) {
        gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
        return;
    }

    vec2 a_pos = pos_offset.xy;
    vec2 a_offset = pos_offset.zw;

    vec4 data = vec4(a_data);
    vec2 a_tex = data.xy;
    vec2 a_size = data.zw;

    float a_size_min = floor(a_size[0] * 0.5);
    vec4 pixeloffset = vec4(a_pixeloffset);
    vec2 a_pxoffset = pixeloffset.xy;
    vec2 a_minFontScale = pixeloffset.zw / 256.0;

    highp float segment_angle = -a_projected_pos[2];

    int is_size_zoom_constant = MLN_ELEM(drawableVector).is_size_zoom_constant;
    int is_size_feature_constant = MLN_ELEM(drawableVector).is_size_feature_constant;
    float size;
    if (is_size_zoom_constant == 0 && is_size_feature_constant == 0) {
        size = mix(a_size_min, a_size[1], MLN_ELEM(drawableVector).size_t) / 128.0;
    } else if (is_size_zoom_constant != 0 && is_size_feature_constant == 0) {
        size = a_size_min / 128.0;
    } else {
        size = MLN_ELEM(drawableVector).size;
    }

    int pitch_with_map = MLN_ELEM(drawableVector).pitch_with_map;
    vec2 translated_a_pos = a_pos + translation;
    vec4 projectedPoint = projectTileWithElevation(translated_a_pos, a_height_offset);
    if (pitch_with_map == 0) {
        // A screen-aligned label puts its clip Z at 0 and W at 1 after dividing
        // by the anchor's W, bypassing GPU near/far clipping. Drop anchors at
        // or behind the camera (negative W would invert them into the sky), and
        // anchors past the horizon: on the globe, sea-level anchors past the
        // horizon plane (raised labels are left to placement's line-of-sight
        // test); on a flat map, anchors past the far plane once the horizon is
        // in view.
#ifdef PROJECTION_GLOBE
        bool past_horizon = a_height_offset <= 0.0 && projectedPoint.z > projectedPoint.w;
#else
        bool past_horizon = paintParams.shows_horizon != 0 && projectedPoint.z > projectedPoint.w;
#endif
        if (projectedPoint.w <= 0.0 || past_horizon) {
            gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
            return;
        }
    }
    highp float camera_to_anchor_distance = projectedPoint.w;
    // See comments in symbol_sdf.vertex
    highp float distance_ratio = pitch_with_map != 0 ?
        camera_to_anchor_distance / paintParams.camera_to_center_distance :
        paintParams.camera_to_center_distance / camera_to_anchor_distance;
    highp float perspective_ratio = clamp(
            0.5 + 0.5 * distance_ratio,
            0.0, // Prevents oversized near-field symbols in pitched/overzoomed tiles
            4.0);

    if (MLN_ELEM(drawableVector).is_offset == 0) {
        size *= perspective_ratio;
    }

    float fontScale = MLN_ELEM(drawableVector).is_text_prop != 0 ? size / 24.0 : size;

    highp float symbol_rotation = 0.0;
    if (MLN_ELEM(drawableVector).rotate_symbol != 0) {
        // See comments in symbol_sdf.vertex
        vec4 offsetProjectedPoint = projectTileWithElevation(translated_a_pos + vec2(1.0, 0.0), a_height_offset);

        vec2 a = projectedPoint.xy / projectedPoint.w;
        vec2 b = offsetProjectedPoint.xy / offsetProjectedPoint.w;
        symbol_rotation = atan((b.y - a.y) / paintParams.aspect_ratio, b.x - a.x);
    }

    highp float angle_sin = sin(segment_angle + symbol_rotation);
    highp float angle_cos = cos(segment_angle + symbol_rotation);
    mat2 rotation_matrix = mat2(angle_cos, -1.0 * angle_sin, angle_sin, angle_cos);

    vec2 projected_pos_xy = a_projected_pos.xy;
    int is_along_line = MLN_ELEM(drawableVector).is_along_line;
    vec4 projected_pos;
    if (is_along_line != 0 || MLN_ELEM(drawableVector).is_variable_anchor != 0) {
        // A glyph along a line stands at its own height, which the label's
        // layout gives it; a label at a variable anchor at its anchor's.
        float height = is_along_line != 0 ? a_projected_pos.w : a_height_offset;
        projected_pos = vec4(projected_pos_xy, height, 1.0);
    } else if (pitch_with_map != 0) {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * vec4(projected_pos_xy + translation, a_height_offset, 1.0);
    } else {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * projectTileWithElevation(projected_pos_xy + translation, a_height_offset);
    }
    float z = float(pitch_with_map) * projected_pos.z / projected_pos.w;

    float projectionScaling = 1.0;
#ifdef PROJECTION_GLOBE
    if (pitch_with_map != 0) {
        float anchor_pos_tile_y = (MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w, z, 1.0)).y;
        projectionScaling = mix(projectionScaling, 1.0 / circumferenceRatioAtTileY(anchor_pos_tile_y) * MLN_ELEM(drawableVector).pitched_scale, MLN_PROJECTION.projection_transition);
    }
#endif
    vec2 posOffset = a_offset * max(a_minFontScale, fontScale) / 32.0 + a_pxoffset / 16.0;
    gl_Position = MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w + rotation_matrix * posOffset * projectionScaling, z, 1.0);
    if (pitch_with_map != 0) {
        gl_Position = projectTileWithElevation(gl_Position.xy, gl_Position.z);
    }
    gl_Position = applyLayerDepth(gl_Position);

    vec2 tex_origin = vec2(a_tex_origin);
    vec2 texsize = MLN_ELEM(drawableVector).texsize;
    v_tex = (a_tex - tex_origin) / texsize;
    v_tex_origin = tex_origin / texsize;

    v_fade_opacity = visibility;
}
"
    ),
    fragment: r"

MLN_LOC(0) in highp vec2 v_tex;
MLN_LOC(1) in float v_fade_opacity;

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(2) flat in highp vec2 v_tex_origin;

void main() {
#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = (MLN_ELEM(drawableVector).is_text_prop != 0 ? props.text_opacity : props.icon_opacity) * v_fade_opacity;
#else
    lowp float opacity = v_fade_opacity; // fade_opacity is baked in for this case
#endif

    fragColor = texture(u_texture, atlas_pos(v_tex_origin, v_tex)) * opacity;
}
",
};

pub(crate) const SYMBOL_ICON_ES: GlslEsSource = SYMBOL_ICON.es(&SYMBOL_ICON_DECLARATIONS);

pub(crate) const SYMBOL_SDF: GlslSource = GlslSource {
    vertex: concat!(
        unpack_opacity!(),
        ground_visibility!(),
        r"

#define SDF_PX 8.0

MLN_LOC(0) out highp vec2 v_tex;
// The fade opacity, times the opacity when it's per vertex.
MLN_LOC(1) out float v_fade_opacity;
// A glyph's edge's gamma, scaled by clip w, and the inner edge of its halo:
// the same over a quad but for the clip w, which interpolates linearly.
MLN_LOC(2) out float v_gamma_scaled;
MLN_LOC(3) out float v_halo_edge;
// Whether the quad is a halo's: the first instance's, where the draw draws
// halos, and the fill's otherwise.
MLN_LOC(7) flat out lowp int v_is_halo;

#if !defined(HAS_UNIFORM_u_fill_color)
MLN_LOC(4) out highp vec4 v_fill_color;
#endif

#if !defined(HAS_UNIFORM_u_halo_color)
MLN_LOC(5) out highp vec4 v_halo_color;
#endif

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(9) flat out highp vec2 v_tex_origin;

void main() {
    vec4 pos_offset = vec4(a_pos_offset);
    vec2 translation = MLN_ELEM(drawableVector).translation;

    // How much of the symbol the ground in front of its anchor leaves.
#ifdef TERRAIN
    highp float ground_visible = ground_visibility(
        projectTileWithElevation(pos_offset.xy + translation, a_height_offset),
        paintParams.world_size.y / paintParams.pixel_ratio);
#else
    highp float ground_visible = 1.0;
#endif
    vec2 raw_fade_opacity = unpack_opacity(a_fade_opacity);
    float fade_change = raw_fade_opacity[1] > 0.5 ? paintParams.symbol_fade_change : -paintParams.symbol_fade_change;
    float fade_opacity = max(0.0, min(ground_visible, raw_fade_opacity[0] + fade_change));
#if defined(HAS_UNIFORM_u_opacity)
    float visibility = fade_opacity;
#else
    lowp float opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
    float visibility = min(fade_opacity, opacity);
#endif
    // A quad that draws nothing goes to one point off screen, so it's never
    // rasterized. All four vertices of a quad share its fade and opacity.
    if (visibility == 0.0) {
        gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
        return;
    }

    vec2 a_pos = pos_offset.xy;
    vec2 a_offset = pos_offset.zw;

    vec4 data = vec4(a_data);
    vec2 a_tex = data.xy;
    vec2 a_size = data.zw;

    float a_size_min = floor(a_size[0] * 0.5);
    vec2 a_pxoffset = vec2(a_pixeloffset.xy);
    highp float segment_angle = -a_projected_pos[2];

    int is_size_zoom_constant = MLN_ELEM(drawableVector).is_size_zoom_constant;
    int is_size_feature_constant = MLN_ELEM(drawableVector).is_size_feature_constant;
    float size;
    if (is_size_zoom_constant == 0 && is_size_feature_constant == 0) {
        size = mix(a_size_min, a_size[1], MLN_ELEM(drawableVector).size_t) / 128.0;
    } else if (is_size_zoom_constant != 0 && is_size_feature_constant == 0) {
        size = a_size_min / 128.0;
    } else {
        size = MLN_ELEM(drawableVector).size;
    }

    int pitch_with_map = MLN_ELEM(drawableVector).pitch_with_map;
    vec2 translated_a_pos = a_pos + translation;
    vec4 projectedPoint = projectTileWithElevation(translated_a_pos, a_height_offset);
    if (pitch_with_map == 0) {
        // A screen-aligned label puts its clip Z at 0 and W at 1 after dividing
        // by the anchor's W, bypassing GPU near/far clipping. Drop anchors at
        // or behind the camera (negative W would invert them into the sky), and
        // anchors past the horizon: on the globe, sea-level anchors past the
        // horizon plane (raised labels are left to placement's line-of-sight
        // test); on a flat map, anchors past the far plane once the horizon is
        // in view.
#ifdef PROJECTION_GLOBE
        bool past_horizon = a_height_offset <= 0.0 && projectedPoint.z > projectedPoint.w;
#else
        bool past_horizon = paintParams.shows_horizon != 0 && projectedPoint.z > projectedPoint.w;
#endif
        if (projectedPoint.w <= 0.0 || past_horizon) {
            gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
            return;
        }
    }
    highp float camera_to_anchor_distance = projectedPoint.w;
    // If the label is pitched with the map, layout is done in pitched space,
    // which makes labels in the distance smaller relative to viewport space.
    // We counteract part of that effect by multiplying by the perspective ratio.
    // If the label isn't pitched with the map, we do layout in viewport space,
    // which makes labels in the distance larger relative to the features around
    // them. We counteract part of that effect by dividing by the perspective ratio.
    highp float distance_ratio = pitch_with_map != 0 ?
        camera_to_anchor_distance / paintParams.camera_to_center_distance :
        paintParams.camera_to_center_distance / camera_to_anchor_distance;
    highp float perspective_ratio = clamp(
            0.5 + 0.5 * distance_ratio,
            0.0, // Prevents oversized near-field symbols in pitched/overzoomed tiles
            4.0);

    if (MLN_ELEM(drawableVector).is_offset == 0) {
        size *= perspective_ratio;
    }

    int is_text_prop = MLN_ELEM(drawableVector).is_text_prop;
    float fontScale = is_text_prop != 0 ? size / 24.0 : size;

    highp float symbol_rotation = 0.0;
    if (MLN_ELEM(drawableVector).rotate_symbol != 0) {
        // Point labels with 'rotation-alignment: map' are horizontal with respect to tile units
        // To figure out that angle in projected space, we draw a short horizontal line in tile
        // space, project it, and measure its angle in projected space.
        vec4 offsetProjectedPoint = projectTileWithElevation(translated_a_pos + vec2(1.0, 0.0), a_height_offset);

        vec2 a = projectedPoint.xy / projectedPoint.w;
        vec2 b = offsetProjectedPoint.xy / offsetProjectedPoint.w;
        symbol_rotation = atan((b.y - a.y) / paintParams.aspect_ratio, b.x - a.x);
    }

    highp float angle_sin = sin(segment_angle + symbol_rotation);
    highp float angle_cos = cos(segment_angle + symbol_rotation);
    mat2 rotation_matrix = mat2(angle_cos, -1.0 * angle_sin, angle_sin, angle_cos);

    vec2 projected_pos_xy = a_projected_pos.xy;
    int is_along_line = MLN_ELEM(drawableVector).is_along_line;
    vec4 projected_pos;
    if (is_along_line != 0 || MLN_ELEM(drawableVector).is_variable_anchor != 0) {
        // A glyph along a line stands at its own height, which the label's
        // layout gives it; a label at a variable anchor at its anchor's.
        float height = is_along_line != 0 ? a_projected_pos.w : a_height_offset;
        projected_pos = vec4(projected_pos_xy, height, 1.0);
    } else if (pitch_with_map != 0) {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * vec4(projected_pos_xy + translation, a_height_offset, 1.0);
    } else {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * projectTileWithElevation(projected_pos_xy + translation, a_height_offset);
    }
    float z = float(pitch_with_map) * projected_pos.z / projected_pos.w;

    float projectionScaling = 1.0;
#ifdef PROJECTION_GLOBE
    if (pitch_with_map != 0) {
        float anchor_pos_tile_y = (MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w, z, 1.0)).y;
        projectionScaling = mix(projectionScaling, 1.0 / circumferenceRatioAtTileY(anchor_pos_tile_y) * MLN_ELEM(drawableVector).pitched_scale, MLN_PROJECTION.projection_transition);
    }
#endif
    vec2 pos_rot = a_offset / 32.0 * fontScale + a_pxoffset;
    gl_Position = MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w + rotation_matrix * pos_rot * projectionScaling, z, 1.0);
    if (pitch_with_map != 0) {
        gl_Position = projectTileWithElevation(gl_Position.xy, gl_Position.z);
    }
    gl_Position = applyLayerDepth(gl_Position);

    vec2 tex_origin = vec2(a_tex_origin);
    vec2 texsize = MLN_ELEM(drawableVector).texsize;
    v_tex = (a_tex - tex_origin) / texsize;
    v_tex_origin = tex_origin / texsize;
#if defined(HAS_UNIFORM_u_opacity)
    v_fade_opacity = fade_opacity;
#else
    v_fade_opacity = fade_opacity * opacity;
#endif

#if defined(HAS_UNIFORM_u_halo_width)
    lowp float halo_width = is_text_prop != 0 ? props.text_halo_width : props.icon_halo_width;
#else
    lowp float halo_width = unpack_mix_float(a_halo_width, MLN_ELEM(drawableVector).halo_width_t);
#endif
#if defined(HAS_UNIFORM_u_halo_blur)
    lowp float halo_blur = is_text_prop != 0 ? props.text_halo_blur : props.icon_halo_blur;
#else
    lowp float halo_blur = unpack_mix_float(a_halo_blur, MLN_ELEM(drawableVector).halo_blur_t);
#endif
    float EDGE_GAMMA = 0.105 / DEVICE_PIXEL_RATIO;
#ifdef MLN_GL
    uint instance = uint(gl_InstanceID);
#else
    uint instance = uint(gl_InstanceIndex);
#endif
    v_is_halo = MLN_ELEM(drawableVector).draws_halo != 0 && instance == 0u ? 1 : 0;
    float haloBlurGamma = v_is_halo != 0 ? halo_blur * 1.19 / SDF_PX : 0.0;
    v_gamma_scaled = (haloBlurGamma + EDGE_GAMMA) / (fontScale * MLN_ELEM(drawableVector).gamma_scale) * gl_Position.w;
    v_halo_edge = (6.0 - halo_width / fontScale) / SDF_PX;

#if !defined(HAS_UNIFORM_u_fill_color)
    v_fill_color = unpack_mix_color(a_fill_color, MLN_ELEM(drawableVector).fill_color_t);
#endif
#if !defined(HAS_UNIFORM_u_halo_color)
    v_halo_color = unpack_mix_color(a_halo_color, MLN_ELEM(drawableVector).halo_color_t);
#endif
}
"
    ),
    fragment: r"

MLN_LOC(0) in highp vec2 v_tex;
MLN_LOC(1) in float v_fade_opacity;
MLN_LOC(2) in float v_gamma_scaled;
MLN_LOC(3) in float v_halo_edge;
MLN_LOC(7) flat in lowp int v_is_halo;

#if !defined(HAS_UNIFORM_u_fill_color)
MLN_LOC(4) in highp vec4 v_fill_color;
#endif

#if !defined(HAS_UNIFORM_u_halo_color)
MLN_LOC(5) in highp vec4 v_halo_color;
#endif

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(9) flat in highp vec2 v_tex_origin;

void main() {
    int is_text = MLN_ELEM(drawableVector).is_text_prop;
    int is_halo = v_is_halo;

#if defined(HAS_UNIFORM_u_fill_color)
    highp vec4 fill_color = is_text != 0 ? props.text_fill_color : props.icon_fill_color;
#else
    highp vec4 fill_color = v_fill_color;
#endif
#if defined(HAS_UNIFORM_u_halo_color)
    highp vec4 halo_color = is_text != 0 ? props.text_halo_color : props.icon_halo_color;
#else
    highp vec4 halo_color = v_halo_color;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = (is_text != 0 ? props.text_opacity : props.icon_opacity) * v_fade_opacity;
#else
    lowp float opacity = v_fade_opacity;
#endif

    float gammaScaled = v_gamma_scaled;
    lowp vec4 color = is_halo != 0 ? halo_color : fill_color;
    // A halo's inner edge sits a gamma outside the fill's.
    lowp float fillInnerEdge = (256.0 - 64.0) / 256.0;
    lowp float innerEdge = is_halo != 0 ? fillInnerEdge + gammaScaled : fillInnerEdge;
    lowp float dist = texture(u_texture, atlas_pos(v_tex_origin, v_tex)).a;
    highp float alpha = smoothstep(innerEdge - gammaScaled, innerEdge + gammaScaled, dist);
    if (is_halo != 0) {
        // When drawing halos, if the fill is translucent we want
        // the inside of the halo to be translucent as well
        alpha = min(smoothstep(v_halo_edge - gammaScaled, v_halo_edge + gammaScaled, dist), 1.0 - alpha);
    }

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const SYMBOL_SDF_ES: GlslEsSource = SYMBOL_SDF.es(&SYMBOL_SDF_DECLARATIONS);

pub(crate) const SYMBOL_TEXT_AND_ICON: GlslSource = GlslSource {
    vertex: concat!(
        unpack_opacity!(),
        ground_visibility!(),
        r"

#define SDF 1.0
#define ICON 0.0
#define SDF_PX 8.0

MLN_LOC(0) out highp vec2 v_tex;
// The fade opacity, times the opacity when it's per vertex.
MLN_LOC(1) out float v_fade_opacity;
// A glyph's edge's gamma, scaled by clip w, and the inner edge of its halo:
// the same over a quad but for the clip w, which interpolates linearly.
MLN_LOC(2) out float v_gamma_scaled;
MLN_LOC(3) out float v_halo_edge;
// Whether the quad is a halo's: the first instance's, where the draw draws
// halos, and the fill's otherwise.
MLN_LOC(7) flat out lowp int v_is_halo;

#if !defined(HAS_UNIFORM_u_fill_color)
MLN_LOC(4) out highp vec4 v_fill_color;
#endif

#if !defined(HAS_UNIFORM_u_halo_color)
MLN_LOC(5) out highp vec4 v_halo_color;
#endif

MLN_LOC(9) flat out lowp int v_is_icon;

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(10) flat out highp vec2 v_tex_origin;

void main() {
    vec4 pos_offset = vec4(a_pos_offset);
    vec2 translation = MLN_ELEM(drawableVector).translation;

    // How much of the symbol the ground in front of its anchor leaves.
#ifdef TERRAIN
    highp float ground_visible = ground_visibility(
        projectTileWithElevation(pos_offset.xy + translation, a_height_offset),
        paintParams.world_size.y / paintParams.pixel_ratio);
#else
    highp float ground_visible = 1.0;
#endif
    vec2 raw_fade_opacity = unpack_opacity(a_fade_opacity);
    float fade_change = raw_fade_opacity[1] > 0.5 ? paintParams.symbol_fade_change : -paintParams.symbol_fade_change;
    float fade_opacity = max(0.0, min(ground_visible, raw_fade_opacity[0] + fade_change));
#if defined(HAS_UNIFORM_u_opacity)
    float visibility = fade_opacity;
#else
    lowp float opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
    float visibility = min(fade_opacity, opacity);
#endif
    // A quad that draws nothing goes to one point off screen, so it's never
    // rasterized. All four vertices of a quad share its fade and opacity.
    if (visibility == 0.0) {
        gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
        return;
    }

    vec2 a_pos = pos_offset.xy;
    vec2 a_offset = pos_offset.zw;

    vec4 data = vec4(a_data);
    vec2 a_tex = data.xy;
    vec2 a_size = data.zw;

    float a_size_min = floor(a_size[0] * 0.5);
    float is_sdf = a_size[0] - 2.0 * a_size_min;
    highp float segment_angle = -a_projected_pos[2];

    int is_size_zoom_constant = MLN_ELEM(drawableVector).is_size_zoom_constant;
    int is_size_feature_constant = MLN_ELEM(drawableVector).is_size_feature_constant;
    float size;
    if (is_size_zoom_constant == 0 && is_size_feature_constant == 0) {
        size = mix(a_size_min, a_size[1], MLN_ELEM(drawableVector).size_t) / 128.0;
    } else if (is_size_zoom_constant != 0 && is_size_feature_constant == 0) {
        size = a_size_min / 128.0;
    } else {
        size = MLN_ELEM(drawableVector).size;
    }

    int pitch_with_map = MLN_ELEM(drawableVector).pitch_with_map;
    vec2 translated_a_pos = a_pos + translation;
    vec4 projectedPoint = projectTileWithElevation(translated_a_pos, a_height_offset);
    if (pitch_with_map == 0) {
        // A screen-aligned label puts its clip Z at 0 and W at 1 after dividing
        // by the anchor's W, bypassing GPU near/far clipping. Drop anchors at
        // or behind the camera (negative W would invert them into the sky), and
        // anchors past the horizon: on the globe, sea-level anchors past the
        // horizon plane (raised labels are left to placement's line-of-sight
        // test); on a flat map, anchors past the far plane once the horizon is
        // in view.
#ifdef PROJECTION_GLOBE
        bool past_horizon = a_height_offset <= 0.0 && projectedPoint.z > projectedPoint.w;
#else
        bool past_horizon = paintParams.shows_horizon != 0 && projectedPoint.z > projectedPoint.w;
#endif
        if (projectedPoint.w <= 0.0 || past_horizon) {
            gl_Position = vec4(-2.0, -2.0, -2.0, 1.0);
            return;
        }
    }
    highp float camera_to_anchor_distance = projectedPoint.w;
    // If the label is pitched with the map, layout is done in pitched space,
    // which makes labels in the distance smaller relative to viewport space.
    // We counteract part of that effect by multiplying by the perspective ratio.
    // If the label isn't pitched with the map, we do layout in viewport space,
    // which makes labels in the distance larger relative to the features around
    // them. We counteract part of that effect by dividing by the perspective ratio.
    highp float distance_ratio = pitch_with_map != 0 ?
        camera_to_anchor_distance / paintParams.camera_to_center_distance :
        paintParams.camera_to_center_distance / camera_to_anchor_distance;
    highp float perspective_ratio = clamp(
            0.5 + 0.5 * distance_ratio,
            0.0, // Prevents oversized near-field symbols in pitched/overzoomed tiles
            4.0);

    if (MLN_ELEM(drawableVector).is_offset == 0) {
        size *= perspective_ratio;
    }

    float fontScale = size / 24.0;

    highp float symbol_rotation = 0.0;
    if (MLN_ELEM(drawableVector).rotate_symbol != 0) {
        // Point labels with 'rotation-alignment: map' are horizontal with respect to tile units
        // To figure out that angle in projected space, we draw a short horizontal line in tile
        // space, project it, and measure its angle in projected space.
        vec4 offsetProjectedPoint = projectTileWithElevation(translated_a_pos + vec2(1.0, 0.0), a_height_offset);

        vec2 a = projectedPoint.xy / projectedPoint.w;
        vec2 b = offsetProjectedPoint.xy / offsetProjectedPoint.w;
        symbol_rotation = atan((b.y - a.y) / paintParams.aspect_ratio, b.x - a.x);
    }

    highp float angle_sin = sin(segment_angle + symbol_rotation);
    highp float angle_cos = cos(segment_angle + symbol_rotation);
    mat2 rotation_matrix = mat2(angle_cos, -1.0 * angle_sin, angle_sin, angle_cos);

    vec2 projected_pos_xy = a_projected_pos.xy;
    int is_along_line = MLN_ELEM(drawableVector).is_along_line;
    vec4 projected_pos;
    if (is_along_line != 0 || MLN_ELEM(drawableVector).is_variable_anchor != 0) {
        // A glyph along a line stands at its own height, which the label's
        // layout gives it; a label at a variable anchor at its anchor's.
        float height = is_along_line != 0 ? a_projected_pos.w : a_height_offset;
        projected_pos = vec4(projected_pos_xy, height, 1.0);
    } else if (pitch_with_map != 0) {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * vec4(projected_pos_xy + translation, a_height_offset, 1.0);
    } else {
        projected_pos = MLN_ELEM(drawableVector).label_plane_matrix * projectTileWithElevation(projected_pos_xy + translation, a_height_offset);
    }
    float z = float(pitch_with_map) * projected_pos.z / projected_pos.w;

    float projectionScaling = 1.0;
#ifdef PROJECTION_GLOBE
    if (pitch_with_map != 0 && is_along_line == 0) {
        float anchor_pos_tile_y = (MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w, z, 1.0)).y;
        projectionScaling = mix(projectionScaling, 1.0 / circumferenceRatioAtTileY(anchor_pos_tile_y) * MLN_ELEM(drawableVector).pitched_scale, MLN_PROJECTION.projection_transition);
    }
#endif
    vec2 pos_rot = a_offset / 32.0 * fontScale;
    gl_Position = MLN_ELEM(drawableVector).coord_matrix * vec4(projected_pos.xy / projected_pos.w + rotation_matrix * pos_rot * projectionScaling, z, 1.0);
    if (pitch_with_map != 0) {
        gl_Position = projectTileWithElevation(gl_Position.xy, gl_Position.z);
    }
    gl_Position = applyLayerDepth(gl_Position);

    bool is_icon = (is_sdf == ICON);
    v_is_icon = int(is_icon);

    vec2 texsize = is_icon ? MLN_ELEM(drawableVector).texsize_icon : MLN_ELEM(drawableVector).texsize;
    vec2 tex_origin = vec2(a_tex_origin);
    v_tex = (a_tex - tex_origin) / texsize;
    v_tex_origin = tex_origin / texsize;
#if defined(HAS_UNIFORM_u_opacity)
    v_fade_opacity = fade_opacity;
#else
    v_fade_opacity = fade_opacity * opacity;
#endif

    int is_text_prop = MLN_ELEM(drawableVector).is_text_prop;
#if defined(HAS_UNIFORM_u_halo_width)
    lowp float halo_width = is_text_prop != 0 ? props.text_halo_width : props.icon_halo_width;
#else
    lowp float halo_width = unpack_mix_float(a_halo_width, MLN_ELEM(drawableVector).halo_width_t);
#endif
#if defined(HAS_UNIFORM_u_halo_blur)
    lowp float halo_blur = is_text_prop != 0 ? props.text_halo_blur : props.icon_halo_blur;
#else
    lowp float halo_blur = unpack_mix_float(a_halo_blur, MLN_ELEM(drawableVector).halo_blur_t);
#endif
    float EDGE_GAMMA = 0.105 / DEVICE_PIXEL_RATIO;
#ifdef MLN_GL
    uint instance = uint(gl_InstanceID);
#else
    uint instance = uint(gl_InstanceIndex);
#endif
    v_is_halo = MLN_ELEM(drawableVector).draws_halo != 0 && instance == 0u ? 1 : 0;
    float haloBlurGamma = v_is_halo != 0 ? halo_blur * 1.19 / SDF_PX : 0.0;
    v_gamma_scaled = (haloBlurGamma + EDGE_GAMMA) / (fontScale * MLN_ELEM(drawableVector).gamma_scale) * gl_Position.w;
    v_halo_edge = (6.0 - halo_width / fontScale) / SDF_PX;

#if !defined(HAS_UNIFORM_u_fill_color)
    v_fill_color = unpack_mix_color(a_fill_color, MLN_ELEM(drawableVector).fill_color_t);
#endif
#if !defined(HAS_UNIFORM_u_halo_color)
    v_halo_color = unpack_mix_color(a_halo_color, MLN_ELEM(drawableVector).halo_color_t);
#endif
}
"
    ),
    fragment: r"

MLN_LOC(0) in highp vec2 v_tex;
MLN_LOC(1) in float v_fade_opacity;
MLN_LOC(2) in float v_gamma_scaled;
MLN_LOC(3) in float v_halo_edge;
MLN_LOC(7) flat in lowp int v_is_halo;

#if !defined(HAS_UNIFORM_u_fill_color)
MLN_LOC(4) in highp vec4 v_fill_color;
#endif

#if !defined(HAS_UNIFORM_u_halo_color)
MLN_LOC(5) in highp vec4 v_halo_color;
#endif

MLN_LOC(9) flat in lowp int v_is_icon;

// The texture coordinate is relative to the quad's atlas origin, which
// atlas_pos adds back.
MLN_LOC(10) flat in highp vec2 v_tex_origin;

void main() {
    int is_text = MLN_ELEM(drawableVector).is_text_prop;
    int is_halo = v_is_halo;

#if defined(HAS_UNIFORM_u_fill_color)
    highp vec4 fill_color = is_text != 0 ? props.text_fill_color : props.icon_fill_color;
#else
    highp vec4 fill_color = v_fill_color;
#endif
#if defined(HAS_UNIFORM_u_halo_color)
    highp vec4 halo_color = is_text != 0 ? props.text_halo_color : props.icon_halo_color;
#else
    highp vec4 halo_color = v_halo_color;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    lowp float opacity = (is_text != 0 ? props.text_opacity : props.icon_opacity) * v_fade_opacity;
#else
    lowp float opacity = v_fade_opacity;
#endif

    highp vec2 pos = atlas_pos(v_tex_origin, v_tex);

    if (v_is_icon != 0) {
        fragColor = texture(u_texture_icon, pos) * opacity;
        return;
    }

    float gammaScaled = v_gamma_scaled;
    lowp vec4 color = is_halo != 0 ? halo_color : fill_color;
    // A halo's inner edge sits a gamma outside the fill's.
    lowp float fillInnerEdge = (256.0 - 64.0) / 256.0;
    lowp float innerEdge = is_halo != 0 ? fillInnerEdge + gammaScaled : fillInnerEdge;
    lowp float dist = texture(u_texture, pos).a;
    highp float alpha = smoothstep(innerEdge - gammaScaled, innerEdge + gammaScaled, dist);
    if (is_halo != 0) {
        // When drawing halos, if the fill is translucent we want
        // the inside of the halo to be translucent as well
        alpha = min(smoothstep(v_halo_edge - gammaScaled, v_halo_edge + gammaScaled, dist), 1.0 - alpha);
    }

    fragColor = color * (alpha * opacity);
}
",
};

pub(crate) const SYMBOL_TEXT_AND_ICON_ES: GlslEsSource = SYMBOL_TEXT_AND_ICON.es(&SYMBOL_SDF_DECLARATIONS);
