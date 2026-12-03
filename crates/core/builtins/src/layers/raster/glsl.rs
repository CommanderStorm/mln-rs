//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the rasters'
//! program.

use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

pub(crate) const RASTER: GlslSource = GlslSource {
    vertex: r"

MLN_LOC(0) out highp vec3 v_pos0;
MLN_LOC(1) out highp vec3 v_pos1;
// How much of the parent's image shows, and the fading opacity.
MLN_LOC(2) out vec2 v_fade;

void main() {
    // The vertices span the unit square, which the warp puts on the quad
    // of the corners: blended from the projective warp towards the
    // bilinear one, whose homogeneous denominator is one at the top left.
    vec2 fractional = vec2(a_pos) / 8192.0;
    vec2 top_left = props.coords_top.xy;
    vec2 top_right = props.coords_top.zw;
    vec2 bottom_left = props.coords_bottom.xy;
    vec2 bottom_right = props.coords_bottom.zw;
    vec2 bilinear = mix(mix(top_left, top_right, fractional.x), mix(bottom_left, bottom_right, fractional.x), fractional.y);
    float denominator = dot(props.image_warp.xy, fractional) + 1.0;
    vec2 across_top = top_right - top_left + props.image_warp.x * top_right;
    vec2 down_left = bottom_left - top_left + props.image_warp.y * bottom_left;
    vec2 projective = (across_top * fractional.x + down_left * fractional.y + top_left) / denominator;
    vec2 position = mix(projective, bilinear, props.image_warp.z);
    gl_Position = projectTile(position, position);

    // We are using Int16 for texture position coordinates to give us enough precision for
    // fractional coordinates. We use 8192 to scale the texture coordinates in the buffer
    // as an arbitrarily high number to preserve adequate precision when rendering.
    // This is also the same value as the EXTENT we are using for our tile buffer pos coordinates,
    // so math for modifying either is consistent.
    vec2 position0 = (((vec2(a_texture_pos) / 8192.0) - 0.5) / props.buffer_scale) + 0.5;
    vec2 position1 = (position0 * MLN_ELEM(drawableVector).scale_parent) + MLN_ELEM(drawableVector).tl_parent;
    // The texture coordinates weighted by the reciprocal of the
    // denominator, blended as the position is, interpolate projectively.
    float weight = mix(1.0 / denominator, 1.0, props.image_warp.z);
    v_pos0 = vec3(position0 * weight, weight);
    v_pos1 = vec3(position1 * weight, weight);
    v_fade = vec2(MLN_ELEM(drawableVector).fade_t, MLN_ELEM(drawableVector).fade_opacity);
}
",
    fragment: r"

MLN_LOC(0) in highp vec3 v_pos0;
MLN_LOC(1) in highp vec3 v_pos1;
MLN_LOC(2) in vec2 v_fade;

void main() {
    // read and cross-fade colors from the main and parent tiles
    vec4 color0 = texture(u_image0, v_pos0.xy / v_pos0.z);
    vec4 color1 = texture(u_image1, v_pos1.xy / v_pos1.z);
    // Premultiplied colors blend, and the blend's color is then unpremultiplied.
    vec4 color = mix(color0, color1, v_fade.x);
    if (color.a > 0.0) {
        color.rgb = color.rgb / color.a;
    }
    color.a *= props.opacity * v_fade.y;
    vec3 rgb = color.rgb;

    // spin
    rgb = vec3(
        dot(rgb, props.spin_weights.xyz),
        dot(rgb, props.spin_weights.zxy),
        dot(rgb, props.spin_weights.yzx));

    // saturation
    float average = (color.r + color.g + color.b) / 3.0;
    rgb += (average - rgb) * props.saturation_factor;

    // contrast
    rgb = (rgb - 0.5) * props.contrast_factor + 0.5;

    // brightness
    vec3 high_vec = vec3(props.brightness_low, props.brightness_low, props.brightness_low);
    vec3 low_vec = vec3(props.brightness_high, props.brightness_high, props.brightness_high);

    fragColor = vec4(mix(high_vec, low_vec, rgb) * color.a, color.a);
}
",
};

pub(crate) const RASTER_ES: GlslEsSource = RASTER.es(&GlslEsDeclarations::DEFAULT);
