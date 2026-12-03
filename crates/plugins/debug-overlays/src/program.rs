//! The program both overlays draw with: solid-colored triangles whose
//! vertices are in logical pixels from the view's top-left corner.

use mln_plugin::{
    AttributeDesc, AttributeFormat, GlslEsSource, GlslSource, Host, MslSource, Program, ProgramDesc, ProjectionMode,
    Result, ShaderStages, WgslSource,
};

const WGSL_VERTEX: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    // `units_to_pixels` is half the view's size in logical pixels, its y
    // negated: down the view is down clip space.
    out.position = vec4<f32>(in.pos / paintParams.units_to_pixels + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.color = in.color;
    return out;
}
";

const WGSL_FRAGMENT: &str = r"
struct FragmentInput {
    @location(0) color: vec4<f32>,
};

@fragment
fn main(in: FragmentInput) -> @location(0) vec4<f32> {
    return in.color;
}
";

const GLSL_VERTEX: &str = r"
MLN_LOC(0) out highp vec4 v_color;

void main() {
    // `units_to_pixels` is half the view's size in logical pixels, its y
    // negated: down the view is down clip space.
    gl_Position = vec4(a_pos / paintParams.units_to_pixels + vec2(-1.0, 1.0), 0.0, 1.0);
    v_color = a_color;
}
";

const GLSL_FRAGMENT: &str = r"
MLN_LOC(0) in highp vec4 v_color;

void main() {
    fragColor = v_color;
}
";

const MSL: &str = r"
struct FragmentStage {
    float4 position [[position, invariant]];
    float4 color;
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    // `units_to_pixels` is half the view's size in logical pixels, its y
    // negated: down the view is down clip space.
    return {
        .position = float4(vertx.pos / paintParams.units_to_pixels + float2(-1.0, 1.0), 0.0, 1.0),
        .color = vertx.color,
    };
}

half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    return half4(in.color);
}
";

pub(crate) fn create_program(host: &Host<'_>, name: &str) -> Result<Program> {
    let attributes =
        [AttributeDesc::new("pos", AttributeFormat::Float2), AttributeDesc::new("color", AttributeFormat::Float4)];
    host.create_program(&ProgramDesc {
        name,
        buffers: &[],
        paint_params: Some(ShaderStages::Vertex),
        projection: ProjectionMode::None,
        attributes: &attributes,
        instance_attributes: &[],
        textures: &[],
        properties: &[],
        wgsl: Some(WgslSource { vertex: WGSL_VERTEX, fragment: WGSL_FRAGMENT, prelude: "" }),
        msl: Some(MslSource {
            vertex_main_function: "vertexMain",
            fragment_main_function: "fragmentMain",
            source: MSL,
            fast_math: true,
        }),
        glsl: Some(GlslSource { vertex: GLSL_VERTEX, fragment: GLSL_FRAGMENT }),
        glsl_es: Some(GlslEsSource {
            vertex: GLSL_VERTEX,
            fragment: GLSL_FRAGMENT,
            member_precisions: &[],
            attribute_precisions: &[],
            highp_samplers: &[],
        }),
    })
}
