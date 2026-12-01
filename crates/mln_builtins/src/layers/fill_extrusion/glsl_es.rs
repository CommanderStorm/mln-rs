//! The GLSL ES, for OpenGL, of the fill extrusions' programs.

use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource};

use crate::layers::pattern::glsl_es::pattern_pos;

/// `wall_normal`, the normal at a wall's end from its outline vertex's
/// `decimals_ed.x`: the one the walls there share, or else `own`, the
/// wall's own.
macro_rules! wall_normal {
    () => {
        r"
// The normal at the end of a fill extrusion wall from its outline vertex's
// packed decimals_ed.x: the one the walls there share, whose angle from -pi
// its bits 2 to 15 hold where bit 1 is set, or else `own`, the wall's.
vec2 wall_normal(const float bits, const vec2 own) {
    if (mod(floor(bits / 2.0), 2.0) == 0.0) {
        return own;
    }
    float angle = floor(bits / 4.0) * (2.0 * PI / 16384.0) - PI;
    return vec2(cos(angle), sin(angle));
}
"
    };
}

/// The plain roofs' and walls' shading, which both their stages read.
macro_rules! plain_shading {
    () => {
        r"
// The color of a surface of `color` in the directional light `light`
// (`light_of`), at `opacity`.
highp vec4 shade(highp vec4 color, highp vec2 light, highp float opacity) {
    // Relative luminance (how dark/bright is the surface color?)
    highp float colorvalue = color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722;

    highp vec4 lit = vec4(0.0, 0.0, 0.0, 1.0);

    // Add slight ambient lighting so no extrusions are totally black
    highp vec4 ambientlight = vec4(0.03, 0.03, 0.03, 1.0);
    color += ambientlight;

    // Adjust directional so that
    // the range of values for highlight/shading is narrower
    // with lower light intensity
    // and with lighter/brighter surface colors
    highp float directional = mix((1.0 - u_light_intensity), max((1.0 - colorvalue + u_light_intensity), 1.0), light.x) * light.y;

    // Assign final color based on surface + ambient light color, diffuse light directional, and light color
    // with lower bounds adjusted to hue of light
    // so that shading is tinted with the complementary (opposite) color to the light color
    lit.r += clamp(color.r * directional * u_light_color.r, mix(0.0, 0.3, 1.0 - u_light_color.r), 1.0);
    lit.g += clamp(color.g * directional * u_light_color.g, mix(0.0, 0.3, 1.0 - u_light_color.g), 1.0);
    lit.b += clamp(color.b * directional * u_light_color.b, mix(0.0, 0.3, 1.0 - u_light_color.b), 1.0);
    return lit * opacity;
}
"
    };
}

/// The plain roofs' and walls' vertex outputs, their lighting, and
/// `set_plain_color`, which sets them. The variants that color by elevation
/// pass the fragment stage what it lights the color of its run at its
/// elevation with.
macro_rules! plain_vertex {
    () => {
        concat!(
            r"invariant gl_Position;

out vec4 v_color;
#ifdef ELEVATION_COLOR
out highp float v_elevation;
flat out highp vec3 v_run;
out highp vec3 v_light;
#endif
",
            plain_shading!(),
            r"
// The directional light of a surface facing `normal`, at `t` (0 at the base,
// 1 at the top) of a wall: how much it faces the light, and the vertical
// gradient's factor.
vec2 light_of(vec3 normal, float t, float base, float height) {
    // Calculate cos(theta), where theta is the angle between surface normal and diffuse light ray
    float directional = clamp(dot(normal, u_light_position), 0.0, 1.0);

    // Add gradient along z axis of side surfaces
    float gradient = 1.0;
    if (normal.z == 0.0) {
        // This avoids another branching statement, but multiplies by a constant of 0.84 if no vertical gradient,
        // and otherwise calculates the gradient based on base + height
        float fMin = mix(0.7, 0.98, 1.0 - u_light_intensity);
        float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        gradient = (1.0 - u_vertical_gradient) + (u_vertical_gradient * factor);
    }
    return vec2(directional, gradient);
}

// Sets the outputs of a surface of `color` in the light `light`,
// `elevation` meters above the ground, at `opacity`.
void set_plain_color(vec4 color, vec2 light, float opacity, float elevation) {
#ifdef ELEVATION_COLOR
    v_color = vec4(0.0);
    v_elevation = elevation;
    v_run = vec3(color.xy, u_color_t);
    v_light = vec3(light, opacity);
#else
    v_color = shade(color, light, opacity);
#endif
}
"
        )
    };
}

/// The plain roofs' and walls' fragment stage. The variants that color by
/// elevation read the color at the fragment's height above the ground from
/// its extrusion's run of colors ([`super::elevation`]) and light it.
const PLAIN_FRAGMENT: &str = concat!(
    r"in vec4 v_color;
#ifdef ELEVATION_COLOR
in highp float v_elevation;
flat in highp vec3 v_run;
in highp vec3 v_light;
",
    plain_shading!(),
    r"
// The texel `index` of the runs, whose rows follow on from each other.
highp vec4 elevation_texel(highp int index) {
    highp int width = textureSize(u_elevation_colors, 0).x;
    return texelFetch(u_elevation_colors, ivec2(index % width, index / width), 0);
}

// The color `f` of the way from a step's color `here` to the next step's
// `next`: their blend, or one of them on either side of where `here`'s
// alpha says the color changes.
highp vec4 elevation_step(highp vec4 here, highp vec4 next, highp float f) {
    if (here.a < 1.0) {
        return f >= here.a * (255.0 / 254.0) ? next : here;
    }
    return mix(here, next, f);
}

// The color `elevation` meters up of the run that starts at the texel
// `run.x` and has `run.y` steps, a quarter of a meter apart, `run.z` of the
// way from the colors at its first zoom to those at its second.
highp vec4 elevation_color(highp float elevation, highp vec3 run) {
    highp float last = run.y - 1.0;
    highp float step = clamp(elevation * 4.0, 0.0, last);
    highp float below = floor(step);
    highp int start = int(run.x);
    highp int i = start + 2 * int(below);
    highp int j = start + 2 * int(min(below + 1.0, last));
    highp float f = step - below;
    highp vec4 at_min = elevation_step(elevation_texel(i), elevation_texel(j), f);
    highp vec4 at_max = elevation_step(elevation_texel(i + 1), elevation_texel(j + 1), f);
    return mix(at_min, at_max, run.z);
}
#endif

void main() {
#ifdef ELEVATION_COLOR
    fragColor = shade(elevation_color(v_elevation, v_run), v_light.xy, v_light.z);
#else
    fragColor = v_color;
#endif
}
"
);

pub(crate) const FILL_EXTRUSION_INSTANCED: GlslEsSource = GlslEsSource {
    vertex: concat!(
        wall_normal!(),
        plain_vertex!(),
        r"
void main() {
    // The vertex that ends a ring has no wall.
    if (mod(a_decimals_ed.x, 2.0) > 0.0) {
        gl_Position = vec4(0.0);
        return;
    }

    #ifndef HAS_UNIFORM_u_base
highp float base = unpack_mix_vec2(a_base, u_base_t);
#else
highp float base = u_base;
#endif
    #ifndef HAS_UNIFORM_u_height
highp float height = unpack_mix_vec2(a_height, u_height_t);
#else
highp float height = u_height;
#endif
    #ifndef HAS_UNIFORM_u_opacity
highp float opacity = clamp(unpack_mix_vec2(a_opacity, u_opacity_t), 0.0, 1.0) * u_opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#else
highp float opacity = u_opacity;
#endif
#ifdef ELEVATION_COLOR
    highp vec4 color = a_color;
#else
    #ifndef HAS_UNIFORM_u_color
highp vec4 color = unpack_mix_color(a_color, u_color_t);
#else
highp vec4 color = u_color;
#endif
#endif

    vec2 p1 = a_outline_pos;
    vec2 p2 = a_next_outline_pos;
    vec2 edge = normalize(p2 - p1);
    vec2 own = vec2(-edge.y, edge.x);
    vec3 normal = vec3(a_pos.x == 0.0 ? wall_normal(a_decimals_ed.x, own) : wall_normal(a_next_decimals_ed.x, own), 0.0);

    base = max(0.0, base);
    height = max(0.0, height);

    float t = a_pos.y;
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    float z = t > 0.0 ? height + a_ground_height : base + a_ground_height - (base > 0.0 ? 0.0 : 10.0);
#else
    float z = t > 0.0 ? height : base;
#endif

    gl_Position = projectTileFor3D(a_pos.x == 0.0 ? p1 : p2, z);

#ifdef TERRAIN
    float ground = a_ground_height;
#else
    float ground = 0.0;
#endif
    set_plain_color(color, light_of(normal, t, base, height), opacity, z - ground);
}
",
    ),
    fragment: PLAIN_FRAGMENT,
    declarations: &GlslEsDeclarations::DEFAULT,
};

pub(crate) const FILL_EXTRUSION_PATTERN_INSTANCED: GlslEsSource = GlslEsSource {
    vertex: concat!(
        pattern_pos!(),
        wall_normal!(),
        r"invariant gl_Position;

out vec2 v_pos_a;
out vec2 v_pos_b;
out vec4 v_lighting;

#ifndef HAS_UNIFORM_u_base
out highp float base;
#endif
#ifndef HAS_UNIFORM_u_height
out highp float height;
#endif
#ifndef HAS_UNIFORM_u_pattern_from
flat out highp vec4 pattern_from;
#endif
#ifndef HAS_UNIFORM_u_pattern_to
flat out highp vec4 pattern_to;
#endif

void main() {
    // The vertex that ends a ring has no wall.
    if (mod(a_decimals_ed.x, 2.0) > 0.0) {
        gl_Position = vec4(0.0);
        return;
    }

    #ifndef HAS_UNIFORM_u_base
base = unpack_mix_vec2(a_base, u_base_t);
#else
highp float base = u_base;
#endif
    #ifndef HAS_UNIFORM_u_height
height = unpack_mix_vec2(a_height, u_height_t);
#else
highp float height = u_height;
#endif
    #ifndef HAS_UNIFORM_u_opacity
highp float opacity = clamp(unpack_mix_vec2(a_opacity, u_opacity_t), 0.0, 1.0) * u_opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#else
highp float opacity = u_opacity;
#endif
    #ifndef HAS_UNIFORM_u_pattern_from
pattern_from = a_pattern_from;
#else
highp vec4 pattern_from = u_pattern_from;
#endif
    #ifndef HAS_UNIFORM_u_pattern_to
pattern_to = a_pattern_to;
#else
highp vec4 pattern_to = u_pattern_to;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

#ifdef HAS_UNIFORM_u_pattern_pixel_ratio
    float pixel_ratio_a = u_pixel_ratio_from;
    float pixel_ratio_b = u_pixel_ratio_to;
#else
    float pixel_ratio_a = a_pattern_pixel_ratio.x;
    float pixel_ratio_b = a_pattern_pixel_ratio.x;
#endif
    float tileRatio = u_tile_ratio;
    float fromScale = u_from_scale;
    float toScale = u_to_scale;

    vec2 p1 = a_outline_pos;
    vec2 p2 = a_next_outline_pos;
    vec2 edge = normalize(p2 - p1);
    vec2 own = vec2(-edge.y, edge.x);
    vec3 normal = vec3(a_pos.x == 0.0 ? wall_normal(a_decimals_ed.x, own) : wall_normal(a_next_decimals_ed.x, own), 0.0);
    float edgedistance = a_pos.x == 0.0 ? a_next_decimals_ed.y : a_decimals_ed.y;

    vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

    base = max(0.0, base);
    height = max(0.0, height);

    float t = a_pos.y;
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    float z = t > 0.0 ? height + a_ground_height : base + a_ground_height - (base > 0.0 ? 0.0 : 10.0);
#else
    float z = t > 0.0 ? height : base;
#endif

    gl_Position = projectTileFor3D(a_pos.x == 0.0 ? p1 : p2, z);

    // extrusion top or side
    vec2 pos = normal.z == 1.0 ? a_pos : vec2(edgedistance, z * u_height_factor);

    v_pos_a = get_pattern_pos(u_pixel_coord_upper, u_pixel_coord_lower, fromScale * display_size_a, tileRatio, pos);
    v_pos_b = get_pattern_pos(u_pixel_coord_upper, u_pixel_coord_lower, toScale * display_size_b, tileRatio, pos);

    v_lighting = vec4(0.0, 0.0, 0.0, 1.0);
    float directional = clamp(dot(normal, u_light_position), 0.0, 1.0);
    directional = mix((1.0 - u_light_intensity), max((0.5 + u_light_intensity), 1.0), directional);

    if (normal.z == 0.0) {
        // This avoids another branching statement, but multiplies by a constant of 0.84 if no vertical gradient,
        // and otherwise calculates the gradient based on base + height
        float fMin = mix(0.7, 0.98, 1.0 - u_light_intensity);
        float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        directional *= (1.0 - u_vertical_gradient) + (u_vertical_gradient * factor);
    }

    v_lighting.rgb += clamp(directional * u_light_color, mix(vec3(0.0), vec3(0.3), 1.0 - u_light_color), vec3(1.0));
    v_lighting *= opacity;
}
",
    ),
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

in vec2 v_pos_a;
in vec2 v_pos_b;
in vec4 v_lighting;

#ifndef HAS_UNIFORM_u_base
in highp float base;
#endif
#ifndef HAS_UNIFORM_u_height
in highp float height;
#endif
#ifndef HAS_UNIFORM_u_pattern_from
flat in highp vec4 pattern_from;
#endif
#ifndef HAS_UNIFORM_u_pattern_to
flat in highp vec4 pattern_to;
#endif

void main() {
    #ifdef HAS_UNIFORM_u_base
highp float base = u_base;
#endif
    #ifdef HAS_UNIFORM_u_height
highp float height = u_height;
#endif
    #ifdef HAS_UNIFORM_u_pattern_from
highp vec4 pattern_from = u_pattern_from;
#endif
    #ifdef HAS_UNIFORM_u_pattern_to
highp vec4 pattern_to = u_pattern_to;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (u_fade < 1.0) {
        vec2 imagecoord = mod(v_pos_a, 1.0);
        highp vec2 pos = atlas_pos(pattern_tl_a / u_texsize, (pattern_br_a - pattern_tl_a) / u_texsize * imagecoord);
        color1 = texture(u_image, pos);
    }
    vec4 color2 = vec4(0.0);
    if (u_fade > 0.0) {
        vec2 imagecoord_b = mod(v_pos_b, 1.0);
        highp vec2 pos2 = atlas_pos(pattern_tl_b / u_texsize, (pattern_br_b - pattern_tl_b) / u_texsize * imagecoord_b);
        color2 = texture(u_image, pos2);
    }

    vec4 mixedColor = mix(color1, color2, u_fade);

    fragColor = mixedColor * v_lighting;
}
",
    declarations: &GlslEsDeclarations::DEFAULT,
};

pub(crate) const FILL_EXTRUSION_PATTERN: GlslEsSource = GlslEsSource {
    vertex: concat!(
        pattern_pos!(),
        r"invariant gl_Position;

out vec2 v_pos_a;
out vec2 v_pos_b;
out vec4 v_lighting;

#ifndef HAS_UNIFORM_u_base
out highp float base;
#endif
#ifndef HAS_UNIFORM_u_height
out highp float height;
#endif
#ifndef HAS_UNIFORM_u_pattern_from
flat out highp vec4 pattern_from;
#endif
#ifndef HAS_UNIFORM_u_pattern_to
flat out highp vec4 pattern_to;
#endif

void main() {
    #ifndef HAS_UNIFORM_u_base
base = unpack_mix_vec2(a_base, u_base_t);
#else
highp float base = u_base;
#endif
    #ifndef HAS_UNIFORM_u_height
height = unpack_mix_vec2(a_height, u_height_t);
#else
highp float height = u_height;
#endif
    #ifndef HAS_UNIFORM_u_opacity
highp float opacity = clamp(unpack_mix_vec2(a_opacity, u_opacity_t), 0.0, 1.0) * u_opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#else
highp float opacity = u_opacity;
#endif
    #ifndef HAS_UNIFORM_u_pattern_from
pattern_from = a_pattern_from;
#else
highp vec4 pattern_from = u_pattern_from;
#endif
    #ifndef HAS_UNIFORM_u_pattern_to
pattern_to = a_pattern_to;
#else
highp vec4 pattern_to = u_pattern_to;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

#ifdef HAS_UNIFORM_u_pattern_pixel_ratio
    float pixel_ratio_a = u_pixel_ratio_from;
    float pixel_ratio_b = u_pixel_ratio_to;
#else
    float pixel_ratio_a = a_pattern_pixel_ratio.x;
    float pixel_ratio_b = a_pattern_pixel_ratio.x;
#endif
    float tileRatio = u_tile_ratio;
    float fromScale = u_from_scale;
    float toScale = u_to_scale;

    // A roof vertex: the walls are the instanced shader's.
    vec3 normal = vec3(0.0, 0.0, 1.0);
    float edgedistance = a_decimals_ed.y;

    vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

    base = max(0.0, base);
    height = max(0.0, height);

    float t = 1.0;
#ifdef TERRAIN
    float z = height + a_ground_height;
#else
    float z = height;
#endif
    gl_Position = projectTileFor3D(a_pos, z);

    // extrusion top or side
    vec2 pos = normal.z == 1.0 ? a_pos : vec2(edgedistance, z * u_height_factor);

    v_pos_a = get_pattern_pos(u_pixel_coord_upper, u_pixel_coord_lower, fromScale * display_size_a, tileRatio, pos);
    v_pos_b = get_pattern_pos(u_pixel_coord_upper, u_pixel_coord_lower, toScale * display_size_b, tileRatio, pos);

    v_lighting = vec4(0.0, 0.0, 0.0, 1.0);
    float directional = clamp(dot(normal, u_light_position), 0.0, 1.0);
    directional = mix((1.0 - u_light_intensity), max((0.5 + u_light_intensity), 1.0), directional);

    if (normal.z == 0.0) {
        // This avoids another branching statement, but multiplies by a constant of 0.84 if no vertical gradient,
        // and otherwise calculates the gradient based on base + height
        float fMin = mix(0.7, 0.98, 1.0 - u_light_intensity);
        float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        directional *= (1.0 - u_vertical_gradient) + (u_vertical_gradient * factor);
    }

    v_lighting.rgb += clamp(directional * u_light_color, mix(vec3(0.0), vec3(0.3), 1.0 - u_light_color), vec3(1.0));
    v_lighting *= opacity;
}
",
    ),
    fragment: r"#ifdef GL_ES
precision highp float;
#endif

in vec2 v_pos_a;
in vec2 v_pos_b;
in vec4 v_lighting;

#ifndef HAS_UNIFORM_u_base
in highp float base;
#endif
#ifndef HAS_UNIFORM_u_height
in highp float height;
#endif
#ifndef HAS_UNIFORM_u_pattern_from
flat in highp vec4 pattern_from;
#endif
#ifndef HAS_UNIFORM_u_pattern_to
flat in highp vec4 pattern_to;
#endif

void main() {
    #ifdef HAS_UNIFORM_u_base
highp float base = u_base;
#endif
    #ifdef HAS_UNIFORM_u_height
highp float height = u_height;
#endif
    #ifdef HAS_UNIFORM_u_pattern_from
highp vec4 pattern_from = u_pattern_from;
#endif
    #ifdef HAS_UNIFORM_u_pattern_to
highp vec4 pattern_to = u_pattern_to;
#endif

    vec2 pattern_tl_a = pattern_from.xy;
    vec2 pattern_br_a = pattern_from.zw;
    vec2 pattern_tl_b = pattern_to.xy;
    vec2 pattern_br_b = pattern_to.zw;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (u_fade < 1.0) {
        vec2 imagecoord = mod(v_pos_a, 1.0);
        highp vec2 pos = atlas_pos(pattern_tl_a / u_texsize, (pattern_br_a - pattern_tl_a) / u_texsize * imagecoord);
        color1 = texture(u_image, pos);
    }
    vec4 color2 = vec4(0.0);
    if (u_fade > 0.0) {
        vec2 imagecoord_b = mod(v_pos_b, 1.0);
        highp vec2 pos2 = atlas_pos(pattern_tl_b / u_texsize, (pattern_br_b - pattern_tl_b) / u_texsize * imagecoord_b);
        color2 = texture(u_image, pos2);
    }

    vec4 mixedColor = mix(color1, color2, u_fade);

    fragColor = mixedColor * v_lighting;
}
",
    declarations: &GlslEsDeclarations::DEFAULT,
};

pub(crate) const FILL_EXTRUSION: GlslEsSource = GlslEsSource {
    vertex: concat!(
        plain_vertex!(),
        r"
void main() {
    #ifndef HAS_UNIFORM_u_base
highp float base = unpack_mix_vec2(a_base, u_base_t);
#else
highp float base = u_base;
#endif
    #ifndef HAS_UNIFORM_u_height
highp float height = unpack_mix_vec2(a_height, u_height_t);
#else
highp float height = u_height;
#endif
    #ifndef HAS_UNIFORM_u_opacity
highp float opacity = clamp(unpack_mix_vec2(a_opacity, u_opacity_t), 0.0, 1.0) * u_opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#else
highp float opacity = u_opacity;
#endif
#ifdef ELEVATION_COLOR
    highp vec4 color = a_color;
#else
    #ifndef HAS_UNIFORM_u_color
highp vec4 color = unpack_mix_color(a_color, u_color_t);
#else
highp vec4 color = u_color;
#endif
#endif

    // A roof vertex: the walls are the instanced shader's.
    vec3 normal = vec3(0.0, 0.0, 1.0);

    base = max(0.0, base);
    height = max(0.0, height);

    float t = 1.0;
#ifdef TERRAIN
    float z = height + a_ground_height;
#else
    float z = height;
#endif
    gl_Position = projectTileFor3D(a_pos, z);

    set_plain_color(color, light_of(normal, t, base, height), opacity, height);
}
",
    ),
    fragment: PLAIN_FRAGMENT,
    declarations: &GlslEsDeclarations::DEFAULT,
};
