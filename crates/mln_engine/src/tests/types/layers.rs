//! The tests' own layer types: render halves of the specification's layer
//! types, whose style halves are `mln_style`'s, so that the tests' styles
//! parse as they are. Each draws one color: a geometry layer a quad at each
//! of its features' points, a raster or raster-dem layer and a background
//! each tile's square. A symbol layer asks for the glyphs of its text and its
//! icons, as the built-in type does, and doesn't place. They meet terrain, blend, turn with the map and read
//! feature state as the built-in types do as far as the engine's tests need,
//! and no further: what the built-in types draw is their own tests'.

use std::marker::PhantomData;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use mln_gfx::shaders::block::uniform_block;
use mln_gfx::shaders::program::{Program, ProgramBuffer, Projection, Stages};
use mln_gfx::shaders::source::{Sources, WgslSource};
use mln_gfx::{AttributeDataType, ColorMode, CullFaceMode, DepthMaskType, DrawMode};
use mln_style::error::Error;
use mln_style::expression::functions::RegisterError;
use mln_style::expression::{Dependency, EvaluationContext};
use mln_style::feature::GeometryTileFeature;
use mln_style::layer::{PaintSet, StyleLayerType};
use mln_style::layers::{
    Background, Circle, ColorRelief, Fill, FillExtrusion, Heatmap, Hillshade, Line, Raster, Symbol,
};
use mln_style::range::Range;
use mln_style::types::{HillshadeIlluminationAnchorType, TranslateAnchorType};

use crate::RegistryBuilder;
use crate::draw::POS;
use crate::draw::draws::{Depth, Draw, Draws, LayerFrame};
use crate::draw::indexes::DrawIndexes;
use crate::draw::objects::{DrawGeometry, Mesh, MeshDesc, Textures, raw_vertices};
use crate::draw::projection::{TileTransform, tile_projection};
use crate::draw::range::DrawRange;
use crate::draw::vertex::VertexBinding;
use crate::draw::vertex_attribute::Uniforms;
use crate::image::image_store::ImageType;
use crate::layer::bucket::{Bucket, Upload};
use crate::layer::bucket_geometry::{GeometryVec, bucket_indexes, bucket_vertices};
use crate::layer::layer_type::EvaluatedLayer;
use crate::layer::layout::{BuildCx, Layout, LayoutCx};
use crate::layer::paint_property_binder::{LayerBinders, PaintBinders};
use crate::layer::render_layer::{EvaluateCx, Evaluation, Layer, LayerValues, OnTerrain, PrepareCx, TileCx, UpdateCx};
use crate::layer::tile_input::{Features, NoTiles, TileData};
use crate::render::static_data::RenderStaticData;
use crate::render::terrain::SurfaceLight;
use crate::render::tile::FrameTile;
use crate::source::{DemTiles, RasterTiles};
use crate::text::glyph::GlyphID;
use crate::tile::OverscaledTileID;
use crate::tile_store::tile_cover::{TileCoverParameters, tile_cover};

/// Adds the tests' layer types.
pub(crate) fn register_layer_types(builder: &mut RegistryBuilder) -> Result<(), RegisterError> {
    builder.add_layer_type::<TestFeatures<Fill>>()?;
    builder.add_layer_type::<TestFeatures<Line>>()?;
    builder.add_layer_type::<TestFeatures<Circle>>()?;
    builder.add_layer_type::<TestFeatures<Heatmap>>()?;
    builder.add_layer_type::<TestFeatures<FillExtrusion>>()?;
    builder.add_layer_type::<TestFeatures<Symbol>>()?;
    builder.add_layer_type::<TestRaster>()?;
    builder.add_layer_type::<TestDem<Hillshade>>()?;
    builder.add_layer_type::<TestDem<ColorRelief>>()?;
    builder.add_layer_type::<TestBackground>()
}

uniform_block! {
    /// The test program's color, premultiplied.
    pub struct TestPropsUBO {
        pub color: [f32; 4],
    }
}

const TEST_WGSL: WgslSource = WgslSource {
    vertex: Some(
        r"
@vertex
fn main(in: VertexInput) -> @builtin(position) vec4<f32> {
    return projectTileFor3D(vec2<f32>(f32(in.pos.x), f32(in.pos.y)), 0.0, projectionVector[globalIndex.value]);
}
",
    ),
    fragment: Some(
        r"
@fragment
fn main() -> @location(0) vec4<f32> {
    return props.color;
}
",
    ),
    prelude: None,
};

/// The tests' layers' program, of WebGPU alone: a mesh of tile positions in
/// one color.
pub(crate) static TEST: Program = Program {
    name: "TestShader",
    buffers: &[ProgramBuffer::uniform::<TestPropsUBO>("props", 0, Stages::Fragment)],
    paint_params: None,
    projection: Projection::PerDraw,
    attributes: &[POS],
    instance_attributes: &[],
    textures: &[],
    properties: &[],
    sources: Sources::NONE.wgsl(&TEST_WGSL),
};

/// Pushes a draw of `mesh` for each of `tiles` whose value is a mesh, and
/// the layer's color.
fn push_draws<L: Layer<Tile = Mesh>>(cx: &mut PrepareCx<'_, '_, L>, ids: &[OverscaledTileID], out: &mut Draws) {
    for &tile_id in ids {
        let Some(entry) = cx.tiles.entry(&tile_id) else { continue };
        let Some(mesh) = entry.value.as_ref() else { continue };
        let projection = tile_projection(&tile_id.to_unwrapped(), cx.frame, TileTransform::NONE);
        let draw = Draw {
            order: mesh.seq(),
            depth: Depth::Layer { sub_layer: 0, mask: DepthMaskType::ReadOnly },
            ..Draw::DEFAULT
        };
        out.main().push_at(mesh, tile_id, &projection.ubo(), draw, ());
    }
    out.main().block(&TestPropsUBO { color: [0.0, 0.0, 1.0, 1.0] });
}

/// The square of a tile, of the test program.
fn square(cx: &mut TileCx<'_, '_, impl Layer>) -> Mesh {
    let vertices = RenderStaticData::tile_vertices();
    let vertices: Vec<TestVertex> = vertices.into_iter().map(|pos| TestVertex { pos }).collect();
    let res = &mut cx.res;
    let shader = res.shader_key(&TEST, Uniforms::default(), cx.base.projection_variant);
    let buffer = res.vertices(&vertices);
    let indexes = res.indexes(&RenderStaticData::quad_triangle_indices());
    res.mesh(MeshDesc {
        shader,
        color_mode: ColorMode::alpha_blended(),
        cull_face_mode: CullFaceMode::disabled(),
        mode: DrawMode::Triangles(),
        vertices: vec![VertexBinding::of::<TestVertex>(&buffer)],
        vertex_count: vertices.len(),
        instances: None,
        indexes,
        ranges: vec![DrawRange::indexes(6)],
        textures: Textures::default(),
    })
}

/// A geometry layer type whose render half the tests give: how its layers
/// meet terrain and turn with the map, and the binders of its data-driven
/// paint values, which feature state rewrites.
pub(crate) trait TestGeometry: StyleLayerType + Sized {
    type Binders: PaintBinders<Paint = <Self::PaintProperties as PaintSet>::Evaluated>;
    const TERRAIN: OnTerrain = OnTerrain::Flat;
    const VOLUME: bool = false;

    /// The pattern that `layer` draws with, an image its layout waits for.
    fn pattern(_layer: &EvaluatedLayer<Self>) -> Option<String> {
        None
    }

    /// Whether the layer draws by the map's bearing with `paint`.
    fn drapes_by_bearing(_paint: &<Self::PaintProperties as PaintSet>::Evaluated) -> bool {
        false
    }

    /// Whether the layer draws a drape by the map's zoom beyond its evaluated
    /// paint properties.
    fn drapes_by_zoom(
        _unevaluated: &<Self::PaintProperties as PaintSet>::Unevaluated,
        _paint: &<Self::PaintProperties as PaintSet>::Evaluated,
    ) -> bool {
        true
    }

    /// Whether a layout of `group` may ask for glyphs or images.
    fn needs_resources(group: &[Arc<EvaluatedLayer<Self>>]) -> bool {
        group.iter().any(|layer| Self::pattern(layer).is_some())
    }

    /// Asks for what `feature`, which the layout selects, draws with but
    /// the group's pattern.
    fn need(_cx: &mut LayoutCx<'_, Self>, _feature: &dyn GeometryTileFeature) {}
}

pub(crate) use binders::{
    TestCircleBinders, TestFillBinders, TestFillExtrusionBinders, TestHeatmapBinders, TestLineBinders,
    TestSymbolBinders,
};

/// The binders of one data-driven paint value of each geometry type, which
/// feature state rewrites. The tests' draws don't read them.
#[expect(dead_code, reason = "the binders' draws, which the tests' layers don't make")]
mod binders {
    use mln_style::color::Color;
    use mln_style::layers::circle_layer_properties::CirclePaintProperties;
    use mln_style::layers::fill_extrusion_layer_properties::FillExtrusionPaintProperties;
    use mln_style::layers::fill_layer_properties::FillPaintProperties;
    use mln_style::layers::heatmap_layer_properties::HeatmapPaintProperties;
    use mln_style::layers::line_layer_properties::LinePaintProperties;
    use mln_style::layers::symbol_layer_properties::SymbolPaintProperties;

    use crate::layer::paint_property_binder::PaintPropertyBinder;

    crate::paint_property_binders!(
        pub struct TestFillBinders for FillPaintProperties::PossiblyEvaluated {
            fill_color: PaintPropertyBinder<Color> => ["color"],
        }
    );

    crate::paint_property_binders!(
        pub struct TestLineBinders for LinePaintProperties::PossiblyEvaluated {
            line_color: PaintPropertyBinder<Color> => ["color"],
        }
    );

    crate::paint_property_binders!(
        pub struct TestCircleBinders for CirclePaintProperties::PossiblyEvaluated {
            circle_color: PaintPropertyBinder<Color> => ["color"],
        }
    );

    crate::paint_property_binders!(
        pub struct TestHeatmapBinders for HeatmapPaintProperties::PossiblyEvaluated {
            heatmap_weight: PaintPropertyBinder<f32> => ["weight"],
        }
    );

    crate::paint_property_binders!(
        pub struct TestFillExtrusionBinders for FillExtrusionPaintProperties::PossiblyEvaluated {
            fill_extrusion_color: PaintPropertyBinder<Color> => ["color"],
        }
    );

    crate::paint_property_binders!(
        pub struct TestSymbolBinders for SymbolPaintProperties::PossiblyEvaluated {
            text_color: PaintPropertyBinder<Color> => ["color"],
        }
    );
}

impl TestGeometry for Fill {
    type Binders = TestFillBinders;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    fn pattern(layer: &EvaluatedLayer<Self>) -> Option<String> {
        let pattern = layer.paint.fill_pattern.faded().to.id();
        (!pattern.is_empty()).then(|| pattern.to_owned())
    }

    fn drapes_by_zoom(
        unevaluated: &<Self::PaintProperties as PaintSet>::Unevaluated,
        paint: &<Self::PaintProperties as PaintSet>::Evaluated,
    ) -> bool {
        !unevaluated.fill_pattern.is_undefined()
            || *paint.fill_translate.uniform() != [0.0, 0.0]
            || (paint.fill_color.dependencies()
                | paint.fill_outline_color.dependencies()
                | paint.fill_opacity.dependencies())
            .intersects(Dependency::ZOOM)
    }
}

impl TestGeometry for Line {
    type Binders = TestLineBinders;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    /// A line translated in the viewport turns with the map.
    fn drapes_by_bearing(paint: &<Self::PaintProperties as PaintSet>::Evaluated) -> bool {
        *paint.line_translate_anchor.uniform() == TranslateAnchorType::Viewport
            && *paint.line_translate.uniform() != [0.0, 0.0]
    }
}

impl TestGeometry for Circle {
    type Binders = TestCircleBinders;
}

impl TestGeometry for Heatmap {
    type Binders = TestHeatmapBinders;
}

impl TestGeometry for FillExtrusion {
    type Binders = TestFillExtrusionBinders;
    const VOLUME: bool = true;
}

impl TestGeometry for Symbol {
    type Binders = TestSymbolBinders;

    fn needs_resources(_group: &[Arc<EvaluatedLayer<Self>>]) -> bool {
        true
    }

    /// Asks for the glyphs of the feature's text, in the stack of its
    /// section or of `text-font`, the images of its text's image sections,
    /// and its icon, as the leader's layout evaluates them.
    fn need(cx: &mut LayoutCx<'_, Self>, feature: &dyn GeometryTileFeature) {
        let layout = cx.layers()[0].style.layout.evaluate(&cx.parameters());
        let context = EvaluationContext::with_zoom_feature(cx.zoom(), Some(feature))
            .with_available_images(Some(cx.available_images()))
            .with_unavailable_images(Some(cx.unavailable_images()));
        let text = layout.text_field.evaluate(&context);
        let font_stack: Vec<String> = layout.text_font.evaluate(&context);
        for section in &text.sections {
            if let Some(image) = &section.image {
                if !image.is_empty() {
                    cx.need_image(image.id(), ImageType::Icon);
                }
                continue;
            }
            let stack = section.font_stack.clone().unwrap_or_else(|| font_stack.clone());
            let ids = section.text.chars().filter_map(GlyphID::from_char);
            cx.glyphs().glyphs.entry(stack).or_default().extend(ids);
        }
        let icon = layout.icon_image.evaluate(&context);
        if !icon.is_empty() {
            cx.need_image(icon.id(), ImageType::Icon);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct TestVertex {
    pos: [i16; 2],
}

crate::vertex_attributes!(TestVertex { pos => "pos": Short2 });

/// A tile's quads, one at each point of its features, and their paint
/// values. The tests' tiles have fewer points than 16-bit indexes reach.
#[derive(Clone, mln_wire::Wire)]
pub(crate) struct TestBucket<B: PaintBinders> {
    pub(crate) vertices: GeometryVec<TestVertex>,
    triangles: GeometryVec<u16>,
    binders: LayerBinders<B>,
}

impl<B: PaintBinders> Bucket for TestBucket<B> {
    fn upload(&mut self, up: &mut Upload<'_>) {
        up.vec(&mut self.vertices);
        up.indexes(&mut self.triangles);
        up.binders(&mut self.binders);
    }
}

/// The features of a tile that the group's filter selects.
pub(crate) struct TestLayout<S> {
    features: Vec<usize>,
    style: PhantomData<fn() -> S>,
}

impl<S: TestGeometry> Layout<S> for TestLayout<S> {
    type Bucket = TestBucket<S::Binders>;

    fn needs_resources(group: &[Arc<EvaluatedLayer<S>>]) -> bool {
        S::needs_resources(group)
    }

    fn new(cx: &mut LayoutCx<'_, S>) -> Result<Self, Error> {
        for layer in cx.layers() {
            if let Some(pattern) = S::pattern(layer) {
                cx.need_image(&pattern, ImageType::Pattern);
            }
        }
        let tile_layer = cx.source_layer()?;
        let selection = cx.select(&tile_layer, cx.filter_context());
        let mut features = Vec::new();
        for i in 0..tile_layer.len() {
            if !selection.may_select(i) {
                continue;
            }
            let feature = tile_layer.feature(i)?;
            if selection.selects(&feature) {
                S::need(cx, &feature);
                features.push(i);
            }
        }
        Ok(TestLayout { features, style: PhantomData })
    }

    fn build(self, cx: &mut BuildCx<'_, S>) -> Result<Option<Self::Bucket>, Error> {
        let source_layer = cx.source_layer()?;
        let mut bucket =
            TestBucket { vertices: GeometryVec::default(), triangles: GeometryVec::default(), binders: cx.binders() };
        for &i in &self.features {
            let feature = source_layer.feature(i)?;
            let geometry = feature.geometry()?;
            for p in geometry.iter().flatten() {
                // Each corner is the point doubled, with the corner's right
                // and top sides in the low bits.
                let (x, y) = (p.x.wrapping_mul(2), p.y.wrapping_mul(2));
                let vertices = bucket.vertices.get_mut();
                let first = vertices.len() as u16;
                vertices.extend([[x, y], [x | 1, y], [x | 1, y | 1], [x, y | 1]].map(|pos| TestVertex { pos }));
                bucket.triangles.get_mut().extend([0, 1, 2, 0, 3, 2].map(|i| first + i));
            }
            cx.populate(&mut bucket.binders, i, &feature, bucket.vertices.len(), None, None);
            cx.index(i, &geometry);
        }
        Ok((!bucket.triangles.is_empty()).then_some(bucket))
    }
}

/// The tests' render half of the geometry layer type `S`.
pub(crate) struct TestFeatures<S>(PhantomData<fn() -> S>);

impl<S: TestGeometry> Layer for TestFeatures<S> {
    type Style = S;
    type Input = Features<TestLayout<S>>;
    type Tile = Mesh;
    const TERRAIN: OnTerrain = S::TERRAIN;
    const VOLUME: bool = S::VOLUME;

    fn new(_values: &LayerValues<S>) -> Self {
        TestFeatures(PhantomData)
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        Evaluation {
            drapes_by_bearing: S::drapes_by_bearing(&cx.evaluated.paint),
            drapes_by_zoom: S::drapes_by_zoom(&cx.values.unevaluated, &cx.evaluated.paint),
            ..Evaluation::TRANSLUCENT
        }
    }

    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        _tile: FrameTile<'_, Self>,
        data: TileData<'_, Self>,
        _previous: Option<Mesh>,
    ) -> Option<Mesh> {
        let bucket = data.bucket;
        let geometry = data.geometry();
        let (vertices, indexes) =
            (bucket_vertices(geometry, &bucket.vertices)?, bucket_indexes(geometry, &bucket.triangles)?);
        let shader = cx.res.shader_key(&TEST, Uniforms::default(), cx.base.projection_variant);
        Some(cx.res.mesh(MeshDesc {
            shader,
            color_mode: ColorMode::alpha_blended(),
            cull_face_mode: CullFaceMode::disabled(),
            mode: DrawMode::Triangles(),
            vertices: vec![VertexBinding::of::<TestVertex>(&vertices)],
            vertex_count: bucket.vertices.len(),
            instances: None,
            indexes,
            ranges: vec![DrawRange::indexes(bucket.triangles.len())],
            textures: Textures::default(),
        }))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, '_, Self>, tiles: &[FrameTile<'_, Self>], out: &mut Draws) {
        for tile in tiles {
            if let Some(mut entry) = cx.tiles.entry(&tile.id()) {
                entry.take_changes();
            }
        }
        let ids: Vec<_> = tiles.iter().map(|tile| tile.id()).collect();
        push_draws(cx, &ids, out);
    }
}

/// The tests' render half of the raster layer type.
pub(crate) struct TestRaster;

impl Layer for TestRaster {
    type Style = Raster;
    type Input = RasterTiles;
    type Tile = Mesh;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    fn new(_values: &LayerValues<Raster>) -> Self {
        TestRaster
    }

    /// The style's `raster-fade-duration`, as the raster layer type fades.
    fn tile_fade(values: &EvaluatedLayer<Raster>) -> std::time::Duration {
        std::time::Duration::from_secs_f64(f64::from(values.paint.raster_fade_duration.uniform().max(0.0)) / 1000.0)
    }

    fn evaluate(&mut self, _cx: EvaluateCx<'_, Self>) -> Evaluation {
        Evaluation { drapes_by_zoom: false, ..Evaluation::TRANSLUCENT }
    }

    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        _tile: FrameTile<'_, Self>,
        _data: TileData<'_, Self>,
        _previous: Option<Mesh>,
    ) -> Option<Mesh> {
        Some(square(cx))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, '_, Self>, tiles: &[FrameTile<'_, Self>], out: &mut Draws) {
        let ids: Vec<_> = tiles.iter().map(|tile| tile.id()).collect();
        push_draws(cx, &ids, out);
    }
}

/// A raster-dem layer type whose render half the tests give.
pub(crate) trait TestDemStyle: StyleLayerType + Sized {
    /// Whether the terrain's surface shades the layer's drapes by the map's
    /// bearing with `layer`'s values.
    fn lit_by_bearing(_layer: &EvaluatedLayer<Self>) -> bool {
        false
    }
}

/// A hillshade lit from the viewport.
impl TestDemStyle for Hillshade {
    fn lit_by_bearing(layer: &EvaluatedLayer<Self>) -> bool {
        *layer.paint.hillshade_illumination_anchor.uniform() == HillshadeIlluminationAnchorType::Viewport
    }
}

impl TestDemStyle for ColorRelief {}

/// The tests' render half of the raster-dem layer type `S`: a layer lit
/// by the bearing has the terrain's surface shade its drapes with a light
/// of the frame's bearing.
pub(crate) struct TestDem<S>(PhantomData<fn() -> S>);

impl<S: TestDemStyle> Layer for TestDem<S> {
    type Style = S;
    type Input = DemTiles;
    type Tile = Mesh;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;

    fn new(_values: &LayerValues<S>) -> Self {
        TestDem(PhantomData)
    }

    fn surface_light(&mut self, values: &LayerValues<S>, frame: &LayerFrame<'_>) -> Option<SurfaceLight> {
        let mut light = SurfaceLight::default();
        light.props.azimuths[0] = frame.view().angle() as f32;
        S::lit_by_bearing(&values.evaluated).then_some(light)
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        Evaluation {
            drapes_by_bearing: S::lit_by_bearing(cx.evaluated),
            drapes_by_zoom: false,
            ..Evaluation::TRANSLUCENT
        }
    }

    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        _tile: FrameTile<'_, Self>,
        dem: TileData<'_, Self>,
        _previous: Option<Mesh>,
    ) -> Option<Mesh> {
        dem.has_data().then(|| square(cx))
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, '_, Self>, tiles: &[FrameTile<'_, Self>], out: &mut Draws) {
        let ids: Vec<_> = tiles.iter().map(|tile| tile.id()).collect();
        push_draws(cx, &ids, out);
    }
}

/// The tests' render half of the background layer type: the tiles that
/// cover the view.
pub(crate) struct TestBackground;

impl Layer for TestBackground {
    type Style = Background;
    type Input = NoTiles;
    type Tile = Mesh;
    const TERRAIN: OnTerrain = OnTerrain::Drapes;
    const PICKS_TILES: bool = true;

    fn new(_values: &LayerValues<Background>) -> Self {
        TestBackground
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        let pattern = !cx.values.unevaluated.background_pattern.is_undefined();
        Evaluation { drapes_by_zoom: pattern, ..Evaluation::TRANSLUCENT }
    }

    fn update(&mut self, mut cx: UpdateCx<'_, '_, Self>, _tiles: &[FrameTile<'_, Self>]) {
        let (view, update) = (cx.parameters.view, cx.parameters.update_parameters);
        let zoom = view.integer_zoom();
        let tiles = tile_cover(
            &TileCoverParameters {
                view: view.clone(),
                tile_lod_min_radius: update.tile_lod_min_radius,
                tile_lod_scale: update.tile_lod_scale,
                tile_lod_pitch_threshold: update.tile_lod_pitch_threshold,
                tile_lod_mode: update.tile_lod_mode,
                requested_zoom: None,
                round_zoom: false,
                max_content_elevation: 0.0,
            },
            zoom,
            Range::new(0u8, zoom),
            None,
        );
        cx.pick_tiles(tiles);
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, '_, Self>, _tiles: &[FrameTile<'_, Self>], out: &mut Draws) {
        let picked = cx.picked.to_vec();
        for &tile_id in &picked {
            let Some(entry) = cx.tiles.entry(&tile_id) else { continue };
            if entry.value.is_none() {
                let vertices = RenderStaticData::tile_vertices();
                let count = vertices.len();
                let geometry = DrawGeometry {
                    vertices: raw_vertices(
                        "pos",
                        bytemuck::cast_slice(&vertices).to_vec(),
                        count,
                        AttributeDataType::Short2,
                    ),
                    vertex_count: count,
                    mode: DrawMode::Triangles(),
                    indexes: DrawIndexes::new(RenderStaticData::quad_triangle_indices()),
                    ranges: vec![DrawRange::indexes(6)],
                    instances: None,
                };
                let context = &mut *cx.res.context;
                let shader = context.shader_key(&TEST, Uniforms::default(), cx.base.projection_variant);
                let mesh = Mesh::new(
                    context,
                    shader,
                    ColorMode::alpha_blended(),
                    CullFaceMode::disabled(),
                    geometry,
                    Textures::default(),
                );
                *entry.value = Some(mesh);
            }
        }
        push_draws(cx, &picked, out);
    }
}
