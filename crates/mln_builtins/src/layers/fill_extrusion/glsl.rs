//! The GLSL, for Vulkan and D3D12, of the fill extrusions' programs.

use mln_gfx::shaders::source::GlslSource;

use crate::layers::pattern::glsl::pattern_pos;

/// `wall_normal`, the normal at a wall's end from its outline vertex's
/// `decimals_ed.x`: the one the walls there share, or else `own`, the
/// wall's own.
macro_rules! wall_normal {
    () => {
        r"
// The normal at the end of a fill extrusion wall from its outline vertex's
// packed decimals_ed.x: the one the walls there share, whose angle from -pi
// its bits 2 to 15 hold where bit 1 is set, or else `own`, the wall's.
vec2 wall_normal(const uint bits, const vec2 own) {
    if ((bits & 2u) == 0u) {
        return own;
    }
    const float angle = float(bits >> 2u) * (6.283185307179586 / 16384.0) - 3.141592653589793;
    return vec2(cos(angle), sin(angle));
}
"
    };
}

/// The plain roofs' and walls' lighting, which both their stages read.
macro_rules! plain_shading {
    () => {
        r"
// The color of a surface of `color` in the directional light `light`
// (`light_of`), at `opacity`.
vec4 shade(vec4 color, const vec2 light, const float opacity) {
    // Relative luminance (how dark/bright is the surface color?)
    const float luminance = color.r * 0.2126 + color.g * 0.7152 + color.b * 0.0722;

    vec4 vcolor = vec4(0.0, 0.0, 0.0, 1.0);

    // Add slight ambient lighting so no extrusions are totally black
    color += vec4(0.03, 0.03, 0.03, 1.0);

    // Adjust directional so that the range of values for highlight/shading is
    // narrower with lower light intensity and with lighter/brighter surface colors
    const float minDirectional = 1.0 - props.light_intensity;
    const float maxDirectional = max(1.0 - luminance + props.light_intensity, 1.0);
    const float directional = mix(minDirectional, maxDirectional, light.x) * light.y;

    // Assign final color based on surface + ambient light color, diffuse light directional,
    // and light color with lower bounds adjusted to hue of light so that shading is tinted
    // with the complementary (opposite) color to the light color
    const vec3 light_color = props.light_color;
    const vec3 minLight = mix(vec3(0.0), vec3(0.3), 1.0 - light_color.rgb);
    vcolor += vec4(clamp(color.rgb * directional * light_color.rgb, minLight, vec3(1.0)), 0.0);
    return vcolor * opacity;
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
            r"
invariant gl_Position;

layout(location = 0) out vec4 frag_color;
#ifdef ELEVATION_COLOR
layout(location = 1) out float frag_elevation;
layout(location = 2) flat out vec3 frag_run;
layout(location = 3) out vec3 frag_light;
#endif
",
            plain_shading!(),
            r"
// The directional light of a surface facing `normal`, at `t` (0 at the base,
// 1 at the top) of a wall: how much it faces the light, and the vertical
// gradient's factor.
vec2 light_of(const vec3 normal, const float t, const float base, const float height) {
    // Calculate cos(theta), where theta is the angle between surface normal and diffuse light ray
    const float directionalFraction = clamp(dot(normal, props.light_position), 0.0, 1.0);

    // Add gradient along z axis of side surfaces
    float gradient = 1.0;
    if (normal.z == 0.0) {
        const float fMin = mix(0.7, 0.98, 1.0 - props.light_intensity);
        const float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        gradient = (1.0 - props.vertical_gradient) + (props.vertical_gradient * factor);
    }
    return vec2(directionalFraction, gradient);
}

// Sets the outputs of a surface of `color` in the light `light`,
// `elevation` meters above the ground, at `opacity`.
void set_plain_color(const vec4 color, const vec2 light, const float opacity, const float elevation,
                     const float color_t) {
#ifdef ELEVATION_COLOR
    frag_color = vec4(0.0);
    frag_elevation = elevation;
    frag_run = vec3(color.xy, color_t);
    frag_light = vec3(light, opacity);
#else
    frag_color = shade(color, light, opacity);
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
    r"
layout(location = 0) in vec4 frag_color;
#ifdef ELEVATION_COLOR
layout(location = 1) in float frag_elevation;
layout(location = 2) flat in vec3 frag_run;
layout(location = 3) in vec3 frag_light;
#endif
layout(location = 0) out vec4 out_color;
",
    plain_shading!(),
    r"
#ifdef ELEVATION_COLOR
// The texel `index` of the runs, whose rows follow on from each other.
vec4 elevation_texel(const uint index) {
    const uint width = uint(textureSize(elevation_colors_texture, 0).x);
    return texelFetch(elevation_colors_texture, ivec2(index % width, index / width), 0);
}

// The color `f` of the way from a step's color `here` to the next step's
// `next`: their blend, or one of them on either side of where `here`'s
// alpha says the color changes.
vec4 elevation_step(const vec4 here, const vec4 next, const float f) {
    if (here.a < 1.0) {
        return f >= here.a * (255.0 / 254.0) ? next : here;
    }
    return mix(here, next, f);
}

// The color `elevation` meters up of the run that starts at the texel
// `run.x` and has `run.y` steps, a quarter of a meter apart, `run.z` of the
// way from the colors at its first zoom to those at its second.
vec4 elevation_color(const float elevation, const vec3 run) {
    const float last = run.y - 1.0;
    const float step = clamp(elevation * 4.0, 0.0, last);
    const float below = floor(step);
    const uint start = uint(run.x);
    const uint i = start + 2u * uint(below);
    const uint j = start + 2u * uint(min(below + 1.0, last));
    const float f = step - below;
    const vec4 at_min = elevation_step(elevation_texel(i), elevation_texel(j), f);
    const vec4 at_max = elevation_step(elevation_texel(i + 1u), elevation_texel(j + 1u), f);
    return mix(at_min, at_max, run.z);
}
#endif

void main() {
#ifdef ELEVATION_COLOR
    out_color = shade(elevation_color(frag_elevation, frag_run), frag_light.xy, frag_light.z);
#else
    out_color = frag_color;
#endif
}
"
);

pub(crate) const FILL_EXTRUSION: GlslSource = GlslSource {
    vertex: concat!(
        plain_vertex!(),
        r"
void main() {
    const FillExtrusionDrawableUBO drawable = drawableVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_base)
    const float base = max(props.base, 0.0);
#else
    const float base = max(unpack_mix_float(in_base, drawable.base_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_height)
    const float height = max(props.height, 0.0);
#else
    const float height = max(unpack_mix_float(in_height, drawable.height_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = clamp(unpack_mix_float(in_opacity, drawable.opacity_t), 0.0, 1.0) * props.opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#endif

#if defined(ELEVATION_COLOR)
    const vec4 color = in_color;
#elif defined(HAS_UNIFORM_u_color)
    const vec4 color = props.color;
#else
    const vec4 color = unpack_mix_color(in_color, drawable.color_t);
#endif

    const vec3 normal = vec3(0.0, 0.0, 1.0);
    const float t = 1.0;
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    const float ele = in_ground_height;
    const float z = t > 0.0 ? height + ele : base + ele - (base > 0.0 ? 0.0 : 10.0);
#else
    const float ele = 0.0;
    const float z = t > 0.0 ? height : base;
#endif
    gl_Position = projectTileFor3D(vec2(in_pos), z, projectionVector.elements[constant.ubo_index]);

    set_plain_color(color, light_of(normal, t, base, height), opacity, z - ele, drawable.color_t);
}
"
    ),
    fragment: PLAIN_FRAGMENT,
};

/// The body of the fill extrusion walls' vertex stages, which reads its
/// wall's corner, outline vertices and paint values from `in_pos`,
/// `in_outline_pos`, `in_decimals_ed`, `in_next_outline_pos`,
/// `in_next_decimals_ed`, `in_color`, `in_base`, `in_height` and
/// `in_opacity`.
macro_rules! fill_extrusion_wall_main {
    () => {
        r"

    const vec2 instancePos = vec2(in_outline_pos);
    const vec2 instanceDecimalsEd = vec2(in_decimals_ed);

    const FillExtrusionDrawableUBO drawable = drawableVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_base)
    const float base = max(props.base, 0.0);
#else
    const float base = max(unpack_mix_float(in_base, drawable.base_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_height)
    const float height = max(props.height, 0.0);
#else
    const float height = max(unpack_mix_float(in_height, drawable.height_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = clamp(unpack_mix_float(in_opacity, drawable.opacity_t), 0.0, 1.0) * props.opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#endif

#if defined(ELEVATION_COLOR)
    const vec4 color = in_color;
#elif defined(HAS_UNIFORM_u_color)
    const vec4 color = props.color;
#else
    const vec4 color = unpack_mix_color(in_color, drawable.color_t);
#endif
    bool isDiscarded = mod(instanceDecimalsEd.x, 2.0) > 0.0;
    if (isDiscarded) {
        gl_Position = vec4(0.0);
        frag_color = vec4(0.0);
        return;
    }

    const vec2 nextInstancePos = vec2(in_next_outline_pos);
    const vec2 nextInstanceDecimalsEd = vec2(in_next_decimals_ed);

    const vec2 p1 = instancePos;
    const vec2 p2 = nextInstancePos;
    const vec2 edgevector = normalize(p2 - p1);
    const vec2 own = vec2(-edgevector.y, edgevector.x);

    const vec3 normal = vec3(in_pos.x == 0.0 ? wall_normal(in_decimals_ed.x, own) : wall_normal(in_next_decimals_ed.x, own), 0.0);
    const float t = float(in_pos.y);
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    const float ele = in_ground_height;
    const float z = t > 0.0 ? height + ele : base + ele - (base > 0.0 ? 0.0 : 10.0);
#else
    const float ele = 0.0;
    const float z = t > 0.0 ? height : base;
#endif

    gl_Position = projectTileFor3D(in_pos.x == 0.0 ? p1 : p2, z, projectionVector.elements[constant.ubo_index]);

    set_plain_color(color, light_of(normal, t, base, height), opacity, z - ele, drawable.color_t);
"
    };
}

pub(crate) const FILL_EXTRUSION_INSTANCED: GlslSource = GlslSource {
    vertex: concat!(
        wall_normal!(),
        plain_vertex!(),
        r"
void main() {
",
        fill_extrusion_wall_main!(),
        r"}
"
    ),
    fragment: PLAIN_FRAGMENT,
};

/// The walls of the instanced walls as quads without vertex
/// inputs. A vertex reads its wall's outline vertices and paint values from
/// storage buffers, by its index.
pub(crate) const FILL_EXTRUSION_PULLED: GlslSource = GlslSource {
    vertex: concat!(
        wall_normal!(),
        plain_vertex!(),
        r"
void main() {
    // Four vertices a wall, in the order of the static quad's corners. The draw's
    // first wall is its instance index (`RenderStaticData::pulled_quads_segments`).
    const uint wall = uint(gl_InstanceIndex) + uint(gl_VertexIndex) / 4u;
    const uint corner = uint(gl_VertexIndex) % 4u;
    // The bucket's vertices, two words each: the position's x and y in the
    // halves of the first, decimals_ed's in those of the second.
    const uint pos = wallVertices.words[2u * wall];
    const uint decimals_ed = wallVertices.words[2u * wall + 1u];
    const uint next_pos = wallVertices.words[2u * wall + 2u];
    const uint next_decimals_ed = wallVertices.words[2u * wall + 3u];

    // What the instanced walls read as vertex inputs.
    const ivec2 in_pos = ivec2(corner < 2u ? 1 : 0, int(corner & 1u));
    const ivec2 in_outline_pos = ivec2(int(pos << 16u) >> 16, int(pos) >> 16);
    const uvec2 in_decimals_ed = uvec2(decimals_ed & 0xffffu, decimals_ed >> 16u);
    const ivec2 in_next_outline_pos = ivec2(int(next_pos << 16u) >> 16, int(next_pos) >> 16);
    const uvec2 in_next_decimals_ed = uvec2(next_decimals_ed & 0xffffu, next_decimals_ed >> 16u);
#ifdef TERRAIN
    // The height of the ground under the wall's polygon's centroid.
    const float in_ground_height = wallHeights.words[wall];
#endif

    // The wall's paint values are its outline vertex's.
    const uint paint_layout = drawableVector.elements[constant.ubo_index].paint_layout;
    const uint paint = wall * (paint_layout & 0x3fu);
#if !defined(HAS_UNIFORM_u_base)
    const uint base_at = paint + ((paint_layout >> 6u) & 0x3fu);
    const vec2 in_base = vec2(wallPaint.words[base_at], wallPaint.words[base_at + 1u]);
#endif
#if !defined(HAS_UNIFORM_u_height)
    const uint height_at = paint + ((paint_layout >> 12u) & 0x3fu);
    const vec2 in_height = vec2(wallPaint.words[height_at], wallPaint.words[height_at + 1u]);
#endif
#if !defined(HAS_UNIFORM_u_color)
    const uint color_at = paint + ((paint_layout >> 18u) & 0x3fu);
    const vec4 in_color = vec4(wallPaint.words[color_at], wallPaint.words[color_at + 1u],
                               wallPaint.words[color_at + 2u], wallPaint.words[color_at + 3u]);
#endif
#if !defined(HAS_UNIFORM_u_opacity)
    const uint opacity_at = paint + ((paint_layout >> 24u) & 0x3fu);
    const vec2 in_opacity = vec2(wallPaint.words[opacity_at], wallPaint.words[opacity_at + 1u]);
#endif
",
        fill_extrusion_wall_main!(),
        r"}
"
    ),
    fragment: PLAIN_FRAGMENT,
};

pub(crate) const FILL_EXTRUSION_PATTERN: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        r"
invariant gl_Position;

layout(location = 0) out vec4 frag_lighting;
layout(location = 1) out vec2 frag_pos_a;
layout(location = 2) out vec2 frag_pos_b;

#if !defined(HAS_UNIFORM_u_pattern_from)
layout(location = 3) flat out vec4 frag_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
layout(location = 4) flat out vec4 frag_pattern_to;
#endif

void main() {
    const FillExtrusionDrawableUBO drawable = drawableVector.elements[constant.ubo_index];
    const FillExtrusionTilePropsUBO tileProps = tilePropsVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_base)
    const float base = max(props.base, 0.0);
#else
    const float base = max(unpack_mix_float(in_base, drawable.base_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_height)
    const float height = max(props.height, 0.0);
#else
    const float height = max(unpack_mix_float(in_height, drawable.height_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = clamp(unpack_mix_float(in_opacity, drawable.opacity_t), 0.0, 1.0) * props.opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#endif

    const vec3 normal = vec3(0.0, 0.0, 1.0);
    const float t = 1.0;
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    const float ele = in_ground_height;
    const float z = t > 0.0 ? height + ele : base + ele - (base > 0.0 ? 0.0 : 10.0);
#else
    const float z = t > 0.0 ? height : base;
#endif
    gl_Position = projectTileFor3D(vec2(in_pos), z, projectionVector.elements[constant.ubo_index]);

#if defined(HAS_UNIFORM_u_pattern_from)
    const vec4 pattern_from = tileProps.pattern_from;
#else
    const vec4 pattern_from = in_pattern_from;
    frag_pattern_from = in_pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    const vec4 pattern_to = tileProps.pattern_to;
#else
    const vec4 pattern_to = in_pattern_to;
    frag_pattern_to = in_pattern_to;
#endif

    const vec2 pattern_tl_a = pattern_from.xy;
    const vec2 pattern_br_a = pattern_from.zw;
    const vec2 pattern_tl_b = pattern_to.xy;
    const vec2 pattern_br_b = pattern_to.zw;

#if defined(HAS_UNIFORM_u_pattern_pixel_ratio)
    const float pixel_ratio_a = tileProps.pixel_ratio_from;
    const float pixel_ratio_b = tileProps.pixel_ratio_to;
#else
    const float pixel_ratio_a = in_pattern_pixel_ratio.x;
    const float pixel_ratio_b = in_pattern_pixel_ratio.x;
#endif
    const float tileZoomRatio = drawable.tile_ratio;
    const float fromScale = props.from_scale;
    const float toScale = props.to_scale;

    const vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    const vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

    const vec2 pos = vec2(in_pos); // extrusion top

    vec4 lighting = vec4(0.0, 0.0, 0.0, 1.0);
    float directional = clamp(dot(normal, props.light_position), 0.0, 1.0);
    directional = mix((1.0 - props.light_intensity), max((0.5 + props.light_intensity), 1.0), directional);

    if (normal.z == 0.0) {
        // This avoids another branching statement, but multiplies by a constant of 0.84 if no
        // vertical gradient, and otherwise calculates the gradient based on base + height
        // TODO: If we're optimizing to the level of avoiding branches, we should pre-compute
        //       the square root when height is a uniform.
        const float fMin = mix(0.7, 0.98, 1.0 - props.light_intensity);
        const float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        directional *= (1.0 - props.vertical_gradient) + (props.vertical_gradient * factor);    }

    lighting.rgb += clamp(directional * props.light_color, mix(vec3(0.0), vec3(0.3), 1.0 - props.light_color), vec3(1.0));
    lighting *= opacity;

    frag_lighting = lighting;
    frag_pos_a = get_pattern_pos(drawable.pixel_coord_upper, drawable.pixel_coord_lower, fromScale * display_size_a, tileZoomRatio, pos);
    frag_pos_b = get_pattern_pos(drawable.pixel_coord_upper, drawable.pixel_coord_lower, toScale * display_size_b, tileZoomRatio, pos);

#if !defined(HAS_UNIFORM_u_pattern_from)
    frag_pattern_from = in_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
    frag_pattern_to = in_pattern_to;
#endif
}
",
    ),
    fragment: r"

layout(location = 0) in vec4 frag_lighting;
layout(location = 1) in vec2 frag_pos_a;
layout(location = 2) in vec2 frag_pos_b;

#if !defined(HAS_UNIFORM_u_pattern_from)
layout(location = 3) flat in vec4 frag_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
layout(location = 4) flat in vec4 frag_pattern_to;
#endif

layout(location = 0) out vec4 out_color;

void main() {

    const FillExtrusionTilePropsUBO tileProps = tilePropsVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_pattern_from)
    const vec4 pattern_from = tileProps.pattern_from;
#else
    const vec4 pattern_from = frag_pattern_from;
#endif
#if defined(HAS_UNIFORM_u_pattern_to)
    const vec4 pattern_to = tileProps.pattern_to;
#else
    const vec4 pattern_to = frag_pattern_to;
#endif

    const vec2 pattern_tl_a = pattern_from.xy;
    const vec2 pattern_br_a = pattern_from.zw;
    const vec2 pattern_tl_b = pattern_to.xy;
    const vec2 pattern_br_b = pattern_to.zw;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (props.fade < 1.0) {
        const vec2 imagecoord = mod(frag_pos_a, 1.0);
        const vec2 pos = atlas_pos(pattern_tl_a / tileProps.texsize, (pattern_br_a - pattern_tl_a) / tileProps.texsize * imagecoord);
        color1 = texture(sampler2D(image_texture, image_sampler), pos);
    }
    vec4 color2 = vec4(0.0);
    if (props.fade > 0.0) {
        const vec2 imagecoord_b = mod(frag_pos_b, 1.0);
        const vec2 pos2 = atlas_pos(pattern_tl_b / tileProps.texsize, (pattern_br_b - pattern_tl_b) / tileProps.texsize * imagecoord_b);
        color2 = texture(sampler2D(image_texture, image_sampler), pos2);
    }

    out_color = mix(color1, color2, props.fade) * frag_lighting;
}
",
};

pub(crate) const FILL_EXTRUSION_PATTERN_INSTANCED: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        wall_normal!(),
        r"
invariant gl_Position;

layout(location = 0) out vec4 frag_lighting;
layout(location = 1) out vec2 frag_pos_a;
layout(location = 2) out vec2 frag_pos_b;

#if !defined(HAS_UNIFORM_u_pattern_from)
layout(location = 3) flat out vec4 frag_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
layout(location = 4) flat out vec4 frag_pattern_to;
#endif

void main() {
    const vec2 instancePos = vec2(in_outline_pos);
    const vec2 instanceDecimalsEd = vec2(in_decimals_ed);

    const FillExtrusionDrawableUBO drawable = drawableVector.elements[constant.ubo_index];
    const FillExtrusionTilePropsUBO tileProps = tilePropsVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_base)
    const float base = max(props.base, 0.0);
#else
    const float base = max(unpack_mix_float(in_base, drawable.base_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_height)
    const float height = max(props.height, 0.0);
#else
    const float height = max(unpack_mix_float(in_height, drawable.height_t), 0.0);
#endif

#if defined(HAS_UNIFORM_u_opacity)
    const float opacity = props.opacity;
#else
    const float opacity = clamp(unpack_mix_float(in_opacity, drawable.opacity_t), 0.0, 1.0) * props.opacity;
    // An extrusion at 0 draws nothing, so it hides nothing behind it.
    if (opacity <= 0.0) {
        gl_Position = vec4(0.0);
        return;
    }
#endif
    bool isDiscarded = mod(instanceDecimalsEd.x, 2.0) > 0.0;
    if (isDiscarded) {
        gl_Position = vec4(0.0);
        return;
    }

    const vec2 nextInstancePos = vec2(in_next_outline_pos);
    const vec2 nextInstanceDecimalsEd = vec2(in_next_decimals_ed);

    const vec2 p1 = instancePos;
    const vec2 p2 = nextInstancePos;
    const vec2 edgevector = normalize(p2 - p1);
    const vec2 own = vec2(-edgevector.y, edgevector.x);

    const vec3 normal = vec3(in_pos.x == 0.0 ? wall_normal(in_decimals_ed.x, own) : wall_normal(in_next_decimals_ed.x, own), 0.0);
    const float edgedistance = in_pos.x == 0.0 ? nextInstanceDecimalsEd.y : instanceDecimalsEd.y;
    const float t = float(in_pos.y);
    // Over terrain, the extrusion stands on the ground under its polygon's
    // centroid, its base 10 m lower where it is at the ground, so that it
    // meets a slope.
#ifdef TERRAIN
    const float ele = in_ground_height;
    const float z = t > 0.0 ? height + ele : base + ele - (base > 0.0 ? 0.0 : 10.0);
#else
    const float z = t > 0.0 ? height : base;
#endif

    gl_Position = projectTileFor3D(in_pos.x == 0.0 ? p1 : p2, z, projectionVector.elements[constant.ubo_index]);

#if defined(HAS_UNIFORM_u_pattern_from)
    const vec4 pattern_from = tileProps.pattern_from;
#else
    const vec4 pattern_from = in_pattern_from;
    frag_pattern_from = in_pattern_from;
#endif

#if defined(HAS_UNIFORM_u_pattern_to)
    const vec4 pattern_to = tileProps.pattern_to;
#else
    const vec4 pattern_to = in_pattern_to;
    frag_pattern_to = in_pattern_to;
#endif

    const vec2 pattern_tl_a = pattern_from.xy;
    const vec2 pattern_br_a = pattern_from.zw;
    const vec2 pattern_tl_b = pattern_to.xy;
    const vec2 pattern_br_b = pattern_to.zw;

#if defined(HAS_UNIFORM_u_pattern_pixel_ratio)
    const float pixel_ratio_a = tileProps.pixel_ratio_from;
    const float pixel_ratio_b = tileProps.pixel_ratio_to;
#else
    const float pixel_ratio_a = in_pattern_pixel_ratio.x;
    const float pixel_ratio_b = in_pattern_pixel_ratio.x;
#endif
    const float tileZoomRatio = drawable.tile_ratio;
    const float fromScale = props.from_scale;
    const float toScale = props.to_scale;

    const vec2 display_size_a = (pattern_br_a - pattern_tl_a) / pixel_ratio_a;
    const vec2 display_size_b = (pattern_br_b - pattern_tl_b) / pixel_ratio_b;

    const vec2 pos = vec2(edgedistance, z * drawable.height_factor); // extrusion side

    vec4 lighting = vec4(0.0, 0.0, 0.0, 1.0);
    float directional = clamp(dot(normal, props.light_position), 0.0, 1.0);
    directional = mix((1.0 - props.light_intensity), max((0.5 + props.light_intensity), 1.0), directional);

    if (normal.z == 0.0) {
        // This avoids another branching statement, but multiplies by a constant of 0.84 if no
        // vertical gradient, and otherwise calculates the gradient based on base + height
        // TODO: If we're optimizing to the level of avoiding branches, we should pre-compute
        //       the square root when height is a uniform.
        const float fMin = mix(0.7, 0.98, 1.0 - props.light_intensity);
        const float factor = clamp((t + base) * pow(height / 150.0, 0.5), fMin, 1.0);
        directional *= (1.0 - props.vertical_gradient) + (props.vertical_gradient * factor);
    }

    lighting.rgb += clamp(directional * props.light_color, mix(vec3(0.0), vec3(0.3), 1.0 - props.light_color), vec3(1.0));
    lighting *= opacity;

    frag_lighting = lighting;
    frag_pos_a = get_pattern_pos(drawable.pixel_coord_upper, drawable.pixel_coord_lower, fromScale * display_size_a, tileZoomRatio, pos);
    frag_pos_b = get_pattern_pos(drawable.pixel_coord_upper, drawable.pixel_coord_lower, toScale * display_size_b, tileZoomRatio, pos);

#if !defined(HAS_UNIFORM_u_pattern_from)
    frag_pattern_from = in_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
    frag_pattern_to = in_pattern_to;
#endif
}
",
    ),
    fragment: r"

layout(location = 0) in vec4 frag_lighting;
layout(location = 1) in vec2 frag_pos_a;
layout(location = 2) in vec2 frag_pos_b;

#if !defined(HAS_UNIFORM_u_pattern_from)
layout(location = 3) flat in vec4 frag_pattern_from;
#endif

#if !defined(HAS_UNIFORM_u_pattern_to)
layout(location = 4) flat in vec4 frag_pattern_to;
#endif

layout(location = 0) out vec4 out_color;

void main() {

    const FillExtrusionTilePropsUBO tileProps = tilePropsVector.elements[constant.ubo_index];

#if defined(HAS_UNIFORM_u_pattern_from)
    const vec4 pattern_from = tileProps.pattern_from;
#else
    const vec4 pattern_from = frag_pattern_from;
#endif
#if defined(HAS_UNIFORM_u_pattern_to)
    const vec4 pattern_to = tileProps.pattern_to;
#else
    const vec4 pattern_to = frag_pattern_to;
#endif

    const vec2 pattern_tl_a = pattern_from.xy;
    const vec2 pattern_br_a = pattern_from.zw;
    const vec2 pattern_tl_b = pattern_to.xy;
    const vec2 pattern_br_b = pattern_to.zw;

    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (props.fade < 1.0) {
        const vec2 imagecoord = mod(frag_pos_a, 1.0);
        const vec2 pos = atlas_pos(pattern_tl_a / tileProps.texsize, (pattern_br_a - pattern_tl_a) / tileProps.texsize * imagecoord);
        color1 = texture(sampler2D(image_texture, image_sampler), pos);
    }
    vec4 color2 = vec4(0.0);
    if (props.fade > 0.0) {
        const vec2 imagecoord_b = mod(frag_pos_b, 1.0);
        const vec2 pos2 = atlas_pos(pattern_tl_b / tileProps.texsize, (pattern_br_b - pattern_tl_b) / tileProps.texsize * imagecoord_b);
        color2 = texture(sampler2D(image_texture, image_sampler), pos2);
    }

    out_color = mix(color1, color2, props.fade) * frag_lighting;
}
",
};
