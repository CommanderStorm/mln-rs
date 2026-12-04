//! The `org.maplibre.image-process` layer plugin implementation.

use std::sync::Arc;

use mln_plugin::{
    AttributeFormat, Color, ColorMode, CullFaceMode, DepthMode, DrawMode, DrawOptions, DrawRange, Draws, Error,
    EvaluateCx, EvaluatedLayer, Evaluation, Host, LayerDesc, LayerInput, LayerInstance, LayerPlugin, Mesh, MeshDesc,
    PrepareCx, Program, ProjectionVariant, RenderPasses, Resources, Result, Target, TerrainMode, Texture,
    TextureChannelType, TileOrder, VertexAttribute, VertexBinding,
};

use crate::members::{OPERATIONS_MEMBER, Operation, Operations, SOURCE_MEMBER, TargetName};
use crate::plan::{EvaluatedOperation, Size, plan};
use crate::program::create_program;

/// The style layer type name for [`ImageProcessPlugin`].
pub const LAYER_TYPE: &str = "org.maplibre.image-process";

/// How a pass draws: over what it draws into, without a depth test.
const DRAW: DrawOptions = DrawOptions { order: 0, opaque: false, depth: DepthMode::Off, clip: false };

/// Layer plugin for `org.maplibre.image-process`.
#[derive(Debug, Default)]
pub struct ImageProcessPlugin {
    program: Option<Program>,
    image_slot: u32,
    other_slot: u32,
}

impl ImageProcessPlugin {
    /// Creates an uninitialized `org.maplibre.image-process` plugin ready to
    /// register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None, image_slot: 0, other_slot: 0 }
    }
}

/// A pass's quad over what it draws into, with the textures it samples.
struct PassMesh {
    textures: [Texture; 2],
    /// Whether it blends over what it draws into, as the last pass does.
    blends: bool,
    mesh: Mesh,
}

/// Per-layer render-thread instance for [`ImageProcessPlugin`]: the evaluated
/// source/operations, the scratch targets of its passes but the last, and the
/// meshes of the passes.
pub struct ImageProcessInstance {
    program: Program,
    image_slot: u32,
    other_slot: u32,
    source: Option<Arc<str>>,
    operations: Vec<EvaluatedOperation>,
    scratch: Vec<Target>,
    passes: Vec<PassMesh>,
}

impl LayerPlugin for ImageProcessPlugin {
    type Instance = ImageProcessInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: LAYER_TYPE,
            input: LayerInput::Frame,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            properties: &[],
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        let program = create_program(host)?;
        self.image_slot = program.texture_slot("image")?;
        self.other_slot = program.texture_slot("other")?;
        self.program = Some(program);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program =
            self.program.clone().ok_or_else(|| Error::invalid_state("ImageProcessPlugin used before init()"))?;
        Ok(ImageProcessInstance {
            program,
            image_slot: self.image_slot,
            other_slot: self.other_slot,
            source: None,
            operations: Vec::new(),
            scratch: Vec::new(),
            passes: Vec::new(),
        })
    }
}

impl LayerInstance for ImageProcessInstance {
    type TileResources = ();

    fn evaluate(&mut self, cx: EvaluateCx<'_>) -> Evaluation {
        let evaluated = cx.evaluated();
        self.source = evaluated.member::<TargetName>(SOURCE_MEMBER).map(|TargetName(name)| Arc::clone(name));
        self.operations.clear();
        if let Some(ops) = evaluated.member::<Operations>(OPERATIONS_MEMBER) {
            self.operations.reserve(ops.0.len());
            for op in &ops.0 {
                let eval_op = match op {
                    Operation::Blur { size } => EvaluatedOperation::Blur { size: cx.eval_expr_f32(size, 0.0) },
                    Operation::Threshold { cutoff } => {
                        EvaluatedOperation::Threshold { cutoff: cx.eval_expr_f32(cutoff, 128.0) }
                    }
                    Operation::Color { value } => {
                        EvaluatedOperation::Color { value: cx.eval_expr_color(value, Color::WHITE) }
                    }
                    Operation::Opacity { value } => EvaluatedOperation::Opacity { value: cx.eval_expr_f32(value, 1.0) },
                    Operation::Combine { target, mode } => {
                        EvaluatedOperation::Combine { target: Arc::clone(target), mode: *mode }
                    }
                };
                self.operations.push(eval_op);
            }
        }
        if self.source.is_some() { Evaluation::passes(RenderPasses::TRANSLUCENT) } else { Evaluation::default() }
    }

    /// Draws each pass but the last into a scratch target, from the source
    /// target or the pass before, and the last in the layer's place. A layer
    /// without a source target, or that reads a target the frame doesn't
    /// have, draws nothing.
    fn prepare(&mut self, cx: &mut PrepareCx<'_, ()>, draws: &mut Draws<'_>) {
        let Some(source) = self.source.as_deref() else {
            return;
        };
        let info = cx.frame().info();
        let frame = Size::new(info.width, info.height);
        let ratio = info.pixel_ratio;
        let to_logical = |device: u32| ((device as f32 / ratio).ceil() as u32).max(1);
        let logical = Size::new(to_logical(frame.width), to_logical(frame.height));
        let passes = plan(&self.operations, frame, logical);

        let Some(mut input) = cx.read_shared_target(source) else {
            return;
        };
        let others: Option<Vec<_>> = passes
            .iter()
            .map(|pass| match pass.other.as_deref() {
                Some(name) => cx.read_shared_target(name).map(Some),
                None => Some(None),
            })
            .collect();
        let Some(others) = others else {
            return;
        };

        let scratch_count = passes.len() - 1;
        self.scratch.truncate(scratch_count);
        self.passes.truncate(passes.len());

        {
            let mut res = cx.resources();
            for (index, (pass, other)) in passes.iter().zip(others).enumerate() {
                let other = other.unwrap_or_else(|| input.clone());
                if self.ensure_mesh(&mut res, index, [input.clone(), other], index == scratch_count).is_err() {
                    return;
                }
                if index < scratch_count {
                    let Ok(next_input) = self.ensure_scratch(&mut res, index, pass.size) else {
                        return;
                    };
                    input = next_input;
                }
            }
        }

        for (index, pass) in passes.iter().enumerate() {
            let mut group = if index < scratch_count { draws.target(&self.scratch[index]) } else { draws.main() };
            let _ = group.set_block(&self.program, "process", bytemuck::bytes_of(&pass.block));
            let _ = group.push(&self.passes[index].mesh, DRAW, &[]);
        }
    }
}

impl ImageProcessInstance {
    /// Ensures the scratch target of the pass at `index` has `size` and returns
    /// its color texture.
    fn ensure_scratch(&mut self, res: &mut Resources<'_>, index: usize, size: Size) -> Result<Texture> {
        if index == self.scratch.len() {
            let target =
                res.create_target(size.width, size.height, TextureChannelType::HalfFloat, Color::TRANSPARENT)?;
            self.scratch.push(target);
        }
        let target = &self.scratch[index];
        target.set_size(res, size.width, size.height)?;
        target.texture().ok_or_else(|| Error::native("scratch render target missing texture"))
    }

    /// Makes the mesh of the pass at `index` sample `textures`, blending
    /// where it `blends`: the one it has, for the same.
    fn ensure_mesh(
        &mut self,
        res: &mut Resources<'_>,
        index: usize,
        textures: [Texture; 2],
        blends: bool,
    ) -> Result<()> {
        if self.passes.get(index).is_some_and(|pass| pass.textures == textures && pass.blends == blends) {
            return Ok(());
        }
        let corners: [[i16; 2]; 4] = [[0, 0], [1, 0], [0, 1], [1, 1]];
        let vertices =
            res.create_vertices(bytemuck::cast_slice(&corners), corners.len(), size_of::<[i16; 2]>() as u32)?;
        let indexes = res.create_indexes(&[0, 1, 2, 1, 2, 3])?;
        let attrs = [VertexAttribute::new("pos", AttributeFormat::Short2, 0)];
        let bindings = [VertexBinding {
            buffer: &vertices,
            stride: size_of::<[i16; 2]>() as u32,
            first_vertex: 0,
            attributes: &attrs,
        }];
        let max_slot = self.image_slot.max(self.other_slot) as usize;
        let mut bound: Vec<Option<&Texture>> = vec![None; max_slot + 1];
        bound[self.image_slot as usize] = Some(&textures[0]);
        bound[self.other_slot as usize] = Some(&textures[1]);
        let color_mode = if blends { ColorMode::AlphaBlended } else { ColorMode::Unblended };
        let mesh = res.create_mesh(&MeshDesc {
            program: &self.program,
            projection_variant: ProjectionVariant::Mercator,
            extra_defines: &[],
            paint_attributes: None,
            color_mode,
            cull_face_mode: CullFaceMode::DISABLED,
            draw_mode: DrawMode::Triangles,
            vertex_bindings: &bindings,
            vertex_count: corners.len(),
            instance_bindings: &[],
            indexes: &indexes,
            ranges: &[DrawRange::indexes(6)],
            textures: &bound,
        })?;
        let pass = PassMesh { textures, blends, mesh };
        if index == self.passes.len() {
            self.passes.push(pass);
        } else {
            self.passes[index] = pass;
        }
        Ok(())
    }
}
