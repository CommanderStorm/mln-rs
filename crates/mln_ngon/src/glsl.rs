//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the polygons'
//! program.

use mln_engine::draw::ground::glsl::ground_visibility;
use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

/// Every value at `highp`, and the ground's depth too.
const NGON_DECLARATIONS: GlslEsDeclarations =
    GlslEsDeclarations { highp_samplers: &["ground_depth"], ..GlslEsDeclarations::DEFAULT };

pub(crate) const NGON: GlslSource = GlslSource {
    vertex: concat!(
        ground_visibility!(),
        r"
const highp float NGON_PI = 3.141592653589793;

// The corners of a polygon whose `ngon-corners` is `corners`.
highp float ngon_corners(highp float corners) {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}

// Where the fragment is from the polygon's center, in its pixels, with y
// down: in the tile's plane or the viewport's.
MLN_LOC(0) out highp vec2 v_local;
#if !defined(HAS_UNIFORM_u_radius)
MLN_LOC(1) out highp float v_radius;
#endif
#if !defined(HAS_UNIFORM_u_corners)
MLN_LOC(2) out highp float v_corners;
#endif
#if !defined(HAS_UNIFORM_u_rotate)
MLN_LOC(3) out highp float v_rotate;
#endif
#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(4) out highp vec4 v_color;
#endif
#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(5) out highp float v_blur;
#endif
#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) out highp float v_opacity;
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
MLN_LOC(7) out highp float v_stroke_width;
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
MLN_LOC(8) out highp vec4 v_stroke_color;
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
MLN_LOC(9) out highp float v_stroke_opacity;
#endif

#ifdef TERRAIN
// How much of the polygon the ground in front of its center leaves.
MLN_LOC(10) out highp float v_visibility;
#endif

void main() {
#if defined(HAS_UNIFORM_u_radius)
    highp float radius = props.radius;
#else
    highp float radius = unpack_mix_float(a_radius, MLN_ELEM(drawableVector).radius_t);
    v_radius = radius;
#endif
#if defined(HAS_UNIFORM_u_corners)
    highp float corners = props.corners;
#else
    highp float corners = unpack_mix_float(a_corners, MLN_ELEM(drawableVector).corners_t);
    v_corners = corners;
#endif
#if defined(HAS_UNIFORM_u_rotate)
    highp float rotate = props.rotate;
#else
    highp float rotate = unpack_mix_float(a_rotate, MLN_ELEM(drawableVector).rotate_t);
    v_rotate = rotate;
#endif
#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = unpack_mix_color(a_color, MLN_ELEM(drawableVector).color_t);
    v_color = color;
#endif
#if defined(HAS_UNIFORM_u_blur)
    highp float blur = props.blur;
#else
    highp float blur = unpack_mix_float(a_blur, MLN_ELEM(drawableVector).blur_t);
    v_blur = blur;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    highp float opacity = props.opacity;
#else
    highp float opacity = unpack_mix_float(a_opacity, MLN_ELEM(drawableVector).opacity_t);
    v_opacity = opacity;
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    highp float stroke_width = props.stroke_width;
#else
    highp float stroke_width = unpack_mix_float(a_stroke_width, MLN_ELEM(drawableVector).stroke_width_t);
    v_stroke_width = stroke_width;
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    highp vec4 stroke_color = props.stroke_color;
#else
    highp vec4 stroke_color = unpack_mix_color(a_stroke_color, MLN_ELEM(drawableVector).stroke_color_t);
    v_stroke_color = stroke_color;
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    highp float stroke_opacity = props.stroke_opacity;
#else
    highp float stroke_opacity = unpack_mix_float(a_stroke_opacity, MLN_ELEM(drawableVector).stroke_opacity_t);
    v_stroke_opacity = stroke_opacity;
#endif

    vec2 pos = vec2(a_pos);
    vec2 extrude = mod(pos, 2.0) * 2.0 - 1.0;
    vec2 scaled_extrude = extrude * MLN_ELEM(drawableVector).extrude_scale;
    vec2 center = floor(pos * 0.5);

    // The distance from the center to the stroke's corners.
    highp float size = max(radius, 0.0) + max(stroke_width, 0.0) / cos(NGON_PI / ngon_corners(corners));

    // Over terrain, the polygon stands on the ground under its center.
#ifdef TERRAIN
    highp float ele = a_ground_height;
    highp float view_height = paintParams.world_size.y / paintParams.pixel_ratio;
#ifdef PROJECTION_GLOBE
    v_visibility = ground_visibility(projectTileWithElevation(center, ele), view_height);
#else
    v_visibility = ground_visibility(MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0), view_height);
#endif
#else
    highp float ele = 0.0;
#endif
    if (props.pitch_with_map != 0) {
#ifdef PROJECTION_GLOBE
        vec3 center_vector = projectToSphere(center + MLN_PROJECTION.translate, vec2(0.0, 0.0));
        float angle_scale = MLN_ELEM(drawableVector).globe_extrude_scale;
#endif
        vec2 corner_position = center;
        if (props.scale_with_map != 0) {
            corner_position += scaled_extrude * size;
#ifdef PROJECTION_GLOBE
            angle_scale *= size;
#endif
        } else {
            // Scaled by how far the center is, against the map's pitch.
#ifdef PROJECTION_GLOBE
            vec4 projected_center = interpolateProjection(center, center_vector, ele);
            angle_scale *= size * (projected_center.w / paintParams.camera_to_center_distance);
#else
            vec4 projected_center = MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0);
#endif
            corner_position += scaled_extrude * size * (projected_center.w / paintParams.camera_to_center_distance);
        }
#ifdef PROJECTION_GLOBE
        vec3 corner_vector = globeRotateVector(center_vector, extrude * angle_scale);
        gl_Position = interpolateProjection(corner_position, corner_vector, ele);
#else
        gl_Position = MLN_ELEM(drawableVector).matrix * vec4(corner_position, ele, 1.0);
#endif
    } else {
#ifdef PROJECTION_GLOBE
        gl_Position = projectTileWithElevation(center, ele);
        if (gl_Position.z / gl_Position.w > 1.0) {
            gl_Position.xy = vec2(10000.0);
        }
#else
        gl_Position = MLN_ELEM(drawableVector).matrix * vec4(center, ele, 1.0);
#endif
        float factor = props.scale_with_map != 0 ? paintParams.camera_to_center_distance : gl_Position.w;
        gl_Position.xy += scaled_extrude * size * factor;
    }

    v_local = extrude * size;
}
"
    ),
    fragment: r"
const highp float NGON_PI = 3.141592653589793;

// The corners of a polygon whose `ngon-corners` is `corners`.
highp float ngon_corners(highp float corners) {
    return clamp(floor(corners + 0.5), 3.0, 360.0);
}

MLN_LOC(0) in highp vec2 v_local;
#if !defined(HAS_UNIFORM_u_radius)
MLN_LOC(1) in highp float v_radius;
#endif
#if !defined(HAS_UNIFORM_u_corners)
MLN_LOC(2) in highp float v_corners;
#endif
#if !defined(HAS_UNIFORM_u_rotate)
MLN_LOC(3) in highp float v_rotate;
#endif
#if !defined(HAS_UNIFORM_u_color)
MLN_LOC(4) in highp vec4 v_color;
#endif
#if !defined(HAS_UNIFORM_u_blur)
MLN_LOC(5) in highp float v_blur;
#endif
#if !defined(HAS_UNIFORM_u_opacity)
MLN_LOC(6) in highp float v_opacity;
#endif
#if !defined(HAS_UNIFORM_u_stroke_width)
MLN_LOC(7) in highp float v_stroke_width;
#endif
#if !defined(HAS_UNIFORM_u_stroke_color)
MLN_LOC(8) in highp vec4 v_stroke_color;
#endif
#if !defined(HAS_UNIFORM_u_stroke_opacity)
MLN_LOC(9) in highp float v_stroke_opacity;
#endif

#ifdef TERRAIN
MLN_LOC(10) in highp float v_visibility;
#endif

void main() {
#if defined(HAS_UNIFORM_u_radius)
    highp float radius = props.radius;
#else
    highp float radius = v_radius;
#endif
#if defined(HAS_UNIFORM_u_corners)
    highp float corners = props.corners;
#else
    highp float corners = v_corners;
#endif
#if defined(HAS_UNIFORM_u_rotate)
    highp float rotate = props.rotate;
#else
    highp float rotate = v_rotate;
#endif
#if defined(HAS_UNIFORM_u_color)
    highp vec4 color = props.color;
#else
    highp vec4 color = v_color;
#endif
#if defined(HAS_UNIFORM_u_blur)
    highp float blur = props.blur;
#else
    highp float blur = v_blur;
#endif
#if defined(HAS_UNIFORM_u_opacity)
    highp float opacity = props.opacity;
#else
    highp float opacity = v_opacity;
#endif
#if defined(HAS_UNIFORM_u_stroke_width)
    highp float stroke_width = props.stroke_width;
#else
    highp float stroke_width = v_stroke_width;
#endif
#if defined(HAS_UNIFORM_u_stroke_color)
    highp vec4 stroke_color = props.stroke_color;
#else
    highp vec4 stroke_color = v_stroke_color;
#endif
#if defined(HAS_UNIFORM_u_stroke_opacity)
    highp float stroke_opacity = props.stroke_opacity;
#else
    highp float stroke_opacity = v_stroke_opacity;
#endif

    highp float sector = 2.0 * NGON_PI / ngon_corners(corners);

    // The fragment's angle clockwise from the first corner, and how far it
    // is along the normal of the nearest edge.
    highp float angle = (dot(v_local, v_local) > 0.0 ? atan(v_local.x, -v_local.y) : 0.0) - rotate * NGON_PI / 180.0;
    highp float normal = (floor(angle / sector) + 0.5) * sector;
    highp float along = length(v_local) * cos(angle - normal);

    // The edges' distances from the center: the fill's, and the stroke's
    // outer edge's. The polygon fades in from the outer edge over its blur,
    // and over a pixel at least.
    highp float stroke = max(stroke_width, 0.0);
    highp float fill_edge = max(radius, 0.0) * cos(sector * 0.5);
    highp float outer_edge = fill_edge + stroke;
    highp float fade = max(blur * outer_edge, fwidth(along));
    highp float coverage = 1.0 - smoothstep(-fade, 0.0, along - outer_edge);
    highp float stroke_t = stroke < 0.01 ? 0.0 : smoothstep(-fade, 0.0, along - fill_edge);

    fragColor = coverage * mix(color * opacity, stroke_color * stroke_opacity, stroke_t);
#ifdef TERRAIN
    fragColor *= v_visibility;
#endif
}
",
};

pub(crate) const NGON_ES: GlslEsSource = NGON.es(&NGON_DECLARATIONS);
