//! The `org.maplibre.collision-boxes` layer plugin.

use mln_plugin::{
    CollisionShapeKind, Color, Draws, Error, EvaluateCx, EvaluatedLayer, Evaluation, Host, LayerDesc, LayerInput,
    LayerInstance, LayerPlugin, PrepareCx, Program, PropertyDefault, PropertyDesc, RenderPasses, Result, TerrainMode,
    TileOrder,
};

use crate::program::create_program;
use crate::quads::{QuadMeshes, Quads};

/// The style layer type name for [`CollisionBoxesPlugin`].
pub const COLLISION_BOXES_LAYER_TYPE: &str = "org.maplibre.collision-boxes";

const SLOT_PLACED_COLOR: u32 = 0;
const SLOT_COLLIDED_COLOR: u32 = 1;
const SLOT_WIDTH: u32 = 2;

const PROPERTIES: &[PropertyDesc<'static>] = &[
    PropertyDesc::paint("collision-boxes-placed-color", PropertyDefault::Color(Color::rgba(0.0, 0.0, 1.0, 0.5))),
    PropertyDesc::paint("collision-boxes-collided-color", PropertyDefault::Color(Color::rgba(1.0, 0.0, 0.0, 0.5))),
    PropertyDesc::paint("collision-boxes-width", PropertyDefault::Float(1.0)),
];

/// Layer plugin for `org.maplibre.collision-boxes`: a layer without a source
/// that draws the boxes and circles symbol placement tested for the frame's
/// labels and icons, in one color where they placed and another where they
/// didn't.
///
/// Register it on an in-process registry with
/// `RegistryBuilder::add_layer_plugin(CollisionBoxesPlugin::new())` or over
/// the C Plugin ABI with
/// `mln_plugin_c::RegistryBuilder::register_layer(CollisionBoxesPlugin::new())`.
#[derive(Debug, Default)]
pub struct CollisionBoxesPlugin {
    program: Option<Program>,
}

impl CollisionBoxesPlugin {
    /// Creates an uninitialized `org.maplibre.collision-boxes` plugin ready to
    /// register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None }
    }
}

/// Per-layer render-thread instance for [`CollisionBoxesPlugin`].
pub struct CollisionBoxesInstance {
    meshes: QuadMeshes,
    quads: Quads,
}

impl LayerPlugin for CollisionBoxesPlugin {
    type Instance = CollisionBoxesInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: COLLISION_BOXES_LAYER_TYPE,
            input: LayerInput::Frame,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            properties: PROPERTIES,
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        self.program = Some(create_program(host, "CollisionBoxesShader")?);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program = self
            .program
            .clone()
            .ok_or_else(|| Error::invalid_state("CollisionBoxesPlugin::init must run before create_instance"))?;
        Ok(CollisionBoxesInstance { meshes: QuadMeshes::new(program), quads: Quads::default() })
    }
}

impl LayerInstance for CollisionBoxesInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation { reads_collision_shapes: true, ..Evaluation::passes(RenderPasses::TRANSLUCENT) }
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        let evaluated = cx.evaluated();
        let placed = evaluated.paint_color(SLOT_PLACED_COLOR).unwrap_or_default();
        let collided = evaluated.paint_color(SLOT_COLLIDED_COLOR).unwrap_or_default();
        let width = evaluated.paint_f32(SLOT_WIDTH).unwrap_or(1.0).max(0.0);
        self.quads.clear();
        if width > 0.0 {
            for shape in cx.frame().collision_shapes() {
                let color = if shape.placed { placed } else { collided };
                match shape.kind {
                    CollisionShapeKind::Box { min, max } => self.quads.outline(min, max, width, color),
                    CollisionShapeKind::Circle { center, radius } => self.quads.ring(center, radius, width, color),
                }
            }
        }
        let variant = cx.projection_variant();
        let _ = self.meshes.draw(&mut cx.resources(), draws, variant, &self.quads);
    }
}
