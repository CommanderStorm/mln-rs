//! The GLSL (for Vulkan, D3D12, OpenGL, and OpenGL ES) of the backgrounds'
//! programs.

use mln_gfx::shaders::source::{GlslEsDeclarations, GlslEsSource, GlslSource};

use crate::layers::pattern::glsl::pattern_pos;

pub(crate) const BACKGROUND: GlslSource = GlslSource {
    vertex: r"

void main() {
#ifndef MLN_GL
    const BackgroundDrawableUBO drawable = MLN_ELEM(drawableVector);
#endif

    gl_Position = projectTile(vec2(a_pos), vec2(a_pos));
}
",
    fragment: r"
void main() {
    fragColor = props.color * props.opacity;
}
",
};

pub(crate) const BACKGROUND_ES: GlslEsSource = BACKGROUND.es(&GlslEsDeclarations::DEFAULT);

pub(crate) const BACKGROUND_PATTERN: GlslSource = GlslSource {
    vertex: concat!(
        pattern_pos!(),
        r"

MLN_LOC(0) out mediump vec2 v_pos_a;
MLN_LOC(1) out mediump vec2 v_pos_b;

void main() {
    v_pos_a = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper,
                              MLN_ELEM(drawableVector).pixel_coord_lower,
                              props.scale_a * props.pattern_size_a,
                              MLN_ELEM(drawableVector).tile_units_to_pixels,
                              vec2(a_pos));
    v_pos_b = get_pattern_pos(MLN_ELEM(drawableVector).pixel_coord_upper,
                              MLN_ELEM(drawableVector).pixel_coord_lower,
                              props.scale_b * props.pattern_size_b,
                              MLN_ELEM(drawableVector).tile_units_to_pixels,
                              vec2(a_pos));

    gl_Position = projectTile(vec2(a_pos), vec2(a_pos));
}
",
    ),
    fragment: r"
MLN_LOC(0) in mediump vec2 v_pos_a;
MLN_LOC(1) in mediump vec2 v_pos_b;

void main() {
    // A crossfade at 0 or 1 shows one pattern, so skip the other.
    vec4 color1 = vec4(0.0);
    if (props.mix < 1.0) {
        vec2 imagecoord = mod(v_pos_a, 1.0);
        highp vec2 pos = atlas_pos(props.pattern_tl_a / props.texsize, (props.pattern_br_a - props.pattern_tl_a) / props.texsize * imagecoord);
        color1 = texture(u_image, pos);
    }
    vec4 color2 = vec4(0.0);
    if (props.mix > 0.0) {
        vec2 imagecoord_b = mod(v_pos_b, 1.0);
        highp vec2 pos2 = atlas_pos(props.pattern_tl_b / props.texsize, (props.pattern_br_b - props.pattern_tl_b) / props.texsize * imagecoord_b);
        color2 = texture(u_image, pos2);
    }

    fragColor = mix(color1, color2, props.mix) * props.opacity;
}
",
};

pub(crate) const BACKGROUND_PATTERN_ES: GlslEsSource = BACKGROUND_PATTERN.es(&GlslEsDeclarations::DEFAULT);
