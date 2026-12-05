//! How an image-process layer's evaluated operations become the passes it
//! draws, each a sample of its input through a kernel, then pointwise
//! operations.

use std::sync::Arc;

use mln_plugin::{Color, Vec2};

use crate::members::{Combine, MAX_RAMP_STOPS, NoiseAnchor};
use crate::program::ImageProcessUBO;

/// The most linear taps a blur takes each side of a texel (`weights[0]` holds
/// the center weight and 31 `(offset, weight)` pairs fill the remaining 62
/// floats of the 16-vec4 weight block). A wider blur halves its input first.
const MAX_TAPS: usize = 31;

/// The most halvings a wide blur performs before sampling.
const MAX_HALVINGS: u32 = 6;

/// Upper bound on Gaussian blur standard deviation in logical pixels.
const MAX_BLUR_SIGMA: f32 = 512.0;

/// The most samples per side a dilate or erode pass takes.
const MAX_MORPH_REACH: u32 = 64;

/// The most pointwise operations a single pass applies.
const MAX_OPS: usize = 8;

/// A blur's reach, in standard deviations.
const REACH: f32 = 3.0;

/// Minimum half-width of a threshold's antialiased edge, in coverage.
/// Fine enough for contours on half-float targets without background bleed.
const THRESHOLD_EDGE_FLOOR_HIGH: f32 = 1e-5;
/// Half-LSB floor for 8-bit (`UnsignedByte`) targets to avoid quantization steps.
const THRESHOLD_EDGE_FLOOR_STANDARD: f32 = 1.0 / 512.0;

// Kernel kinds stored in `kernel_info.x`.
#[cfg(test)]
const KERNEL_COPY: f32 = 0.0;
const KERNEL_BLUR: f32 = 1.0;
const KERNEL_CONVOLVE: f32 = 2.0;
const KERNEL_MORPH: f32 = 3.0;
const KERNEL_OFFSET: f32 = 4.0;

// Pointwise operation kinds stored in `ops[3 * i].x`.
const OP_THRESHOLD: f32 = 1.0;
const OP_INVERT: f32 = 2.0;
const OP_COLOR: f32 = 3.0;
const OP_OPACITY: f32 = 4.0;
const OP_LUMINANCE: f32 = 5.0;
const OP_RAMP: f32 = 6.0;
const OP_BANDS: f32 = 7.0;
const OP_GRADIENT: f32 = 8.0;
const OP_COMBINE: f32 = 9.0;
const OP_NOISE_ADAPTIVE: f32 = 10.0;
const OP_NOISE_ADAPTIVE_MOVING: f32 = 11.0;
const OP_NOISE_FIXED: f32 = 12.0;

/// Width and height in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl Size {
    pub(crate) const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// Frame and camera state needed to plan passes and populate uniforms.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameParams {
    /// Pixel size of the initial input texture (source shared target, or
    /// `dest_size` for standalone `gradient` layers).
    pub(crate) source_size: Size,
    /// Pixel size of the final output attachment (routed destination shared
    /// target, or the map framebuffer's device pixel size).
    pub(crate) dest_size: Size,
    /// Exact viewport size in logical pixels (`frame / pixel_ratio`).
    pub(crate) logical: [f32; 2],
    /// Integer logical pixel size (`ceil(logical)`).
    pub(crate) logical_size: Size,
    /// Whether this pipeline uses half-float precision (source, destination,
    /// or any combined target is `HalfFloat`/`Float`).
    pub(crate) high_precision: bool,
    /// Current map zoom.
    pub(crate) zoom: f64,
    /// Map center in normalized `[0, 1]` world coordinates (unwrapped).
    pub(crate) origin_world: [f64; 2],
    /// Elapsed animation time in seconds (`0.0` in static mode).
    pub(crate) elapsed_s: f64,
    /// Homography rows mapping NDC `(ndc_x, ndc_y, 1)` to camera-relative
    /// logical map pixels `(dx, dy, w)` on the `z = 0` plane.
    pub(crate) unproject: [[f32; 4]; 3],
}

/// Evaluated gradient parameters for the current frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum EvaluatedGradient {
    Linear { angle: f32, center: Vec2, length: Option<f32> },
    Radial { center: Vec2, radius: Option<f32> },
}

/// One operation evaluated at the current frame's zoom/camera/global state.
#[derive(Clone, Debug)]
pub(crate) enum EvaluatedOperation {
    Blur { size: f32 },
    Noise { size: f32, amount: f32, speed: f32, anchor: NoiseAnchor },
    Threshold { cutoff: f32 },
    Invert,
    Sharpen { size: f32, amount: f32 },
    HighPass { size: f32 },
    Convolve { kernel: Vec<f32> },
    Offset { translate: Vec2 },
    Dilate { size: f32 },
    Erode { size: f32 },
    Combine { target: Arc<str>, mode: Combine },
    Opacity { value: f32 },
    Color { color: Color },
    Luminance,
    Ramp { stops: Vec<(f32, Color)> },
    Gradient { kind: EvaluatedGradient },
    Bands { count: f32, width: f32 },
}

/// Which texture a blur-combining pass (`sharpen`, `high-pass`) samples as its
/// pre-blur `original` input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OriginalInput {
    /// The layer's source shared target.
    Source,
    /// The scratch target written by the earlier pass at this index.
    Scratch(usize),
}

/// How the final pass of a Gaussian blur combines with its pre-blur input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlurCombine {
    None,
    Sharpen,
    HighPass,
}

impl BlurCombine {
    const fn code(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Sharpen => 1.0,
            Self::HighPass => 2.0,
        }
    }
}

/// One pass of a frame's processing.
#[derive(Debug)]
pub(crate) struct Pass {
    /// The texels it draws: a scratch target's, or the frame's for the last
    /// pass.
    pub(crate) size: Size,
    /// The shared target its `combine` operations read.
    pub(crate) other: Option<Arc<str>>,
    /// The pre-blur input its `sharpen` or `high-pass` reads.
    pub(crate) original: Option<OriginalInput>,
    pub(crate) block: ImageProcessUBO,
}

impl Pass {
    /// A copy of an input into `size` texels, which applies its pointwise
    /// operations.
    fn copy(size: Size) -> Pass {
        Pass { size, other: None, original: None, block: ImageProcessUBO::default() }
    }

    fn ops(&self) -> usize {
        self.block.pass_info[2] as usize
    }

    fn has_ramp(&self) -> bool {
        self.block.pass_info[3] > 0.0
    }

    fn push_op(&mut self, a: [f32; 4], b: [f32; 4], d: [f32; 4]) {
        let at = 3 * self.ops();
        self.block.ops[at] = a;
        self.block.ops[at + 1] = b;
        self.block.ops[at + 2] = d;
        self.block.pass_info[2] += 1.0;
    }

    fn set_weight(&mut self, index: usize, value: f32) {
        self.block.weights[index / 4][index % 4] = value;
    }

    fn set_ramp(&mut self, stops: &[(f32, Color)]) {
        let count = stops.len().min(MAX_RAMP_STOPS);
        let mut prev_at = 0.0f32;
        for (i, &(raw_at, color)) in stops.iter().take(count).enumerate() {
            let at = raw_at.clamp(0.0, 1.0).max(prev_at);
            prev_at = at;
            self.block.ramp_at[i / 4][i % 4] = at;
            self.block.ramp_colors[i] = premultiplied(color);
        }
        self.block.pass_info[3] = count as f32;
    }
}

fn premultiplied(color: Color) -> [f32; 4] {
    color.to_premultiplied()
}

/// Computes the 3×3 homography rows mapping NDC `(ndc_x, ndc_y, 1)` to
/// camera-relative logical map pixels `(dx, dy, w)` on the `z = 0` plane,
/// from a column-major camera-relative projection matrix and `world_size`
/// (`512 * 2^zoom`).
pub(crate) fn unproject_plane(m: &[f32; 16], world_size: f64) -> [[f32; 4]; 3] {
    if !world_size.is_finite() || world_size <= 0.0 {
        return [[0.0; 4]; 3];
    }
    let inv_ws = 1.0 / world_size;
    // Rows (0, 1, 3) and columns (0, 1, 3) of `m`, with world X/Y scaled from
    // `[0, 1]` world units to logical map pixels at the current zoom.
    let h = [
        [f64::from(m[0]) * inv_ws, f64::from(m[4]) * inv_ws, f64::from(m[12])],
        [f64::from(m[1]) * inv_ws, f64::from(m[5]) * inv_ws, f64::from(m[13])],
        [f64::from(m[3]) * inv_ws, f64::from(m[7]) * inv_ws, f64::from(m[15])],
    ];
    let c00 = h[1][1] * h[2][2] - h[1][2] * h[2][1];
    let c01 = -(h[1][0] * h[2][2] - h[1][2] * h[2][0]);
    let c02 = h[1][0] * h[2][1] - h[1][1] * h[2][0];
    let det = h[0][0] * c00 + h[0][1] * c01 + h[0][2] * c02;
    if !det.is_finite() || det.abs() < 1e-18 {
        return [[0.0; 4]; 3];
    }
    let inv = [
        [c00, -(h[0][1] * h[2][2] - h[0][2] * h[2][1]), h[0][1] * h[1][2] - h[0][2] * h[1][1]],
        [c01, h[0][0] * h[2][2] - h[0][2] * h[2][0], -(h[0][0] * h[1][2] - h[0][2] * h[1][0])],
        [c02, -(h[0][0] * h[2][1] - h[0][1] * h[2][0]), h[0][0] * h[1][1] - h[0][1] * h[1][0]],
    ];
    // Normalize homogeneously so `wh.z == +1.0` at screen center `ndc = (0, 0, 1)`.
    let norm = if inv[2][2].abs() > 1e-18 { 1.0 / inv[2][2] } else { 1.0 / det };
    [
        [(inv[0][0] * norm) as f32, (inv[0][1] * norm) as f32, (inv[0][2] * norm) as f32, 0.0],
        [(inv[1][0] * norm) as f32, (inv[1][1] * norm) as f32, (inv[1][2] * norm) as f32, 0.0],
        [(inv[2][0] * norm) as f32, (inv[2][1] * norm) as f32, (inv[2][2] * norm) as f32, 0.0],
    ]
}

fn is_multi_tap(pass: &Pass) -> bool {
    let kind = pass.block.kernel_info[0];
    if kind == KERNEL_BLUR { pass.block.kernel_info[1] > 0.0 } else { kind == KERNEL_CONVOLVE || kind == KERNEL_MORPH }
}

fn has_more_pixels(a: Size, b: Size) -> bool {
    u64::from(a.width) * u64::from(a.height) > u64::from(b.width) * u64::from(b.height)
}

/// Plans the passes that apply `operations` from `params.source_size` to
/// `params.dest_size`. Multi-tap spatial kernels (`blur`, `morph`, `convolve`)
/// run at their working target size (`<= logical_size` for blur/morph) and
/// never upsample into a larger `dest_size`; a trailing 1-tap composite pass
/// carries pointwise operations at `dest_size` when needed.
pub(crate) fn plan(operations: &[EvaluatedOperation], params: &FrameParams) -> Vec<Pass> {
    let mut passes: Vec<Pass> = Vec::new();
    let source = params.source_size;
    let dest = params.dest_size;
    let logical = params.logical;
    let logical_size = params.logical_size;
    let has_room = |pass: &Pass| pass.ops() < MAX_OPS;

    for operation in operations {
        match operation {
            EvaluatedOperation::Blur { size } => {
                blur_like(&mut passes, *size, BlurCombine::None, 0.0, source, logical, logical_size);
            }
            EvaluatedOperation::Sharpen { size, amount } => {
                let amount = amount.clamp(0.0, 10.0);
                if amount > 0.0 {
                    blur_like(&mut passes, *size, BlurCombine::Sharpen, amount, source, logical, logical_size);
                }
            }
            EvaluatedOperation::HighPass { size } => {
                if *size <= 0.0 {
                    pointwise_pass(&mut passes, params, has_room).push_op(
                        [OP_OPACITY, 0.0, 0.0, 0.0],
                        [0.0; 4],
                        [0.0; 4],
                    );
                } else {
                    blur_like(&mut passes, *size, BlurCombine::HighPass, 0.0, source, logical, logical_size);
                }
            }
            EvaluatedOperation::Convolve { kernel } => {
                convolve(&mut passes, kernel, source, logical);
            }
            EvaluatedOperation::Dilate { size } => {
                morph(&mut passes, *size, false, source, logical, logical_size);
            }
            EvaluatedOperation::Erode { size } => {
                morph(&mut passes, *size, true, source, logical, logical_size);
            }
            EvaluatedOperation::Offset { translate } => {
                offset(&mut passes, *translate, source, logical);
            }
            EvaluatedOperation::Threshold { cutoff } => {
                let cutoff = cutoff.clamp(0.0, 1.0);
                pointwise_pass(&mut passes, params, has_room).push_op(
                    [OP_THRESHOLD, cutoff, 0.0, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                );
            }
            EvaluatedOperation::Invert => {
                pointwise_pass(&mut passes, params, has_room).push_op([OP_INVERT, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4]);
            }
            EvaluatedOperation::Color { color } => {
                pointwise_pass(&mut passes, params, has_room).push_op(
                    [OP_COLOR, 0.0, 0.0, 0.0],
                    premultiplied(*color),
                    [0.0; 4],
                );
            }
            EvaluatedOperation::Opacity { value } => {
                let opacity = value.clamp(0.0, 1.0);
                pointwise_pass(&mut passes, params, has_room).push_op(
                    [OP_OPACITY, opacity, 0.0, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                );
            }
            EvaluatedOperation::Luminance => {
                pointwise_pass(&mut passes, params, has_room).push_op(
                    [OP_LUMINANCE, 0.0, 0.0, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                );
            }
            EvaluatedOperation::Ramp { stops } => {
                if stops.is_empty() {
                    continue;
                }
                let free = |pass: &Pass| has_room(pass) && !pass.has_ramp();
                let pass = pointwise_pass(&mut passes, params, free);
                pass.set_ramp(stops);
                pass.push_op([OP_RAMP, 0.0, 0.0, 0.0], [0.0; 4], [0.0; 4]);
            }
            EvaluatedOperation::Bands { count, width } => {
                let count = count.max(0.0);
                let width = width.clamp(0.0, 1.0);
                pointwise_pass(&mut passes, params, has_room).push_op(
                    [OP_BANDS, count, width, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                );
            }
            EvaluatedOperation::Gradient { kind } => {
                let (a, b, d) = encode_gradient(*kind, logical);
                pointwise_pass(&mut passes, params, has_room).push_op(a, b, d);
            }
            EvaluatedOperation::Combine { target, mode } => {
                let free = |pass: &Pass| has_room(pass) && pass.other.as_ref().is_none_or(|other| other == target);
                let pass = pointwise_pass(&mut passes, params, free);
                pass.other = Some(Arc::clone(target));
                pass.push_op([OP_COMBINE, f32::from(*mode as u8), 0.0, 0.0], [0.0; 4], [0.0; 4]);
            }
            EvaluatedOperation::Noise { size, amount, speed, anchor } => {
                let amount = amount.clamp(0.0, 1.0);
                if *size <= 0.0 || amount <= 0.0 {
                    continue;
                }
                let (a, b, d) = encode_noise(*size, amount, speed.max(0.0), *anchor, params);
                let pass = pointwise_pass(&mut passes, params, has_room);
                if matches!(anchor, NoiseAnchor::Adaptive | NoiseAnchor::Map { .. }) {
                    pass.block.unproject = params.unproject;
                }
                pass.push_op(a, b, d);
            }
        }
    }

    if passes.is_empty() {
        passes.push(Pass::copy(dest));
    } else if let Some(last) = passes.last_mut() {
        if is_multi_tap(last) && has_more_pixels(dest, last.size) {
            passes.push(Pass::copy(dest));
        } else {
            last.size = dest;
        }
    }
    let half_logical = [logical[0] * 0.5, logical[1] * 0.5];
    let edge_floor = if params.high_precision { THRESHOLD_EDGE_FLOOR_HIGH } else { THRESHOLD_EDGE_FLOOR_STANDARD };
    for pass in &mut passes {
        let Size { width, height } = pass.size;
        pass.block.pass_info[0] = 1.0 / width.max(1) as f32;
        pass.block.pass_info[1] = 1.0 / height.max(1) as f32;
        pass.block.view_info = [half_logical[0], half_logical[1], edge_floor, 0.0];
    }
    passes
}

/// Returns the last pass if it can accept a pointwise operation without forcing
/// a multi-tap spatial kernel to upsample into a larger `dest_size`, or appends
/// a cheap 1-tap copy pass.
fn pointwise_pass<'a>(passes: &'a mut Vec<Pass>, params: &FrameParams, fits: impl Fn(&Pass) -> bool) -> &'a mut Pass {
    let pointwise_min = Size::new(
        params.dest_size.width.min(params.logical_size.width),
        params.dest_size.height.min(params.logical_size.height),
    );
    let can_reuse = passes
        .last()
        .is_some_and(|pass| fits(pass) && !(is_multi_tap(pass) && has_more_pixels(params.dest_size, pass.size)));
    if !can_reuse {
        let input = passes.last().map_or(params.source_size, |pass| pass.size);
        let size = Size::new(input.width.max(pointwise_min.width), input.height.max(pointwise_min.height));
        passes.push(Pass::copy(size));
    }
    let last = passes.len() - 1;
    let pass = &mut passes[last];
    if !is_multi_tap(pass) && (pass.size.width < pointwise_min.width || pass.size.height < pointwise_min.height) {
        pass.size = Size::new(pass.size.width.max(pointwise_min.width), pass.size.height.max(pointwise_min.height));
    }
    pass
}

fn encode_gradient(kind: EvaluatedGradient, logical: [f32; 2]) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let half = [logical[0] * 0.5, logical[1] * 0.5];
    match kind {
        EvaluatedGradient::Linear { angle, center, length } => {
            let (sin, cos) = angle.to_radians().sin_cos();
            // Angle 0° runs top to bottom (+Y), 90° clockwise runs right to left (-X).
            let direction = [-sin, cos];
            let default_len = 2.0 * ((half[0] * direction[0]).abs() + (half[1] * direction[1]).abs());
            let extent = length.unwrap_or(default_len).max(f32::MIN_POSITIVE);
            let per_px = 1.0 / extent;
            (
                [OP_GRADIENT, 0.0, 0.0, 0.0],
                [direction[0] * per_px, direction[1] * per_px, 0.0, 0.0],
                [center.x, center.y, 0.0, 0.0],
            )
        }
        EvaluatedGradient::Radial { center, radius } => {
            let farthest = (half[0] + center.x.abs()).hypot(half[1] + center.y.abs());
            let extent = radius.unwrap_or(farthest).max(f32::MIN_POSITIVE);
            let per_px = 1.0 / extent;
            ([OP_GRADIENT, 1.0, 0.0, 0.0], [0.0, 0.0, per_px, 0.0], [center.x, center.y, 0.0, 0.0])
        }
    }
}

fn encode_noise(
    size: f32,
    amount: f32,
    speed: f32,
    anchor: NoiseAnchor,
    params: &FrameParams,
) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let size = f64::from(size).max(1e-4);
    let zoom_floor = params.zoom.floor();
    let fade = (params.zoom - zoom_floor) as f32;
    let drift = params.elapsed_s * f64::from(speed) / size;
    let moving = speed > 0.0;
    let travel_a = [0.8 * drift, 0.6 * drift];
    let travel_b = [-0.6 * (drift + 128.0), 0.8 * (drift + 128.0)];

    match anchor {
        NoiseAnchor::Adaptive => {
            // Shader `world` is in camera-relative logical pixels at `params.zoom`.
            let scale = (zoom_floor - params.zoom).exp2() / size;
            let origin_scale = 512.0 * zoom_floor.exp2() / size;
            let offset = |mult: f64, travel: [f64; 2]| {
                [
                    (params.origin_world[0] * origin_scale * mult + travel[0]).rem_euclid(256.0) as f32,
                    (params.origin_world[1] * origin_scale * mult + travel[1]).rem_euclid(256.0) as f32,
                ]
            };
            let [cx, cy] = offset(1.0, travel_a);
            let [fx, fy] = offset(2.0, travel_a);
            if moving {
                let [cx2, cy2] = offset(1.0, travel_b);
                let [fx2, fy2] = offset(2.0, travel_b);
                ([OP_NOISE_ADAPTIVE_MOVING, amount, fade, scale as f32], [cx, cy, fx, fy], [cx2, cy2, fx2, fy2])
            } else {
                ([OP_NOISE_ADAPTIVE, amount, fade, scale as f32], [cx, cy, fx, fy], [0.0; 4])
            }
        }
        NoiseAnchor::Map { reference_zoom } => {
            let scale = (reference_zoom - params.zoom).exp2() / size;
            let origin_scale = 512.0 * reference_zoom.exp2() / size;
            let offset = |travel: [f64; 2]| {
                [
                    (params.origin_world[0] * origin_scale + travel[0]).rem_euclid(256.0) as f32,
                    (params.origin_world[1] * origin_scale + travel[1]).rem_euclid(256.0) as f32,
                ]
            };
            let [x1, y1] = offset(travel_a);
            let [x2, y2] = offset(travel_b);
            (
                [OP_NOISE_FIXED, amount, 0.0, scale as f32],
                [x1, y1, f32::from(u8::from(moving)), 0.0],
                [x2, y2, 0.0, 0.0],
            )
        }
        NoiseAnchor::Viewport => {
            let scale = 1.0 / size;
            let offset = |travel: [f64; 2]| [travel[0].rem_euclid(256.0) as f32, travel[1].rem_euclid(256.0) as f32];
            let [x1, y1] = offset(travel_a);
            let [x2, y2] = offset(travel_b);
            (
                [OP_NOISE_FIXED, amount, 1.0, scale as f32],
                [x1, y1, f32::from(u8::from(moving)), 0.0],
                [x2, y2, 0.0, 0.0],
            )
        }
    }
}

/// Adds the passes of a Gaussian blur, sharpen, or high-pass of `sigma`
/// logical pixels: halving copies until the kernel fits within `MAX_TAPS`,
/// then separable X and Y blur passes (and a full-resolution restore pass
/// when a halved blur combines with its pre-blur `original`).
fn blur_like(
    passes: &mut Vec<Pass>,
    size: f32,
    combine: BlurCombine,
    amount: f32,
    frame: Size,
    logical: [f32; 2],
    logical_size: Size,
) {
    let sigma = size.clamp(0.0, MAX_BLUR_SIGMA);
    if sigma <= 0.0 {
        return;
    }
    let original_source =
        if passes.is_empty() { OriginalInput::Source } else { OriginalInput::Scratch(passes.len() - 1) };
    let initial_size = passes.last().map_or(frame, |pass| pass.size);
    let mut input = initial_size;
    let logical_w = logical[0].max(1.0);
    let logical_h = logical[1].max(1.0);
    let texels = |size: Size| sigma * size.width as f32 / logical_w;

    let mut halvings = 0u32;
    while halvings < MAX_HALVINGS
        && (REACH * texels(input)).ceil() as usize > 2 * MAX_TAPS
        && input.width > 1
        && input.height > 1
    {
        input = Size::new(input.width.div_ceil(2), input.height.div_ceil(2));
        passes.push(Pass::copy(input));
        halvings += 1;
    }

    // Compensate for the box/tent variance introduced when downsampling below
    // logical pixel resolution and bilinearly upsampling back.
    let down = (logical_w / input.width.max(1) as f32).max(1.0);
    let effective_sigma = if halvings > 0 && down > 1.0 {
        let added = (down * down - 1.0) / 12.0 + down * down / 6.0;
        (sigma * sigma - added).max(0.0).sqrt()
    } else {
        sigma
    };

    let blur_out = Size::new(input.width.min(logical_size.width), input.height.min(logical_size.height));
    let mut along_x = Pass::copy(blur_out);
    let sigma_x = effective_sigma * input.width as f32 / logical_w;
    write_blur_taps(&mut along_x, sigma_x, [1.0 / input.width.max(1) as f32, 0.0], BlurCombine::None, 0.0);
    passes.push(along_x);

    let sigma_y = effective_sigma * blur_out.height as f32 / logical_h;
    if combine != BlurCombine::None && (halvings > 0 || blur_out != initial_size) {
        // Complete the blur at the reduced size, then restore at full input
        // resolution while combining against `original_source`.
        let mut along_y = Pass::copy(blur_out);
        write_blur_taps(&mut along_y, sigma_y, [0.0, 1.0 / blur_out.height.max(1) as f32], BlurCombine::None, 0.0);
        passes.push(along_y);

        let mut restore = Pass::copy(initial_size);
        restore.original = Some(original_source);
        restore.block.kernel_info = [KERNEL_BLUR, 0.0, combine.code(), amount];
        restore.set_weight(0, 1.0);
        passes.push(restore);
    } else {
        let y_out = if combine == BlurCombine::None { blur_out } else { initial_size };
        let mut along_y = Pass::copy(y_out);
        if combine != BlurCombine::None {
            along_y.original = Some(original_source);
        }
        write_blur_taps(&mut along_y, sigma_y, [0.0, 1.0 / blur_out.height.max(1) as f32], combine, amount);
        passes.push(along_y);
    }
}

/// Writes a Gaussian blur kernel of `sigma` texels along `step` (one texel in
/// uv) into `pass.block`, using linear texture taps.
fn write_blur_taps(pass: &mut Pass, sigma: f32, step: [f32; 2], combine: BlurCombine, amount: f32) {
    if sigma <= 0.0 {
        pass.block.kernel_info = [KERNEL_BLUR, 0.0, combine.code(), amount];
        pass.block.step = [step[0], step[1], 0.0, 0.0];
        pass.set_weight(0, 1.0);
        return;
    }
    let reach = ((REACH * sigma).ceil() as usize).clamp(1, 2 * MAX_TAPS);
    let weight = |texel: usize| (-((texel * texel) as f32) / (2.0 * sigma * sigma)).exp();
    let total = 1.0 + 2.0 * (1..=reach).map(weight).sum::<f32>();
    pass.set_weight(0, 1.0 / total);
    let mut count = 0usize;
    for first in (1..=reach).step_by(2) {
        let a = weight(first) / total;
        let b = if first < reach { weight(first + 1) / total } else { 0.0 };
        // A narrow Gaussian's weights past the center can underflow to 0.
        if a + b == 0.0 {
            break;
        }
        let offset = (first as f32 * a + (first + 1) as f32 * b) / (a + b);
        pass.set_weight(1 + 2 * count, offset);
        pass.set_weight(2 + 2 * count, a + b);
        count += 1;
    }
    pass.block.kernel_info = [KERNEL_BLUR, count as f32, combine.code(), amount];
    pass.block.step = [step[0], step[1], 0.0, 0.0];
}

fn convolve(passes: &mut Vec<Pass>, kernel: &[f32], frame: Size, logical: [f32; 2]) {
    let side = match kernel.len() {
        9 => 3,
        25 => 5,
        49 => 7,
        _ => return,
    };
    let output = passes.last().map_or(frame, |pass| pass.size);
    let mut pass = Pass::copy(output);
    pass.block.kernel_info = [KERNEL_CONVOLVE, side as f32, 0.0, 0.0];
    pass.block.step = [1.0 / logical[0].max(1.0), 1.0 / logical[1].max(1.0), 0.0, 0.0];
    for (i, &w) in kernel.iter().enumerate() {
        pass.set_weight(i, w);
    }
    passes.push(pass);
}

fn morph(passes: &mut Vec<Pass>, size: f32, erode: bool, frame: Size, logical: [f32; 2], logical_size: Size) {
    let size = size.clamp(0.0, MAX_MORPH_REACH as f32);
    if size <= 0.0 {
        return;
    }
    let logical_w = logical[0].max(1.0);
    let logical_h = logical[1].max(1.0);
    let input = passes.last().map_or(frame, |pass| pass.size);
    let output = Size::new(input.width.min(logical_size.width), input.height.min(logical_size.height));
    let erode_flag = if erode { 1.0 } else { 0.0 };

    let reach_x = ((size * input.width as f32 / logical_w).round() as u32).clamp(1, MAX_MORPH_REACH);
    let step_x = (size / reach_x as f32) / logical_w;
    let mut along_x = Pass::copy(output);
    along_x.block.kernel_info = [KERNEL_MORPH, reach_x as f32, erode_flag, 0.0];
    along_x.block.step = [step_x, 0.0, 0.0, 0.0];
    passes.push(along_x);

    let reach_y = ((size * output.height as f32 / logical_h).round() as u32).clamp(1, MAX_MORPH_REACH);
    let step_y = (size / reach_y as f32) / logical_h;
    let mut along_y = Pass::copy(output);
    along_y.block.kernel_info = [KERNEL_MORPH, reach_y as f32, erode_flag, 0.0];
    along_y.block.step = [0.0, step_y, 0.0, 0.0];
    passes.push(along_y);
}

fn offset(passes: &mut Vec<Pass>, translate: Vec2, frame: Size, logical: [f32; 2]) {
    if translate.x == 0.0 && translate.y == 0.0 {
        return;
    }
    let output = passes.last().map_or(frame, |pass| pass.size);
    let mut pass = Pass::copy(output);
    pass.block.kernel_info = [KERNEL_OFFSET, 0.0, 0.0, 0.0];
    pass.block.step = [0.0, 0.0, -translate.x / logical[0].max(1.0), -translate.y / logical[1].max(1.0)];
    passes.push(pass);
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;

    use super::*;

    fn sizes(passes: &[Pass]) -> Vec<(u32, u32)> {
        passes.iter().map(|pass| (pass.size.width, pass.size.height)).collect()
    }

    const FRAME: Size = Size::new(200, 100);
    const LOGICAL: Size = Size::new(100, 50);

    fn params() -> FrameParams {
        FrameParams {
            source_size: FRAME,
            dest_size: FRAME,
            logical: [LOGICAL.width as f32, LOGICAL.height as f32],
            logical_size: LOGICAL,
            high_precision: false,
            zoom: 5.25,
            origin_world: [0.5, 0.5],
            elapsed_s: 0.0,
            unproject: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        }
    }

    fn read_weight(block: &ImageProcessUBO, i: usize) -> f32 {
        block.weights[i / 4][i % 4]
    }

    #[test]
    fn pointwise_operations_draw_in_one_pass_at_the_frames_size() {
        let operations = [
            EvaluatedOperation::Threshold { cutoff: 0.2 },
            EvaluatedOperation::Opacity { value: 0.5 },
            EvaluatedOperation::Combine { target: "other".into(), mode: Combine::Max },
        ];
        let passes = plan(&operations, &params());
        assert_eq!(sizes(&passes), [(200, 100)]);
        let block = &passes[0].block;
        assert_eq!(block.pass_info, [1.0 / 200.0, 1.0 / 100.0, 3.0, 0.0]);
        assert_eq!(block.ops[0], [OP_THRESHOLD, 0.2, 0.0, 0.0]);
        assert_eq!(block.ops[6], [OP_COMBINE, 2.0, 0.0, 0.0]);
        assert_eq!(passes[0].other.as_deref(), Some("other"));
        assert_eq!(block.kernel_info[0], KERNEL_COPY, "a copy takes no kernel");
    }

    #[test]
    fn a_blur_runs_both_axes_at_logical_size_and_composites_pointwise_ops_at_dest_size() {
        let operations = [EvaluatedOperation::Blur { size: 2.0 }, EvaluatedOperation::Threshold { cutoff: 0.5 }];
        let passes = plan(&operations, &params());
        // Along X & Y run at logical (100x50); 1-tap composite applies threshold at full 2x dest (200x100).
        assert_eq!(sizes(&passes), [(100, 50), (100, 50), (200, 100)]);
        // Along x, from the 2x source's texels: 4 of them a logical pixel's 2.
        assert_eq!(passes[0].block.kernel_info[..2], [KERNEL_BLUR, 6.0]);
        assert_eq!(passes[0].block.step[..2], [1.0 / 200.0, 0.0]);
        assert_eq!(passes[1].block.kernel_info[..2], [KERNEL_BLUR, 3.0]);
        assert_eq!(passes[1].block.step[..2], [0.0, 1.0 / 50.0]);
        assert_eq!(passes[1].block.pass_info[2], 0.0);
        assert_eq!(passes[2].block.kernel_info[0], KERNEL_COPY);
        assert_eq!(passes[2].block.pass_info[2], 1.0);
        let block = &passes[1].block;
        let taps: f32 = (0..3).map(|tap| read_weight(block, 2 + 2 * tap)).sum();
        assert_abs_diff_eq!(read_weight(block, 0) + 2.0 * taps, 1.0, epsilon = 1e-5);
    }

    #[test]
    fn a_scaled_source_blurs_at_source_scale_and_fuses_when_dest_matches() {
        let half = Size::new(50, 25);
        let to_map = FrameParams { source_size: half, dest_size: FRAME, ..params() };
        let passes =
            plan(&[EvaluatedOperation::Blur { size: 6.0 }, EvaluatedOperation::Opacity { value: 0.8 }], &to_map);
        assert_eq!(sizes(&passes), [(50, 25), (50, 25), (200, 100)]);
        assert_eq!(passes[2].block.kernel_info[0], KERNEL_COPY);
        assert_eq!(passes[2].block.pass_info[2], 1.0);

        let to_same = FrameParams { source_size: half, dest_size: half, ..params() };
        let same_passes =
            plan(&[EvaluatedOperation::Blur { size: 6.0 }, EvaluatedOperation::Opacity { value: 0.8 }], &to_same);
        assert_eq!(sizes(&same_passes), [(50, 25), (50, 25)]);
        assert_eq!(same_passes[1].block.pass_info[2], 1.0);
    }

    #[test]
    fn a_blur_too_narrow_to_reach_a_neighbor_takes_no_taps() {
        for size in [0.04, 1e-23] {
            let passes = plan(&[EvaluatedOperation::Blur { size }], &params());
            assert_eq!(passes[1].block.kernel_info[1], 0.0, "only the center at {size}");
            assert_eq!(read_weight(&passes[1].block, 0), 1.0, "full center weight at {size}");
            for pass in &passes {
                assert!(pass.block.weights.as_flattened().iter().all(|value| value.is_finite()), "at {size}");
            }
        }
    }

    #[test]
    fn a_wide_blur_runs_on_its_input_halved_without_upsampling_blur_y() {
        let passes = plan(&[EvaluatedOperation::Blur { size: 40.0 }], &params());
        // 40 logical pixels are 80 of the 2x source's, then 40, then 20 texels:
        // 60 a side at three deviations. Both blur X and Y run at 50x25, then
        // a 1-tap composite draws to 200x100.
        assert_eq!(sizes(&passes), [(100, 50), (50, 25), (50, 25), (50, 25), (200, 100)]);
        assert_eq!(passes[2].block.kernel_info[1], 30.0);
        assert_eq!(passes[4].block.kernel_info[0], KERNEL_COPY);
    }

    #[test]
    fn a_wide_sharpen_restores_against_its_pre_blur_input_and_fuses_trailing_pointwise() {
        let ops = [
            EvaluatedOperation::Offset { translate: Vec2::new(4.0, 0.0) },
            EvaluatedOperation::Sharpen { size: 40.0, amount: 1.5 },
            EvaluatedOperation::Invert,
        ];
        let passes = plan(&ops, &params());
        // Pass 0: offset -> scratch[0] (200x100)
        // Pass 1..=2: halvings (100x50, 50x25)
        // Pass 3..=4: BlurX, BlurY at (50x25)
        // Pass 5: Restore (sharpen) at (200x100), original = Scratch(0), with Invert fused
        assert_eq!(passes.len(), 6);
        assert_eq!(passes[0].block.kernel_info[0], KERNEL_OFFSET);
        assert_eq!(passes[5].original, Some(OriginalInput::Scratch(0)));
        assert_eq!(passes[5].block.kernel_info, [KERNEL_BLUR, 0.0, 1.0, 1.5]);
        assert_eq!(passes[5].block.pass_info[2], 1.0);
        assert_eq!(passes[5].block.ops[0][0], OP_INVERT);
    }

    #[test]
    fn narrow_high_pass_runs_blur_at_logical_and_restores_against_source() {
        let passes = plan(&[EvaluatedOperation::HighPass { size: 3.0 }], &params());
        // 2x source -> BlurX & BlurY at 1x logical (100x50), then 1-tap restore at 2x (200x100).
        assert_eq!(passes.len(), 3);
        assert_eq!(sizes(&passes), [(100, 50), (100, 50), (200, 100)]);
        assert_eq!(passes[2].original, Some(OriginalInput::Source));
        assert_eq!(passes[2].block.kernel_info[2], 2.0);

        let logical_source = FrameParams { source_size: LOGICAL, dest_size: LOGICAL, ..params() };
        let same = plan(&[EvaluatedOperation::HighPass { size: 3.0 }], &logical_source);
        assert_eq!(same.len(), 2);
        assert_eq!(same[1].original, Some(OriginalInput::Source));
        assert_eq!(same[1].block.kernel_info[2], 2.0);

        let zero = plan(&[EvaluatedOperation::HighPass { size: 0.0 }], &params());
        assert_eq!(zero.len(), 1);
        assert_eq!(zero[0].block.ops[0], [OP_OPACITY, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_second_target_or_second_ramp_starts_a_new_pass() {
        let operations = [
            EvaluatedOperation::Combine { target: "a".into(), mode: Combine::Multiply },
            EvaluatedOperation::Combine { target: "a".into(), mode: Combine::Over },
            EvaluatedOperation::Combine { target: "b".into(), mode: Combine::Under },
            EvaluatedOperation::Ramp { stops: vec![(0.0, Color::BLACK), (1.0, Color::WHITE)] },
            EvaluatedOperation::Ramp { stops: vec![(0.5, Color::BLACK), (0.2, Color::WHITE)] },
        ];
        let passes = plan(&operations, &params());
        assert_eq!(sizes(&passes), [(200, 100), (200, 100), (200, 100)]);
        assert_eq!(passes[0].other.as_deref(), Some("a"));
        assert_eq!(passes[0].block.pass_info[2], 2.0);
        assert_eq!(passes[1].other.as_deref(), Some("b"));
        assert_eq!(passes[1].block.pass_info[3], 2.0);
        assert_eq!(passes[2].block.pass_info[3], 2.0);
        // Out-of-order second stop is clamped monotonically to the preceding stop.
        assert_eq!(passes[2].block.ramp_at[0][0], 0.5);
        assert_eq!(passes[2].block.ramp_at[0][1], 0.5);
    }

    #[test]
    fn dilate_erode_convolve_and_offset_encode_cleanly() {
        let ops = [
            EvaluatedOperation::Dilate { size: 3.0 },
            EvaluatedOperation::Convolve { kernel: vec![0.0, -1.0, 0.0, -1.0, 5.0, -1.0, 0.0, -1.0, 0.0] },
            EvaluatedOperation::Offset { translate: Vec2::new(6.0, -4.0) },
            EvaluatedOperation::Bands { count: 4.0, width: 0.5 },
        ];
        let passes = plan(&ops, &params());
        // Dilate = 2 passes, Convolve = 1 pass, Offset + Bands = 1 pass
        assert_eq!(passes.len(), 4);
        assert_eq!(passes[0].block.kernel_info, [KERNEL_MORPH, 6.0, 0.0, 0.0]);
        assert_eq!(passes[1].block.kernel_info, [KERNEL_MORPH, 3.0, 0.0, 0.0]);
        assert_eq!(passes[2].block.kernel_info, [KERNEL_CONVOLVE, 3.0, 0.0, 0.0]);
        assert_eq!(read_weight(&passes[2].block, 4), 5.0);
        assert_eq!(passes[3].block.kernel_info[0], KERNEL_OFFSET);
        assert_eq!(passes[3].block.step, [0.0, 0.0, -6.0 / 100.0, 4.0 / 50.0]);
        assert_eq!(passes[3].block.pass_info[2], 1.0);
        assert_eq!(passes[3].block.ops[0], [OP_BANDS, 4.0, 0.5, 0.0]);
    }

    #[test]
    fn no_operations_copy_the_source() {
        let passes = plan(&[EvaluatedOperation::Blur { size: 0.0 }], &params());
        assert_eq!(sizes(&passes), [(200, 100)]);
        assert_eq!(passes[0].block.pass_info, [1.0 / 200.0, 0.01, 0.0, 0.0]);
        assert_eq!(passes[0].block.kernel_info, [0.0; 4]);
    }

    #[test]
    fn unproject_plane_round_trips_a_tilted_turned_projection() {
        // Synthetic camera-relative projection mapping normalized world (dx, dy, 0) to clip.
        let world_size = 512.0 * 14.0f64.exp2();
        let (c, s) = (0.5f64.cos(), 0.5f64.sin());
        let px_to_clip = [
            [0.004 * c, 0.002 * s, 0.0, 0.0003],
            [-0.004 * s, 0.002 * c, 0.0, 0.00015],
            [0.0, 0.0, 1.0, 0.0],
            [0.05, -0.08, 0.4, 1.0],
        ];
        // Column-major matrix with world_size baked into columns 0 and 1.
        let mut m = [0.0f32; 16];
        for row in 0..4 {
            m[row] = (px_to_clip[0][row] * world_size) as f32;
            m[4 + row] = (px_to_clip[1][row] * world_size) as f32;
            m[8 + row] = px_to_clip[2][row] as f32;
            m[12 + row] = px_to_clip[3][row] as f32;
        }
        let rows = unproject_plane(&m, world_size);
        for px in [[0.0, 0.0], [120.0, -40.0], [-250.0, 180.0]] {
            let clip = |r: usize| px_to_clip[0][r] * px[0] + px_to_clip[1][r] * px[1] + px_to_clip[3][r];
            let ndc = [clip(0) / clip(3), clip(1) / clip(3), 1.0];
            let h = [
                (0..3).map(|k| f64::from(rows[0][k]) * ndc[k]).sum::<f64>(),
                (0..3).map(|k| f64::from(rows[1][k]) * ndc[k]).sum::<f64>(),
                (0..3).map(|k| f64::from(rows[2][k]) * ndc[k]).sum::<f64>(),
            ];
            assert_abs_diff_eq!(h[0] / h[2], px[0], epsilon = 1e-2);
            assert_abs_diff_eq!(h[1] / h[2], px[1], epsilon = 1e-2);
        }
    }
}
