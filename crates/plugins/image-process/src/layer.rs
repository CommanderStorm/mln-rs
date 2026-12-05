//! The `org.maplibre.image-process` layer plugin implementation.

use std::sync::Arc;

use mln_plugin::{
    AttributeFormat, Color, ColorMode, CullFaceMode, DepthMode, DrawMode, DrawOptions, DrawRange, Draws, Error,
    EvaluateCx, EvaluatedLayer, Evaluation, Host, LayerDesc, LayerInput, LayerInstance, LayerPlugin, Mesh, MeshDesc,
    PrepareCx, Program, ProjectionVariant, RenderPasses, Resources, Result, SamplerState, Target, TerrainMode, Texture,
    TextureChannelType, TextureFilter, TextureFormat, TextureWrap, TileOrder, Vec2, VertexAttribute, VertexBinding,
};

use crate::members::{
    DESTINATION_MEMBER, GradientKind, NoiseAnchor, OPERATIONS_MEMBER, Operation, Operations, SOURCE_MEMBER, TargetName,
};
use crate::plan::{EvaluatedGradient, EvaluatedOperation, FrameParams, OriginalInput, Size, plan, unproject_plane};
use crate::program::create_program;

/// The style layer type name for [`ImageProcessPlugin`].
pub const LAYER_TYPE: &str = "org.maplibre.image-process";

/// Scratch passes draw into depthless offscreen targets; the final pass draws
/// onto the map or a shared target at the layer's depth so opaque layers above
/// can mask it with early-Z.
const SCRATCH_DRAW: DrawOptions = DrawOptions { order: 0, opaque: false, depth: DepthMode::Off, clip: false };
const MAIN_DRAW: DrawOptions =
    DrawOptions { order: 0, opaque: false, depth: DepthMode::Layer { sub_layer: 0, write: false }, clip: false };

/// Layer plugin for `org.maplibre.image-process`.
#[derive(Debug, Default)]
pub struct ImageProcessPlugin {
    program: Option<Program>,
    image_slot: u32,
    other_slot: u32,
    original_slot: u32,
}

impl ImageProcessPlugin {
    /// Creates an uninitialized `org.maplibre.image-process` plugin ready to
    /// register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None, image_slot: 0, other_slot: 0, original_slot: 0 }
    }
}

/// A pass's quad over what it draws into, with the textures it samples
/// (`[image, other, original]`).
struct PassMesh {
    textures: [Texture; 3],
    /// Whether it blends over what it draws into, as the last pass does.
    blends: bool,
    mesh: Mesh,
}

/// Per-layer render-thread instance for [`ImageProcessPlugin`]: the evaluated
/// source/operations, the animation clock origin, a cached 1×1 white texture
/// for standalone `gradient` layers without a source target, the scratch
/// targets of its passes but the last, and the meshes of the passes.
pub struct ImageProcessInstance {
    program: Program,
    image_slot: u32,
    other_slot: u32,
    original_slot: u32,
    source: Option<Arc<str>>,
    destination: Option<Arc<str>>,
    operations: Vec<EvaluatedOperation>,
    origin_time_ns: Option<i64>,
    white: Option<Texture>,
    scratch: Vec<(Target, TextureChannelType)>,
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
        self.original_slot = program.texture_slot("original")?;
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
            original_slot: self.original_slot,
            source: None,
            destination: None,
            operations: Vec::new(),
            origin_time_ns: None,
            white: None,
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
        self.destination = evaluated.member::<TargetName>(DESTINATION_MEMBER).map(|TargetName(name)| Arc::clone(name));
        self.operations.clear();
        let zero = Vec2::new(0.0, 0.0);
        let mut animated = false;
        if let Some(ops) = evaluated.member::<Operations>(OPERATIONS_MEMBER) {
            self.operations.reserve(ops.0.len());
            for op in &ops.0 {
                let eval_op = match op {
                    Operation::Blur { size } => EvaluatedOperation::Blur { size: cx.eval_expr_f32(size, 0.0) },
                    Operation::Noise { size, amount, speed, anchor } => {
                        let size = cx.eval_expr_f32(size, 0.0);
                        let amount = cx.eval_expr_f32(amount, 0.0);
                        let speed = cx.eval_expr_f32(speed, 0.0);
                        if size > 0.0 && amount > 0.0 && speed > 0.0 {
                            animated = true;
                        }
                        EvaluatedOperation::Noise { size, amount, speed, anchor: *anchor }
                    }
                    Operation::Threshold { cutoff } => {
                        EvaluatedOperation::Threshold { cutoff: cx.eval_expr_f32(cutoff, 0.5) }
                    }
                    Operation::Invert => EvaluatedOperation::Invert,
                    Operation::Sharpen { size, amount } => EvaluatedOperation::Sharpen {
                        size: cx.eval_expr_f32(size, 0.0),
                        amount: cx.eval_expr_f32(amount, 1.0),
                    },
                    Operation::HighPass { size } => EvaluatedOperation::HighPass { size: cx.eval_expr_f32(size, 0.0) },
                    Operation::Convolve { kernel } => EvaluatedOperation::Convolve { kernel: kernel.clone() },
                    Operation::Offset { translate } => {
                        EvaluatedOperation::Offset { translate: cx.eval_expr_vec2(translate, zero) }
                    }
                    Operation::Dilate { size } => EvaluatedOperation::Dilate { size: cx.eval_expr_f32(size, 0.0) },
                    Operation::Erode { size } => EvaluatedOperation::Erode { size: cx.eval_expr_f32(size, 0.0) },
                    Operation::Combine { target, mode } => {
                        EvaluatedOperation::Combine { target: Arc::clone(target), mode: *mode }
                    }
                    Operation::Opacity { value } => EvaluatedOperation::Opacity { value: cx.eval_expr_f32(value, 1.0) },
                    Operation::Color { color } => {
                        EvaluatedOperation::Color { color: cx.eval_expr_color(color, Color::WHITE) }
                    }
                    Operation::Luminance => EvaluatedOperation::Luminance,
                    Operation::Ramp { stops } => {
                        let evaluated_stops = stops
                            .iter()
                            .map(|stop| {
                                (cx.eval_expr_f32(&stop.at, 0.0), cx.eval_expr_color(&stop.color, Color::TRANSPARENT))
                            })
                            .collect();
                        EvaluatedOperation::Ramp { stops: evaluated_stops }
                    }
                    Operation::Gradient { kind } => {
                        let evaluated_kind = match kind {
                            GradientKind::Linear { angle, center, length } => EvaluatedGradient::Linear {
                                angle: cx.eval_expr_f32(angle, 0.0),
                                center: cx.eval_expr_vec2(center, zero),
                                length: length.as_ref().map(|expr| cx.eval_expr_f32(expr, 0.0)),
                            },
                            GradientKind::Radial { center, radius } => EvaluatedGradient::Radial {
                                center: cx.eval_expr_vec2(center, zero),
                                radius: radius.as_ref().map(|expr| cx.eval_expr_f32(expr, 0.0)),
                            },
                        };
                        EvaluatedOperation::Gradient { kind: evaluated_kind }
                    }
                    Operation::Bands { count, width } => EvaluatedOperation::Bands {
                        count: cx.eval_expr_f32(count, 0.0),
                        width: cx.eval_expr_f32(width, 0.5),
                    },
                };
                self.operations.push(eval_op);
            }
        }
        if let Some(now) = cx.time_point_ns() {
            let _ = self.origin_time_ns.get_or_insert(now);
        }
        if self.has_input() {
            Evaluation {
                passes: RenderPasses::TRANSLUCENT,
                needs_repaint: animated && cx.time_point_ns().is_some(),
                ..Evaluation::default()
            }
        } else {
            Evaluation::default()
        }
    }

    /// Draws each pass but the last into a scratch target, from the source
    /// target (or solid white when `org.maplibre:source-target` is omitted and
    /// the first operation is `gradient`) or the pass before, and the last in
    /// the layer's place. A layer without a source target whose first
    /// operation is not `gradient`, or that reads a target the frame doesn't
    /// have, draws nothing.
    fn prepare(&mut self, cx: &mut PrepareCx<'_, ()>, draws: &mut Draws<'_>) {
        if !self.has_input() {
            return;
        }
        let info = cx.frame().info();
        let view = cx.frame().view();
        let view_info = view.info();
        let frame = Size::new(info.width, info.height);
        let ratio = if info.pixel_ratio > 0.0 { info.pixel_ratio } else { 1.0 };
        let logical = [(frame.width as f32 / ratio).max(1.0), (frame.height as f32 / ratio).max(1.0)];
        let logical_size = Size::new(logical[0].ceil().max(1.0) as u32, logical[1].ceil().max(1.0) as u32);
        let (dest_w, dest_h) = cx.destination_size();
        let dest_size = Size::new(dest_w.max(1), dest_h.max(1));
        let source_info = self.source.as_deref().and_then(|s| cx.shared_target_info(s));
        let dest_info = self.destination.as_deref().and_then(|d| cx.shared_target_info(d));
        let source_size = source_info.map_or(dest_size, |t| Size::new(t.width.max(1), t.height.max(1)));
        let is_high = |ch: TextureChannelType| ch != TextureChannelType::UnsignedByte;
        let high_precision = source_info.is_some_and(|t| is_high(t.channel_type))
            || dest_info.is_some_and(|t| is_high(t.channel_type))
            || self.operations.iter().any(|op| {
                matches!(
                    op,
                    EvaluatedOperation::Combine { target, .. }
                        if cx.shared_target_info(target).is_some_and(|t| is_high(t.channel_type))
                )
            });
        let scratch_channel =
            if high_precision { TextureChannelType::HalfFloat } else { TextureChannelType::UnsignedByte };
        let elapsed_s = match info.time_point_ns {
            Some(now) => {
                let origin = *self.origin_time_ns.get_or_insert(now);
                (now.saturating_sub(origin)) as f64 * 1e-9
            }
            None => 0.0,
        };
        let needs_map_unproject = self.operations.iter().any(|op| {
            matches!(op, EvaluatedOperation::Noise { anchor: NoiseAnchor::Adaptive | NoiseAnchor::Map { .. }, .. })
        });
        let (origin_world, unproject) = if needs_map_unproject {
            let (wx, wy) = view.world_from_lat_lng(view_info.center).unwrap_or((0.5, 0.5));
            let world_size = 512.0 * view_info.zoom.exp2();
            let proj = cx.frame().camera_relative_projection([wx, wy, 0.0], false);
            ([wx, wy], unproject_plane(&proj, world_size))
        } else {
            ([0.0, 0.0], [[0.0; 4]; 3])
        };
        let frame_params = FrameParams {
            source_size,
            dest_size,
            logical,
            logical_size,
            high_precision,
            zoom: view_info.zoom,
            origin_world,
            elapsed_s,
            unproject,
        };
        let passes = plan(&self.operations, &frame_params);

        let source_tex = match self.source.as_deref() {
            Some(source) => {
                let Some(tex) = cx.read_shared_target(source) else {
                    return;
                };
                Some(tex)
            }
            None => None,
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
            let source_tex = if let Some(tex) = source_tex {
                tex
            } else {
                let Ok(tex) = self.ensure_white(&mut res) else {
                    return;
                };
                tex
            };
            let mut input = source_tex.clone();
            let mut scratch_textures: Vec<Texture> = Vec::with_capacity(scratch_count);
            for (index, (pass, other)) in passes.iter().zip(others).enumerate() {
                let other = other.unwrap_or_else(|| input.clone());
                let original = match pass.original {
                    Some(OriginalInput::Source) => source_tex.clone(),
                    Some(OriginalInput::Scratch(k)) => {
                        scratch_textures.get(k).cloned().unwrap_or_else(|| input.clone())
                    }
                    None => input.clone(),
                };
                if self.ensure_mesh(&mut res, index, [input.clone(), other, original], index == scratch_count).is_err()
                {
                    return;
                }
                if index < scratch_count {
                    let Ok(next_input) = self.ensure_scratch(&mut res, index, pass.size, scratch_channel) else {
                        return;
                    };
                    scratch_textures.push(next_input.clone());
                    input = next_input;
                }
            }
        }

        for (index, pass) in passes.iter().enumerate() {
            let (mut group, draw) = if index < scratch_count {
                (draws.target(&self.scratch[index].0), SCRATCH_DRAW)
            } else {
                (draws.main(), MAIN_DRAW)
            };
            let _ = group.set_block(&self.program, "process", bytemuck::bytes_of(&pass.block));
            let _ = group.push(&self.passes[index].mesh, draw, &[]);
        }
    }
}

impl ImageProcessInstance {
    /// Whether the layer has an input to draw from: either a declared
    /// `org.maplibre:source-target` or a pipeline starting with `gradient`.
    fn has_input(&self) -> bool {
        self.source.is_some() || matches!(self.operations.first(), Some(EvaluatedOperation::Gradient { .. }))
    }

    /// Returns a cached 1×1 opaque white texture used as the initial input when
    /// `org.maplibre:source-target` is omitted for a standalone `gradient`.
    fn ensure_white(&mut self, res: &mut Resources<'_>) -> Result<Texture> {
        if let Some(tex) = &self.white {
            return Ok(tex.clone());
        }
        let sampler = SamplerState {
            filter: TextureFilter::Linear,
            wrap_u: TextureWrap::Clamp,
            wrap_v: TextureWrap::Clamp,
            max_anisotropy: 1,
            mipmapped: false,
        };
        let tex = res.create_texture(TextureFormat::Rgba8Unorm, sampler)?;
        res.write_texture(&tex, &[255, 255, 255, 255], 1, 1)?;
        self.white = Some(tex.clone());
        Ok(tex)
    }

    /// Ensures the scratch target of the pass at `index` has `size` and
    /// `channel_type` and returns its color texture.
    fn ensure_scratch(
        &mut self,
        res: &mut Resources<'_>,
        index: usize,
        size: Size,
        channel_type: TextureChannelType,
    ) -> Result<Texture> {
        if index == self.scratch.len() {
            let target = res.create_target(size.width, size.height, channel_type, Color::TRANSPARENT)?;
            self.scratch.push((target, channel_type));
        } else if self.scratch[index].1 != channel_type {
            let target = res.create_target(size.width, size.height, channel_type, Color::TRANSPARENT)?;
            self.scratch[index] = (target, channel_type);
        }
        let target = &self.scratch[index].0;
        target.set_size(res, size.width, size.height)?;
        target.texture().ok_or_else(|| Error::native("scratch render target missing texture"))
    }

    /// Makes the mesh of the pass at `index` sample `textures`, blending
    /// where it `blends`: the one it has, for the same.
    fn ensure_mesh(
        &mut self,
        res: &mut Resources<'_>,
        index: usize,
        textures: [Texture; 3],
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
        let max_slot = self.image_slot.max(self.other_slot).max(self.original_slot) as usize;
        let mut bound: Vec<Option<&Texture>> = vec![None; max_slot + 1];
        bound[self.image_slot as usize] = Some(&textures[0]);
        bound[self.other_slot as usize] = Some(&textures[1]);
        bound[self.original_slot as usize] = Some(&textures[2]);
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
