//! The colors of a `fill-extrusion-color` that reads `["elevation"]`, the
//! height above the ground: each extrusion's colors at heights a step apart,
//! from the ground to its top, which its fragments read at their own height
//! from a texture of the bucket's.
//!
//! An extrusion's colors are a run of the texture's texels, as many pairs as
//! it has steps: its colors at the two zooms its tile's values interpolate
//! between, side by side. The texture's rows follow on from each other, so a
//! run may continue from the end of one row to the start of the next.
//! Extrusions whose colors read the same values of their features share a
//! run, so a color that reads no feature property has a single run.

use std::ops::Range;
use std::rc::Rc;

use mln_engine::draw::{Resources, Texture};
use mln_engine::layer::binders::{
    InterleavedVertexBuffer, InterleavedVertexData, PaintPropertyBinder, PaintPropertyBinderBase, PatternDependency,
};
use mln_engine::layer::{BuildCx, EvaluatedLayer};
use mln_engine::text::atlas::ImagePositions;
use mln_engine::tile::TileLayer;
use mln_gfx::AttributeDataType;
use mln_gfx::texture2d::SamplerState;
use mln_gfx::types::{TextureFilterType, TextureWrapType};
use mln_style::bitmap::PremultipliedImage;
use mln_style::collections::VecMap;
use mln_style::color::Color;
use mln_style::crs::WorldMapping;
use mln_style::expression::{Dependency, EvaluationContext, Value, feature_property_keys};
use mln_style::feature::GeometryTileFeature;
use mln_style::layers::FillExtrusion;
use mln_style::property::evaluated::Evaluated;
use mln_style::property::expression::PropertyExpression;
use mln_style::property::value::PropertyValue;
use mln_style::range::Range as ZoomRange;
use mln_style::size::Size;
use mln_style::tile_id::CanonicalTileID;

/// The define of the programs' variants that color extrusions by elevation.
pub(crate) const ELEVATION_COLOR_DEFINE: &str = "ELEVATION_COLOR";

/// The steps a meter of an extrusion's colors has. The shaders read them at
/// this many a meter.
const STEPS_PER_METER: f32 = 4.0;

/// The texels of a row of the texture.
const ROW_TEXELS: usize = 1024;

/// The most texels of the texture, in rows that every GPU can make. A run
/// that would go past them ends where they do, so that the extrusion's
/// upper colors are those at the run's top.
const MAX_TEXELS: usize = ROW_TEXELS * 2048;

/// The alpha of a texel whose color blends into the next step's. Extrusions
/// ignore their colors' alpha, so the alpha of any other texel says where in
/// the step its color gives way to the next step's without blending, in
/// 254ths of the step: where a `step` expression changes color.
const BLENDS: u8 = 255;

/// A run of texels: where it starts, and how many steps it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mln_wire::Wire)]
struct Run {
    start: u32,
    steps: u32,
}

/// The colors of a `fill-extrusion-color` that reads `["elevation"]`, of the
/// extrusions of a bucket.
#[derive(Clone, Debug, mln_wire::Wire)]
pub(crate) struct ElevationColors {
    expression: PropertyExpression<Color>,
    default: Color,
    /// The tile's zoom.
    zoom: f32,
    /// The zooms that the colors interpolate between, the same twice for a
    /// color that doesn't read the zoom.
    zooms: ZoomRange<f32>,
    vertex_data: InterleavedVertexData,
    /// The texels of the runs, premultiplied RGB and the alpha of [`BLENDS`],
    /// in their order.
    texels: Vec<u8>,
    /// The feature properties the color reads, if they are all it reads of
    /// a feature ([`feature_property_keys`]): features with the same values
    /// of them share a run.
    #[wire(skip)]
    keys: Option<Vec<String>>,
    /// The run of each of those values, by the values.
    #[wire(skip)]
    shared: VecMap<String, Run>,
}

impl ElevationColors {
    /// The colors of `expression`, of a tile at `zoom`, with `default`
    /// where it gives none.
    fn new(expression: PropertyExpression<Color>, default: Color, zoom: f32) -> ElevationColors {
        let zooms =
            if expression.is_zoom_constant() { ZoomRange::new(zoom, zoom) } else { ZoomRange::new(zoom, zoom + 1.0) };
        let keys = feature_property_keys(expression.expression());
        ElevationColors {
            keys,
            expression,
            default,
            zoom,
            zooms,
            vertex_data: InterleavedVertexData::Uninitialized,
            texels: Vec::new(),
            shared: VecMap::new(),
        }
    }

    /// The texels of the steps `steps` of a run of `feature`'s colors, with
    /// `inputs`.
    fn run_texels(
        &self,
        feature: &dyn GeometryTileFeature,
        steps: Range<u32>,
        inputs: &EvaluationContext<'_>,
    ) -> Vec<u8> {
        let zoom_constant = self.zooms.min == self.zooms.max;
        let color = |zoom: f32, elevation: f32| {
            let context = EvaluationContext {
                zoom: Some(f64::from(zoom)),
                feature: Some(feature),
                elevation: Some(elevation),
                ..*inputs
            };
            self.expression.evaluate(&context, self.default)
        };
        let step_texel = |zoom: f32, step: u32| {
            let elevation = |step: f32| step / STEPS_PER_METER;
            let at = |fraction: f32| color(zoom, elevation(step as f32 + fraction));
            let (here, next) = (at(0.0), at(1.0));
            let [r, g, b, _] = texel(&here);
            [r, g, b, change(&at, &here, &next)]
        };
        let mut texels = Vec::with_capacity(8 * steps.len());
        for step in steps {
            let min = step_texel(self.zooms.min, step);
            let max = if zoom_constant { min } else { step_texel(self.zooms.max, step) };
            texels.extend_from_slice(&min);
            texels.extend_from_slice(&max);
        }
        texels
    }

    /// `steps` more steps, or as many as the texture has room for.
    fn room(&self, steps: u32) -> u32 {
        let free = MAX_TEXELS.saturating_sub(self.texels.len() / 4) / 2;
        steps.min(free as u32)
    }

    /// Adds the colors of `feature`, whose extrusion is `top` meters high,
    /// for its vertices `vertices` of `buffer`, with `inputs`.
    fn add_feature(
        &mut self,
        buffer: &mut InterleavedVertexBuffer,
        vertices: Range<usize>,
        feature: &dyn GeometryTileFeature,
        top: f32,
        inputs: &EvaluationContext<'_>,
    ) {
        let Some(offset) = self.vertex_data.offset() else { return };
        // A step past the top, which the top blends toward.
        let most = (MAX_TEXELS / 2) as f32 / STEPS_PER_METER;
        let steps = (top.clamp(0.0, most) * STEPS_PER_METER) as u32 + 2;
        let key = self.keys.as_ref().map(|keys| {
            let values: Vec<_> = keys.iter().map(|key| feature.value(key)).collect();
            format!("{values:?}")
        });
        let shared = key.as_ref().and_then(|key| self.shared.get(key)).copied();
        let run = match shared {
            Some(run) if run.steps >= steps => run,
            // The last run grows in place.
            Some(run) if run.start as usize + 2 * run.steps as usize == self.texels.len() / 4 => {
                let steps = run.steps + self.room(steps - run.steps);
                let more = self.run_texels(feature, run.steps..steps, inputs);
                self.texels.extend_from_slice(&more);
                Run { start: run.start, steps }
            }
            // Another shared run takes twice the steps of the one it
            // replaces, so that taller extrusions seldom need another.
            _ => {
                let steps = self.room(shared.map_or(steps, |run| steps.max(2 * run.steps)));
                let start = (self.texels.len() / 4) as u32;
                let texels = self.run_texels(feature, 0..steps, inputs);
                self.texels.extend_from_slice(&texels);
                // Past the texture's texels, the first run's colors.
                if steps == 0 { Run { start: 0, steps: 1 } } else { Run { start, steps } }
            }
        };
        if let Some(key) = key {
            self.shared.insert(key, run);
        }
        let value = [run.start as f32, run.steps as f32];
        buffer.fill(vertices, offset, bytemuck::cast_slice(&value));
    }

    /// The texture of the runs, for draws of the variants that color by
    /// elevation ([`ELEVATION_COLOR_DEFINE`]).
    pub(crate) fn texture(&self, res: &mut Resources<'_>) -> Texture {
        let texels = (self.texels.len() / 4).max(1);
        let width = texels.min(ROW_TEXELS);
        let height = texels.div_ceil(ROW_TEXELS);
        let mut data = self.texels.clone();
        data.resize(4 * width * height, 0);
        let image = PremultipliedImage::from_vec(Size::new(width as u32, height as u32), data);
        let sampler = SamplerState {
            filter: TextureFilterType::Nearest,
            wrap_u: TextureWrapType::Clamp,
            wrap_v: TextureWrapType::Clamp,
            ..Default::default()
        };
        res.image_texture(Rc::new(image), sampler)
    }
}

/// The premultiplied RGBA texel of `color`.
fn texel(color: &Color) -> [u8; 4] {
    color.to_premultiplied().map(|c| (c * 255.0).round() as u8)
}

/// The alpha of the texel of a step whose color is `here` and the next
/// step's `next`, of the colors `at` a fraction of the step: [`BLENDS`] where
/// the color in between is about the blend of the two, or else where it
/// changes from nearer `here` to nearer `next`.
fn change(at: &impl Fn(f32) -> Color, here: &Color, next: &Color) -> u8 {
    let rgb = |color: &Color| {
        let [r, g, b, _] = color.to_premultiplied();
        [r, g, b]
    };
    let distance = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let (here, next) = (rgb(here), rgb(next));
    let span = distance(here, next);
    if span < 1.0 / 255.0 {
        return BLENDS;
    }
    let blend = [0, 1, 2].map(|i| f32::midpoint(here[i], next[i]));
    if distance(rgb(&at(0.5)), blend) < span / 4.0 {
        return BLENDS;
    }
    // Where the color changes: past `below`, up to `above`.
    let (mut below, mut above) = (0.0f32, 1.0f32);
    for _ in 0..8 {
        let fraction = f32::midpoint(below, above);
        let color = rgb(&at(fraction));
        if distance(color, here) <= distance(color, next) {
            below = fraction;
        } else {
            above = fraction;
        }
    }
    // Down to a 254th, so that the color at the change is `next`'s, and at
    // least one, since the color at the step is `here`.
    (below * 254.0).floor().clamp(1.0, 254.0) as u8
}

/// The highest that an extrusion of `feature` in `layer` stands in a tile at
/// `zoom`, which draws from it up to the next zoom, in meters, with the
/// tile's `inputs`: of its value as laid out, and of the value
/// it has at any zoom in between, which a height that reads only the zoom
/// has at the frame's. That value is highest at either zoom or at a stop of
/// its zoom curve between them.
fn top(
    layer: &EvaluatedLayer<FillExtrusion>,
    feature: &dyn GeometryTileFeature,
    zoom: f32,
    inputs: &EvaluationContext<'_>,
) -> f32 {
    let context = |zoom: f32| EvaluationContext { zoom: Some(f64::from(zoom)), feature: Some(feature), ..*inputs };
    let laid_out = |zoom: f32| layer.paint.fill_extrusion_height.evaluate(&context(zoom));
    let ends = laid_out(zoom).max(laid_out(zoom + 1.0));
    match &layer.style.paint.fill_extrusion_height.value {
        PropertyValue::Undefined => ends,
        PropertyValue::Constant(height) => ends.max(*height),
        PropertyValue::Expression(expression) => {
            let stops = expression.zoom_stops().into_iter().map(|stop| stop as f32);
            [zoom, zoom + 1.0]
                .into_iter()
                .chain(stops.filter(|stop| (zoom..zoom + 1.0).contains(stop)))
                .map(|zoom| expression.evaluate(&context(zoom), 0.0))
                .fold(ends, f32::max)
        }
    }
}

/// The binder of `fill-extrusion-color`: a plain one, or one of the colors
/// of an expression that reads `["elevation"]`. Feature state doesn't change
/// the colors by elevation, which are of the features as they are laid out.
#[derive(Clone, Debug, mln_wire::Wire)]
pub(crate) enum FillExtrusionColorBinder {
    Plain(PaintPropertyBinder<Color>),
    Elevation(ElevationColors),
}

impl FillExtrusionColorBinder {
    /// The binder of `value`, of a tile at `zoom`.
    pub(crate) fn create(value: &Evaluated<Color>, zoom: f32) -> Self {
        match value {
            Evaluated::PerFeature { expression, default } if expression.expression().has(Dependency::ELEVATION) => {
                FillExtrusionColorBinder::Elevation(ElevationColors::new(expression.clone(), *default, zoom))
            }
            _ => FillExtrusionColorBinder::Plain(PaintPropertyBinder::create(value, zoom)),
        }
    }

    /// The colors by elevation, if the color reads it.
    pub(crate) fn elevation(&self) -> Option<&ElevationColors> {
        match self {
            FillExtrusionColorBinder::Plain(_) => None,
            FillExtrusionColorBinder::Elevation(colors) => Some(colors),
        }
    }

    /// The factor that interpolates between the colors at the binder's two
    /// zooms.
    pub(crate) fn interpolation_factor(&self, zoom: f32) -> f32 {
        match self {
            FillExtrusionColorBinder::Plain(binder) => binder.interpolation_factor(zoom),
            FillExtrusionColorBinder::Elevation(colors) if colors.zooms.min < colors.zooms.max => {
                let possibly_rounded = if colors.expression.use_integer_zoom() { zoom.floor() } else { zoom };
                let zooms = ZoomRange::new(f64::from(colors.zooms.min), f64::from(colors.zooms.max));
                colors.expression.interpolation_factor(zooms, f64::from(possibly_rounded)).clamp(0.0, 1.0)
            }
            FillExtrusionColorBinder::Elevation(_) => 0.0,
        }
    }
}

impl PaintPropertyBinderBase for FillExtrusionColorBinder {
    fn set_interleaved(&mut self, buffer: &mut InterleavedVertexBuffer) {
        match self {
            FillExtrusionColorBinder::Plain(binder) => binder.set_interleaved(buffer),
            FillExtrusionColorBinder::Elevation(colors) => {
                let offset = buffer.extend_vertex_format(2 * size_of::<f32>(), align_of::<f32>());
                if colors.vertex_data == InterleavedVertexData::Uninitialized {
                    colors.vertex_data = InterleavedVertexData::Interleaved { offset };
                }
            }
        }
    }

    /// Writes a plain binder's values. The colors by elevation are written
    /// once the extrusion's height is known ([`add_elevation_colors`]).
    fn populate(
        &mut self,
        buffer: &mut InterleavedVertexBuffer,
        feature: &dyn GeometryTileFeature,
        length: usize,
        index: usize,
        pattern_positions: &ImagePositions,
        pattern_dependencies: Option<&PatternDependency>,
        canonical: &CanonicalTileID,
        world: &WorldMapping,
        formatted_section: &Value,
    ) {
        if let FillExtrusionColorBinder::Plain(binder) = self {
            binder.populate(
                buffer,
                feature,
                length,
                index,
                pattern_positions,
                pattern_dependencies,
                canonical,
                world,
                formatted_section,
            );
        }
    }

    fn update_vectors(
        &mut self,
        buffer: &mut InterleavedVertexBuffer,
        states: &mln_engine::layer::bucket::FeatureStates,
        layer: &TileLayer<'_>,
    ) {
        if let FillExtrusionColorBinder::Plain(binder) = self {
            binder.update_vectors(buffer, states, layer);
        }
    }

    fn depends_on_feature_state(&self) -> bool {
        match self {
            FillExtrusionColorBinder::Plain(binder) => binder.depends_on_feature_state(),
            FillExtrusionColorBinder::Elevation(_) => false,
        }
    }

    fn binder_vertex_count(&self, buffer: &InterleavedVertexBuffer) -> usize {
        match self {
            FillExtrusionColorBinder::Plain(binder) => binder.binder_vertex_count(buffer),
            FillExtrusionColorBinder::Elevation(colors) => {
                if colors.vertex_data.offset().is_some() {
                    buffer.vertex_count
                } else {
                    0
                }
            }
        }
    }

    /// A plain binder's attribute, or the colors' run of each vertex: where
    /// it starts and its steps.
    fn attribute(&self, buffer: &InterleavedVertexBuffer, index: usize) -> Option<(AttributeDataType, u32)> {
        match self {
            FillExtrusionColorBinder::Plain(binder) => binder.attribute(buffer, index),
            FillExtrusionColorBinder::Elevation(colors) => {
                colors.vertex_data.offset().map(|offset| (AttributeDataType::Float2, offset as u32))
            }
        }
    }
}

/// Adds the colors by elevation of `feature`, whose extrusions are its
/// bucket's vertices `vertices`, for each of the layers of `cx` whose color
/// reads the elevation.
pub(crate) fn add_elevation_colors<'a>(
    binders: impl Iterator<Item = (&'a str, &'a mut super::bucket::FillExtrusionBinders)>,
    cx: &BuildCx<'_, FillExtrusion>,
    feature: &dyn GeometryTileFeature,
    vertices: Range<usize>,
) {
    let layers = cx.layers_by_id();
    let global_state = cx.global_state().map(|state| &**state);
    let inputs = EvaluationContext::default()
        .with_canonical_tile_id(Some(cx.canonical()))
        .with_world(Some(cx.world()))
        .with_global_state(global_state);
    for (id, binders) in binders {
        let FillExtrusionColorBinder::Elevation(colors) = &mut binders.fill_extrusion_color else { continue };
        let Some(layer) = layers.get(id) else { continue };
        let top = top(layer, feature, colors.zoom, &inputs);
        colors.add_feature(&mut binders.interleaved_vertex_buffer, vertices.clone(), feature, top, &inputs);
    }
}
