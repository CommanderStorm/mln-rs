//! Standalone dynamically-loaded test plugin compiled as a `cdylib` for both
//! native shared libraries (`.dylib`/`.so`/`.dll`) and standalone
//! `wasm32-unknown-unknown` `.wasm` modules.
//!
//! Zero dependency on `mln_engine`, `mln_style`, `mln_gfx`, or
//! `libmaplibre_native_c`.
//!
//! Registers:
//! - Layer plugin `"test.dynamic-layer"` (`GEOMETRY_TILES`, draws a fullscreen
//!   quad in the configured RGBA color—defaulting to green `[0, 1, 0, 1]`—for
//!   any tile with at least one feature).
//! - Expression plugin `"test.double"` (`(number) -> number`, `x * 2.0`).
//! - Expression plugin `"test.config-tag"` (`() -> string`, returns the `"tag"`
//!   string from the plugin's JSON config, or `"default"`).
//! - Projection plugin `"test:dynamic-planar"` (planar CRS on `[-90, 90]`,
//!   origin `(-90, 90)`, extent `180`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use mln_plugin::{
    AttributeDesc, AttributeFormat, Color, ColorMode, CrsPoint, CullFaceMode, DepthMode, DrawMode, DrawOptions,
    DrawRange, Draws, Error, EvaluateCx, EvaluatedLayer, Evaluation, ExprArg, ExprEvalCx, ExprOverloadDesc, ExprParams,
    ExprType, ExprValue, ExpressionPlugin, GlslEsSource, GlslSource, Host, LatLng, LayerDesc, LayerInput,
    LayerInstance, LayerPlugin, Mesh, MeshDesc, MslSource, PrepareCx, Program, ProgramDesc, ProjectionDesc,
    ProjectionMode, ProjectionPlugin, RenderPasses, Result, TileBuildCx, TileCx, TileGeometryBuilder, TileMatrixSet,
    VertexAttribute, VertexBinding, WgslSource,
};
use mln_plugin_c::PluginRegistrar;

// ---------------------------------------------------------------------------
// Shaders (WGSL, MSL, GLSL 450, GLSL ES 3.00)
// ---------------------------------------------------------------------------

const WGSL_VERTEX: &str = r"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(in.pos, 0.0, 1.0);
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
    gl_Position = vec4(a_pos, 0.0, 1.0);
    v_color = a_color;
}
";

const GLSL_FRAGMENT: &str = r"
MLN_LOC(0) in highp vec4 v_color;

void main() {
    fragColor = v_color;
}
";

const MSL_SOURCE: &str = r"
struct FragmentStage {
    float4 position [[position, invariant]];
    float4 color;
};

FragmentStage vertex vertexMain(thread const VertexStage vertx [[stage_in]] MLN_VERTEX_BINDINGS) {
    return {
        .position = float4(vertx.pos, 0.0, 1.0),
        .color = vertx.color,
    };
}

half4 fragment fragmentMain(FragmentStage in [[stage_in]] MLN_FRAGMENT_BINDINGS) {
    return half4(in.color);
}
";

// ---------------------------------------------------------------------------
// 1. Layer plugin: `"test.dynamic-layer"`
// ---------------------------------------------------------------------------

struct DynamicLayerPlugin {
    color: Color,
    program: Option<Program>,
}

struct DynamicLayerInstance {
    program: Program,
}

struct DynamicTileResources {
    mesh: Mesh,
}

const VERTEX_STRIDE: u32 = 24; // [f32; 2] pos + [f32; 4] premultiplied rgba

fn push_vertex(out: &mut Vec<u8>, pos: [f32; 2], color: [f32; 4]) {
    for v in pos {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for c in color {
        out.extend_from_slice(&c.to_le_bytes());
    }
}

impl LayerPlugin for DynamicLayerPlugin {
    type Instance = DynamicLayerInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc::new("test.dynamic-layer", LayerInput::GeometryTiles)
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        let attributes =
            [AttributeDesc::new("pos", AttributeFormat::Float2), AttributeDesc::new("color", AttributeFormat::Float4)];
        let program = host.create_program(&ProgramDesc {
            name: "test.dynamic-layer.program",
            buffers: &[],
            paint_params: None,
            projection: ProjectionMode::None,
            attributes: &attributes,
            instance_attributes: &[],
            textures: &[],
            properties: &[],
            wgsl: Some(WgslSource { vertex: WGSL_VERTEX, fragment: WGSL_FRAGMENT, prelude: "" }),
            msl: Some(MslSource {
                vertex_main_function: "vertexMain",
                fragment_main_function: "fragmentMain",
                source: MSL_SOURCE,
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
        })?;
        self.program = Some(program);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program =
            self.program.clone().ok_or_else(|| Error::invalid_state("test.dynamic-layer program not initialized"))?;
        Ok(DynamicLayerInstance { program })
    }

    fn build_tile_geometry(&self, cx: &mut TileBuildCx<'_>, out: &mut TileGeometryBuilder<'_>) -> Result<()> {
        if cx.feature_count() == 0 {
            return Ok(());
        }
        let _ = cx.load_feature(0)?;
        cx.index_current_feature()?;

        let rgba = self.color.to_premultiplied();
        let mut vertices = Vec::with_capacity(4 * VERTEX_STRIDE as usize);
        push_vertex(&mut vertices, [-1.0, -1.0], rgba);
        push_vertex(&mut vertices, [1.0, -1.0], rgba);
        push_vertex(&mut vertices, [1.0, 1.0], rgba);
        push_vertex(&mut vertices, [-1.0, 1.0], rgba);

        out.add_vertices(&vertices, 4, VERTEX_STRIDE)?;
        out.add_indexes(&[0, 1, 2, 0, 2, 3])?;
        out.add_draw_range(DrawRange::indexes(6))?;
        Ok(())
    }
}

impl LayerInstance for DynamicLayerInstance {
    type TileResources = DynamicTileResources;

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::TRANSLUCENT)
    }

    fn create_tile_resources(
        &mut self,
        cx: &mut TileCx<'_>,
        _previous: Option<&mut Self::TileResources>,
    ) -> Result<Option<Self::TileResources>> {
        let tile = cx.tile();
        let Some(geom) = tile.geometry() else {
            return Ok(None);
        };
        let vertex_count = geom.vertex_count(0);
        if vertex_count == 0 {
            return Ok(None);
        }
        let Some(vb) = tile.geometry_vertices(0) else {
            return Ok(None);
        };
        let Some(ib) = tile.geometry_indexes(0) else {
            return Ok(None);
        };
        let ranges = geom.draw_ranges();
        let attrs = [
            VertexAttribute::new("pos", AttributeFormat::Float2, 0),
            VertexAttribute::new("color", AttributeFormat::Float4, 8),
        ];
        let bindings = [VertexBinding { buffer: &vb, stride: VERTEX_STRIDE, first_vertex: 0, attributes: &attrs }];
        let variant = cx.projection_variant();
        let mut res = cx.resources();
        let mesh = res.create_mesh(&MeshDesc {
            program: &self.program,
            projection_variant: variant,
            extra_defines: &[],
            paint_attributes: None,
            color_mode: ColorMode::AlphaBlended,
            cull_face_mode: CullFaceMode::DISABLED,
            draw_mode: DrawMode::Triangles,
            vertex_bindings: &bindings,
            vertex_count,
            instance_bindings: &[],
            indexes: &ib,
            ranges: &ranges,
            textures: &[],
        })?;
        Ok(Some(DynamicTileResources { mesh }))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        let tile_ids: Vec<_> = cx.tiles().map(|t| t.id()).collect();
        let mut main = draws.main();
        for tile_id in tile_ids {
            if let Some(tile_res) = cx.tile_resources_mut(tile_id) {
                let options =
                    DrawOptions { order: tile_res.mesh.seq(), opaque: false, depth: DepthMode::Off, clip: false };
                let _ = main.push(&tile_res.mesh, options, &[]);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Expression plugins: `"test.double"` and `"test.config-tag"`
// ---------------------------------------------------------------------------

struct DoubleExpr;

impl ExpressionPlugin for DoubleExpr {
    fn name(&self) -> &'static str {
        "test.double"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(ExprParams::Fixed(vec![ExprType::Number]), ExprType::Number)]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> core::result::Result<ExprValue, String> {
        let [ExprArg::Number(x)] = args else {
            return Err("test.double expects one number argument".to_owned());
        };
        Ok(ExprValue::Number(x * 2.0))
    }
}

struct ConfigTagExpr {
    tag: String,
}

impl ExpressionPlugin for ConfigTagExpr {
    fn name(&self) -> &'static str {
        "test.config-tag"
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![ExprOverloadDesc::new(ExprParams::Fixed(Vec::new()), ExprType::String)]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        args: &[ExprArg<'_>],
        _cx: &ExprEvalCx<'_>,
    ) -> core::result::Result<ExprValue, String> {
        if !args.is_empty() {
            return Err("test.config-tag takes no arguments".to_owned());
        }
        Ok(ExprValue::String(self.tag.clone()))
    }
}

// ---------------------------------------------------------------------------
// 3. Projection plugin: `"test:dynamic-planar"`
// ---------------------------------------------------------------------------

struct DynamicPlanarProjection;

impl ProjectionPlugin for DynamicPlanarProjection {
    fn desc(&self) -> ProjectionDesc<'_> {
        ProjectionDesc::new("test:dynamic-planar", TileMatrixSet::new(CrsPoint::new(-90.0, 90.0), 180.0), [-90.0, 90.0])
    }

    fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
        Some(CrsPoint::new(coord.longitude, coord.latitude))
    }

    fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
        Some(LatLng::new(point.y, point.x))
    }
}

// ---------------------------------------------------------------------------
// Plugin entry point
// ---------------------------------------------------------------------------

fn parse_config(registrar: &PluginRegistrar<'_>) -> Result<(Color, String)> {
    let mut color = Color::rgba(0.0, 1.0, 0.0, 1.0);
    let mut tag = "default".to_owned();
    if let Some(value) = registrar.config_json()? {
        if let Some(arr) = value.get("color").and_then(serde_json::Value::as_array) {
            if arr.len() != 4 {
                return Err(Error::invalid_argument("config.color must be an array of 4 numbers"));
            }
            let r = arr[0].as_f64().ok_or_else(|| Error::invalid_argument("config.color[0] must be a number"))? as f32;
            let g = arr[1].as_f64().ok_or_else(|| Error::invalid_argument("config.color[1] must be a number"))? as f32;
            let b = arr[2].as_f64().ok_or_else(|| Error::invalid_argument("config.color[2] must be a number"))? as f32;
            let a = arr[3].as_f64().ok_or_else(|| Error::invalid_argument("config.color[3] must be a number"))? as f32;
            color = Color::rgba(r, g, b, a);
        }
        if let Some(t) = value.get("tag").and_then(serde_json::Value::as_str) {
            tag = t.to_owned();
        }
    }
    Ok((color, tag))
}

fn register_dynamic_test_plugin(registrar: &mut PluginRegistrar<'_>) -> Result<()> {
    let (color, tag) = parse_config(registrar)?;
    registrar.register_layer(DynamicLayerPlugin { color, program: None })?;
    registrar.register_expression(DoubleExpr)?;
    registrar.register_expression(ConfigTagExpr { tag })?;
    registrar.register_projection(DynamicPlanarProjection)?;
    Ok(())
}

mln_plugin_c::export_plugin!(register_dynamic_test_plugin);
