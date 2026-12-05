//! The crate's style extension members, the values they parse to, and the
//! router that turns them into the frames' shared targets and the layers'
//! routes.

use std::any::Any;
use std::sync::Arc;

use mln_plugin::{
    Color, CompiledExpr, Error, ExprCompileCx, MemberPlace, Result, Routes, StyleMember, StyleView, TargetRouter,
    TextureChannelType, Vec2,
};
use serde_json::Value;

/// The style's root `org.maplibre:targets` member name.
pub(crate) const TARGETS_MEMBER: &str = "org.maplibre:targets";

/// A layer's `org.maplibre:destination-target` member name.
pub(crate) const DESTINATION_MEMBER: &str = "org.maplibre:destination-target";

/// An image-process layer's `org.maplibre:source-target` member name.
pub(crate) const SOURCE_MEMBER: &str = "org.maplibre:source-target";

/// An image-process layer's `org.maplibre:operations` member name.
pub(crate) const OPERATIONS_MEMBER: &str = "org.maplibre:operations";

/// The most stops a `ramp` operation accepts.
pub(crate) const MAX_RAMP_STOPS: usize = 8;

/// One declared shared target in `org.maplibre:targets`.
#[derive(Debug, PartialEq)]
pub(crate) struct TargetDecl {
    pub(crate) id: Arc<str>,
    pub(crate) precision: TextureChannelType,
    pub(crate) max_scale: Option<f32>,
}

/// The shared targets the style declares, in its order.
#[derive(Debug, PartialEq)]
pub(crate) struct Targets(pub(crate) Vec<TargetDecl>);

/// The name of a shared target that a layer draws into or reads.
#[derive(Debug, PartialEq)]
pub(crate) struct TargetName(pub(crate) Arc<str>);

/// What an image-process layer does to what it reads, in order.
#[derive(Debug, Default)]
pub(crate) struct Operations(pub(crate) Vec<Operation>);

/// The coordinate system and scale of a `noise` lattice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NoiseAnchor {
    /// Map coordinates, fading between octaves at consecutive integer zooms.
    Adaptive,
    /// Map coordinates, with feature size in logical pixels at `reference_zoom`.
    Map { reference_zoom: f64 },
    /// Logical pixels from the viewport's top-left corner.
    Viewport,
}

/// One `(coverage, color)` stop in a `ramp` operation.
#[derive(Debug)]
pub(crate) struct RampStop {
    pub(crate) at: CompiledExpr<f32>,
    pub(crate) color: CompiledExpr<Color>,
}

/// The shape of a `gradient` operation.
#[derive(Debug)]
pub(crate) enum GradientKind {
    /// Along `angle` degrees clockwise from top to bottom through `center`,
    /// running 0 to 1 over `length` logical pixels (or the view corner to
    /// corner along `angle` when omitted).
    Linear { angle: CompiledExpr<f32>, center: CompiledExpr<Vec2>, length: Option<CompiledExpr<f32>> },
    /// Outward from `center`, reaching 1 at `radius` logical pixels (or the
    /// farthest view corner when omitted).
    Radial { center: CompiledExpr<Vec2>, radius: Option<CompiledExpr<f32>> },
}

/// One of an image-process layer's operations, on premultiplied colors,
/// whose alpha is their coverage. Sizes and offsets are logical pixels;
/// numbers, colors, and 2D vectors may follow the zoom and camera.
#[derive(Debug)]
pub(crate) enum Operation {
    /// A Gaussian blur whose standard deviation is `size` logical pixels.
    Blur { size: CompiledExpr<f32> },
    /// Perturbs coverage by up to `amount` (0–1) of gradient noise with
    /// features `size` logical pixels across, drifting at `speed` logical
    /// pixels per second when positive.
    Noise { size: CompiledExpr<f32>, amount: CompiledExpr<f32>, speed: CompiledExpr<f32>, anchor: NoiseAnchor },
    /// Coverage above `cutoff`, from 0 to 1, made whole and below it none,
    /// antialiased over an edge centered on the cutoff.
    Threshold { cutoff: CompiledExpr<f32> },
    /// Coverage becomes its absence (`1 - a`).
    Invert,
    /// Unsharp mask: pushes each pixel `amount` away from its Gaussian blur
    /// of standard deviation `size`.
    Sharpen { size: CompiledExpr<f32>, amount: CompiledExpr<f32> },
    /// Coverage beyond its Gaussian blur of standard deviation `size`:
    /// highlights the band inside an edge.
    HighPass { size: CompiledExpr<f32> },
    /// Square convolution of 3×3, 5×5, or 7×7 weights, row by row.
    Convolve { kernel: Vec<f32> },
    /// Shifts the image by `translate` logical pixels, right and down.
    Offset { translate: CompiledExpr<Vec2> },
    /// Separable square morphological dilation of radius `size` logical pixels.
    Dilate { size: CompiledExpr<f32> },
    /// Separable square morphological erosion of radius `size` logical pixels.
    Erode { size: CompiledExpr<f32> },
    /// The image put together with the shared target `target`'s, as `mode`
    /// says.
    Combine { target: Arc<str>, mode: Combine },
    /// Coverage scaled by `value`, from 0 to 1.
    Opacity { value: CompiledExpr<f32> },
    /// Every pixel painted `color`, its coverage kept.
    Color { color: CompiledExpr<Color> },
    /// Coverage from Rec.709 luminance, painted white.
    Luminance,
    /// Coverage mapped through ordered `(coverage, color)` stops.
    Ramp { stops: Vec<RampStop> },
    /// Replaces coverage with a viewport-space linear or radial gradient.
    Gradient { kind: GradientKind },
    /// Turns coverage into `count` antialiased stripes of duty cycle `width`.
    Bands { count: CompiledExpr<f32>, width: CompiledExpr<f32> },
}

/// How [`Operation::Combine`] puts another target's image with the one it
/// processes. The shaders know each by its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Combine {
    /// Only where the other covers: a mask.
    Multiply,
    /// Only where the other doesn't: a cut-out.
    Subtract,
    /// Each channel's more of the two.
    Max,
    /// Each channel's less of the two.
    Min,
    /// The other drawn over it.
    Over,
    /// The other drawn beneath it.
    Under,
}

const COMBINES: [(&str, Combine); 6] = [
    ("multiply", Combine::Multiply),
    ("subtract", Combine::Subtract),
    ("max", Combine::Max),
    ("min", Combine::Min),
    ("over", Combine::Over),
    ("under", Combine::Under),
];

pub(crate) struct TargetsMember;

impl StyleMember for TargetsMember {
    fn name(&self) -> &str {
        TARGETS_MEMBER
    }

    fn place(&self) -> MemberPlace {
        MemberPlace::Root
    }

    fn parse(&self, json: &str, _cx: &mut ExprCompileCx<'_>) -> Result<Box<dyn Any + Send + Sync>> {
        let value = parse_json(json)?;
        Ok(Box::new(parse_targets(&value)?))
    }
}

pub(crate) struct DestinationMember;

impl StyleMember for DestinationMember {
    fn name(&self) -> &str {
        DESTINATION_MEMBER
    }

    fn place(&self) -> MemberPlace {
        MemberPlace::Layer
    }

    fn parse(&self, json: &str, _cx: &mut ExprCompileCx<'_>) -> Result<Box<dyn Any + Send + Sync>> {
        let value = parse_json(json)?;
        Ok(Box::new(TargetName(name(&value)?)))
    }
}

pub(crate) struct SourceMember;

impl StyleMember for SourceMember {
    fn name(&self) -> &str {
        SOURCE_MEMBER
    }

    fn place(&self) -> MemberPlace {
        MemberPlace::Layer
    }

    fn parse(&self, json: &str, _cx: &mut ExprCompileCx<'_>) -> Result<Box<dyn Any + Send + Sync>> {
        let value = parse_json(json)?;
        Ok(Box::new(TargetName(name(&value)?)))
    }
}

pub(crate) struct OperationsMember;

impl StyleMember for OperationsMember {
    fn name(&self) -> &str {
        OPERATIONS_MEMBER
    }

    fn place(&self) -> MemberPlace {
        MemberPlace::Layer
    }

    fn parse(&self, json: &str, cx: &mut ExprCompileCx<'_>) -> Result<Box<dyn Any + Send + Sync>> {
        let value = parse_json(json)?;
        Ok(Box::new(parse_operations(&value, cx)?))
    }
}

/// The router of the crate's members: the style's targets, and each layer
/// with a destination routed into it.
pub(crate) struct ImageProcessRouter;

impl TargetRouter for ImageProcessRouter {
    fn route(&self, style: &StyleView<'_>, routes: &mut Routes<'_>) {
        if let Some(targets) = style.root_member::<Targets>(TARGETS_MEMBER) {
            for target in &targets.0 {
                let _ = routes.target_with_max_scale(&target.id, target.precision, target.max_scale);
            }
        }
        for index in 0..style.layer_count() {
            if let (Some(id), Some(TargetName(to))) =
                (style.layer_id(index), style.layer_member::<TargetName>(index, DESTINATION_MEMBER))
            {
                let _ = routes.route(id, to);
            }
        }
    }
}

fn parse_json(json: &str) -> Result<Value> {
    serde_json::from_str(json).map_err(|err| Error::invalid_argument(format!("invalid JSON: {err}")))
}

fn name(value: &Value) -> Result<Arc<str>> {
    value.as_str().map(Arc::from).ok_or_else(|| Error::invalid_argument("expected a target's id"))
}

/// Fails on a member of the object `object` that isn't among `members`.
fn only(object: &serde_json::Map<String, Value>, members: &[&str]) -> Result<()> {
    for key in object.keys() {
        if !members.contains(&key.as_str()) {
            return Err(Error::invalid_argument(format!("no member \"{key}\"")));
        }
    }
    Ok(())
}

/// Fails on a value that isn't an array, and on the first of its elements
/// that `element` fails on, with the element's index.
fn array<T>(value: &Value, of: &str, mut element: impl FnMut(&Value) -> Result<T>) -> Result<Vec<T>> {
    let Some(items) = value.as_array() else {
        return Err(Error::invalid_argument(format!("expected an array of {of}")));
    };
    let at = |i: usize| move |error: Error| Error::invalid_argument(format!("[{i}]: {}", error.message));
    items.iter().enumerate().map(|(i, item)| element(item).map_err(at(i))).collect()
}

fn parse_targets(value: &Value) -> Result<Targets> {
    let mut names: Vec<Arc<str>> = Vec::new();
    let targets = array(value, "targets", |target| {
        let Some(object) = target.as_object() else {
            return Err(Error::invalid_argument("expected a target"));
        };
        only(object, &["id", "precision", "max-scale"])?;
        let id = object.get("id").ok_or_else(|| Error::invalid_argument("expected an id"))?;
        let id = name(id)?;
        if names.contains(&id) {
            return Err(Error::invalid_argument(format!("a second target \"{id}\"")));
        }
        names.push(Arc::clone(&id));
        let precision = match object.get("precision") {
            None | Some(Value::Null) => TextureChannelType::UnsignedByte,
            Some(Value::String(precision)) if precision == "standard" => TextureChannelType::UnsignedByte,
            Some(Value::String(precision)) if precision == "high" => TextureChannelType::HalfFloat,
            Some(_) => return Err(Error::invalid_argument("expected a precision of \"standard\" or \"high\"")),
        };
        let max_scale = match object.get("max-scale") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let cap = n.as_f64().unwrap_or(f64::NAN) as f32;
                if !cap.is_finite() || cap < 0.125 {
                    return Err(Error::invalid_argument("expected a max-scale number of at least 0.125"));
                }
                Some(cap)
            }
            Some(_) => {
                return Err(Error::invalid_argument("expected a max-scale number of at least 0.125"));
            }
        };
        Ok(TargetDecl { id, precision, max_scale })
    })?;
    Ok(Targets(targets))
}

fn parse_operations(value: &Value, cx: &mut ExprCompileCx<'_>) -> Result<Operations> {
    array(value, "operations", |operation| parse_operation(operation, cx)).map(Operations)
}

fn compile_f32_value(value: &Value, field: &str, cx: &mut ExprCompileCx<'_>) -> Result<CompiledExpr<f32>> {
    let json = serde_json::to_string(value).map_err(|err| Error::invalid_argument(format!("{field}: {err}")))?;
    cx.compile_f32(&json).map_err(|err| Error::invalid_argument(format!("{field}: {}", err.message)))
}

fn compile_f32_param(
    object: &serde_json::Map<String, Value>,
    field: &str,
    cx: &mut ExprCompileCx<'_>,
) -> Result<Option<CompiledExpr<f32>>> {
    let Some(member) = object.get(field) else {
        return Ok(None);
    };
    if member.is_null() {
        return Ok(None);
    }
    compile_f32_value(member, field, cx).map(Some)
}

fn compile_color_value(value: &Value, field: &str, cx: &mut ExprCompileCx<'_>) -> Result<CompiledExpr<Color>> {
    let json = serde_json::to_string(value).map_err(|err| Error::invalid_argument(format!("{field}: {err}")))?;
    cx.compile_color(&json).map_err(|err| Error::invalid_argument(format!("{field}: {}", err.message)))
}

fn compile_color_param(
    object: &serde_json::Map<String, Value>,
    field: &str,
    cx: &mut ExprCompileCx<'_>,
) -> Result<Option<CompiledExpr<Color>>> {
    let Some(member) = object.get(field) else {
        return Ok(None);
    };
    if member.is_null() {
        return Ok(None);
    }
    compile_color_value(member, field, cx).map(Some)
}

fn compile_vec2_param(
    object: &serde_json::Map<String, Value>,
    field: &str,
    cx: &mut ExprCompileCx<'_>,
) -> Result<Option<CompiledExpr<Vec2>>> {
    let Some(member) = object.get(field) else {
        return Ok(None);
    };
    if member.is_null() {
        return Ok(None);
    }
    let json = serde_json::to_string(member).map_err(|err| Error::invalid_argument(format!("{field}: {err}")))?;
    cx.compile_vec2(&json).map(Some).map_err(|err| Error::invalid_argument(format!("{field}: {}", err.message)))
}

fn parse_kernel(object: &serde_json::Map<String, Value>) -> Result<Vec<f32>> {
    let raw = object.get("kernel").ok_or_else(|| Error::invalid_argument("expected a kernel"))?;
    let weights = array(raw, "weights", |item| {
        let Some(number) = item.as_f64() else {
            return Err(Error::invalid_argument("expected a number"));
        };
        let weight = number as f32;
        if !weight.is_finite() {
            return Err(Error::invalid_argument("expected a finite number"));
        }
        Ok(weight)
    })
    .map_err(|err| Error::invalid_argument(format!("kernel: {}", err.message)))?;
    if !matches!(weights.len(), 9 | 25 | 49) {
        return Err(Error::invalid_argument(format!(
            "kernel: expected 9, 25, or 49 weights (3x3, 5x5, or 7x7), got {}",
            weights.len()
        )));
    }
    Ok(weights)
}

fn parse_ramp_stops(object: &serde_json::Map<String, Value>, cx: &mut ExprCompileCx<'_>) -> Result<Vec<RampStop>> {
    let raw = object.get("stops").ok_or_else(|| Error::invalid_argument("expected stops"))?;
    let stops = array(raw, "stops", |stop| {
        let Some(pair) = stop.as_array() else {
            return Err(Error::invalid_argument("expected a [coverage, color] pair"));
        };
        if pair.len() != 2 {
            return Err(Error::invalid_argument("expected a [coverage, color] pair"));
        }
        let at = compile_f32_value(&pair[0], "coverage", cx)?;
        let color = compile_color_value(&pair[1], "color", cx)?;
        Ok(RampStop { at, color })
    })
    .map_err(|err| Error::invalid_argument(format!("stops: {}", err.message)))?;
    if stops.is_empty() || stops.len() > MAX_RAMP_STOPS {
        return Err(Error::invalid_argument(format!(
            "stops: expected 1 to {MAX_RAMP_STOPS} stops, got {}",
            stops.len()
        )));
    }
    Ok(stops)
}

fn parse_gradient(object: &serde_json::Map<String, Value>, cx: &mut ExprCompileCx<'_>) -> Result<GradientKind> {
    let kind = match object.get("kind") {
        None | Some(Value::Null) => "linear",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(Error::invalid_argument("expected a kind of \"linear\" or \"radial\"")),
    };
    match kind {
        "linear" => {
            only(object, &["type", "kind", "angle", "center", "length"])?;
            let angle = compile_f32_param(object, "angle", cx)?.unwrap_or(CompiledExpr::constant(0.0));
            let center =
                compile_vec2_param(object, "center", cx)?.unwrap_or(CompiledExpr::constant(Vec2::new(0.0, 0.0)));
            let length = compile_f32_param(object, "length", cx)?;
            Ok(GradientKind::Linear { angle, center, length })
        }
        "radial" => {
            only(object, &["type", "kind", "center", "radius"])?;
            let center =
                compile_vec2_param(object, "center", cx)?.unwrap_or(CompiledExpr::constant(Vec2::new(0.0, 0.0)));
            let radius = compile_f32_param(object, "radius", cx)?;
            Ok(GradientKind::Radial { center, radius })
        }
        _ => Err(Error::invalid_argument("expected a kind of \"linear\" or \"radial\"")),
    }
}

fn parse_noise_anchor(object: &serde_json::Map<String, Value>) -> Result<NoiseAnchor> {
    let kind = match object.get("anchor") {
        None | Some(Value::Null) => "adaptive",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(Error::invalid_argument("expected an anchor of \"adaptive\", \"map\", or \"viewport\"")),
    };
    match kind {
        "adaptive" => {
            if object.get("reference-zoom").is_some_and(|v| !v.is_null()) {
                return Err(Error::invalid_argument("reference-zoom is only valid when anchor is \"map\""));
            }
            Ok(NoiseAnchor::Adaptive)
        }
        "viewport" => {
            if object.get("reference-zoom").is_some_and(|v| !v.is_null()) {
                return Err(Error::invalid_argument("reference-zoom is only valid when anchor is \"map\""));
            }
            Ok(NoiseAnchor::Viewport)
        }
        "map" => {
            let raw = object
                .get("reference-zoom")
                .filter(|v| !v.is_null())
                .ok_or_else(|| Error::invalid_argument("expected a reference-zoom when anchor is \"map\""))?;
            let Some(reference_zoom) = raw.as_f64().filter(|z| z.is_finite()) else {
                return Err(Error::invalid_argument("reference-zoom: expected a finite number"));
            };
            Ok(NoiseAnchor::Map { reference_zoom })
        }
        _ => Err(Error::invalid_argument("expected an anchor of \"adaptive\", \"map\", or \"viewport\"")),
    }
}

fn parse_operation(value: &Value, cx: &mut ExprCompileCx<'_>) -> Result<Operation> {
    let Some(object) = value.as_object() else {
        return Err(Error::invalid_argument("expected an operation's type"));
    };
    let kind = object.get("type").and_then(Value::as_str);
    let kind = kind.ok_or_else(|| Error::invalid_argument("expected an operation's type"))?;
    let operation = match kind {
        "blur" => {
            only(object, &["type", "size"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            Operation::Blur { size }
        }
        "noise" => {
            only(object, &["type", "size", "amount", "speed", "anchor", "reference-zoom"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            let amount = compile_f32_param(object, "amount", cx)?
                .ok_or_else(|| Error::invalid_argument("expected an amount"))?;
            let speed = compile_f32_param(object, "speed", cx)?.unwrap_or(CompiledExpr::constant(0.0));
            let anchor = parse_noise_anchor(object)?;
            Operation::Noise { size, amount, speed, anchor }
        }
        "threshold" => {
            only(object, &["type", "cutoff"])?;
            let cutoff = compile_f32_param(object, "cutoff", cx)?.unwrap_or(CompiledExpr::constant(0.5));
            Operation::Threshold { cutoff }
        }
        "invert" => {
            only(object, &["type"])?;
            Operation::Invert
        }
        "sharpen" => {
            only(object, &["type", "size", "amount"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            let amount = compile_f32_param(object, "amount", cx)?.unwrap_or(CompiledExpr::constant(1.0));
            Operation::Sharpen { size, amount }
        }
        "high-pass" => {
            only(object, &["type", "size"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            Operation::HighPass { size }
        }
        "convolve" => {
            only(object, &["type", "kernel"])?;
            Operation::Convolve { kernel: parse_kernel(object)? }
        }
        "offset" => {
            only(object, &["type", "translate"])?;
            let translate = compile_vec2_param(object, "translate", cx)?
                .ok_or_else(|| Error::invalid_argument("expected a translate"))?;
            Operation::Offset { translate }
        }
        "dilate" => {
            only(object, &["type", "size"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            Operation::Dilate { size }
        }
        "erode" => {
            only(object, &["type", "size"])?;
            let size =
                compile_f32_param(object, "size", cx)?.ok_or_else(|| Error::invalid_argument("expected a size"))?;
            Operation::Erode { size }
        }
        "combine" => {
            only(object, &["type", "target", "mode"])?;
            let target = object.get("target").ok_or_else(|| Error::invalid_argument("expected a target"))?;
            let target = name(target)?;
            let mode = match object.get("mode") {
                None | Some(Value::Null) => Combine::Multiply,
                Some(mode) => {
                    let mode = mode.as_str();
                    let known = COMBINES.iter().find(|(name, _)| Some(*name) == mode);
                    known.map(|&(_, mode)| mode).ok_or_else(|| {
                        Error::invalid_argument("expected a mode of multiply, subtract, max, min, over or under")
                    })?
                }
            };
            Operation::Combine { target, mode }
        }
        "opacity" => {
            only(object, &["type", "value"])?;
            let value =
                compile_f32_param(object, "value", cx)?.ok_or_else(|| Error::invalid_argument("expected a value"))?;
            Operation::Opacity { value }
        }
        "color" => {
            only(object, &["type", "color"])?;
            let color =
                compile_color_param(object, "color", cx)?.ok_or_else(|| Error::invalid_argument("expected a color"))?;
            Operation::Color { color }
        }
        "luminance" => {
            only(object, &["type"])?;
            Operation::Luminance
        }
        "ramp" => {
            only(object, &["type", "stops"])?;
            Operation::Ramp { stops: parse_ramp_stops(object, cx)? }
        }
        "gradient" => Operation::Gradient { kind: parse_gradient(object, cx)? },
        "bands" => {
            only(object, &["type", "count", "width"])?;
            let count =
                compile_f32_param(object, "count", cx)?.ok_or_else(|| Error::invalid_argument("expected a count"))?;
            let width = compile_f32_param(object, "width", cx)?.unwrap_or(CompiledExpr::constant(0.5));
            Operation::Bands { count, width }
        }
        other => {
            return Err(Error::invalid_argument(format!(
                "no operation \"{other}\": expected blur, noise, threshold, invert, sharpen, high-pass, convolve, \
                 offset, dilate, erode, combine, opacity, color, luminance, ramp, gradient, or bands"
            )));
        }
    };
    Ok(operation)
}

#[cfg(test)]
mod tests {
    use mln_engine::RegistryBuilder;
    use mln_style::Style;
    use mln_style::error::ErrorKind;

    use super::*;

    /// A style of `layers` with the built-ins and the crate's members.
    fn style(layers: &str) -> Style {
        let mut builder = RegistryBuilder::new();
        mln_builtins::register_builtins(&mut builder).unwrap();
        crate::register(&mut builder).unwrap();
        let json = format!(r#"{{"version":8,"sources":{{}},"layers":[{layers}]}}"#);
        Style::from_json(builder.build().style(), &json).unwrap()
    }

    const PROCESS: &str = r#"{"id":"process","type":"org.maplibre.image-process"}"#;

    /// The message of the error of setting the root member `name` to `json`.
    #[track_caller]
    fn root_refusal(name: &str, json: &str) -> String {
        let error = style("").set_root_property_json(name, json).unwrap_err();
        assert_eq!(ErrorKind::InvalidArgument, error.kind, "{}", error.message);
        error.message
    }

    /// The message of the error of setting an image-process layer's member
    /// `name` to `json`.
    #[track_caller]
    fn layer_refusal(name: &str, json: &str) -> String {
        let error = style(PROCESS).set_layer_property_json("process", name, json).unwrap_err();
        assert_eq!(ErrorKind::InvalidArgument, error.kind, "{}", error.message);
        error.message
    }

    #[track_caller]
    fn assert_refused(message: &str, says: &str) {
        assert!(message.contains(says), "{message:?} doesn't say {says:?}");
    }

    #[test]
    fn the_targets_refuse_what_isnt_a_list_of_distinct_targets() {
        let targets = TARGETS_MEMBER;
        assert_refused(&root_refusal(targets, r#"{"id":"a"}"#), "expected an array of targets");
        assert_refused(&root_refusal(targets, r#"["a"]"#), "[0]: expected a target");
        assert_refused(&root_refusal(targets, r#"[{"precision":"high"}]"#), "[0]: expected an id");
        assert_refused(&root_refusal(targets, r#"[{"id":1}]"#), "[0]: expected a target's id");
        assert_refused(&root_refusal(targets, r#"[{"id":"a","size":2}]"#), r#"[0]: no member "size""#);
        assert_refused(&root_refusal(targets, r#"[{"id":"a"},{"id":"a"}]"#), r#"[1]: a second target "a""#);
        let precision = root_refusal(targets, r#"[{"id":"a","precision":"low"}]"#);
        assert_refused(&precision, r#"[0]: expected a precision of "standard" or "high""#);
        let bad_scale_member = root_refusal(targets, r#"[{"id":"a","scale":1}]"#);
        assert_refused(&bad_scale_member, r#"[0]: no member "scale""#);
        let bad_scale_str = root_refusal(targets, r#"[{"id":"a","max-scale":"device"}]"#);
        assert_refused(&bad_scale_str, r"[0]: expected a max-scale number of at least 0.125");
        let bad_scale_low = root_refusal(targets, r#"[{"id":"a","max-scale":0.1}]"#);
        assert_refused(&bad_scale_low, r"[0]: expected a max-scale number of at least 0.125");
        let bad_scale_zero = root_refusal(targets, r#"[{"id":"a","max-scale":0}]"#);
        assert_refused(&bad_scale_zero, r"[0]: expected a max-scale number of at least 0.125");
        let bad_scale_neg = root_refusal(targets, r#"[{"id":"a","max-scale":-1}]"#);
        assert_refused(&bad_scale_neg, r"[0]: expected a max-scale number of at least 0.125");
        let bad_scale_inf = root_refusal(targets, r#"[{"id":"a","max-scale":1e40}]"#);
        assert_refused(&bad_scale_inf, r"[0]: expected a max-scale number of at least 0.125");
    }

    #[test]
    fn the_target_names_refuse_what_isnt_a_name() {
        assert_refused(&layer_refusal(DESTINATION_MEMBER, "1"), "expected a target's id");
        assert_refused(&layer_refusal(SOURCE_MEMBER, r#"["a"]"#), "expected a target's id");
    }

    #[test]
    fn the_operations_refuse_unknown_operations_members_and_values() {
        let operations = OPERATIONS_MEMBER;
        let cases: &[(&str, &str)] = &[
            (r#"{"type":"blur"}"#, "expected an array of operations"),
            (r#"[{"size":2}]"#, "[0]: expected an operation's type"),
            (r#"[{"type":"ripple"}]"#, r#"[0]: no operation "ripple""#),
            (r#"[{"type":"color","color":"red"},{"type":"blur","size":2,"x":1}]"#, r#"[1]: no member "x""#),
            (r#"[{"type":"color"}]"#, "[0]: expected a color"),
            (r#"[{"type":"color","value":"red"}]"#, r#"[0]: no member "value""#),
            (r#"[{"type":"select","value":"red"}]"#, r#"[0]: no operation "select""#),
            (r#"[{"type":"split","red":[1,0]}]"#, r#"[0]: no operation "split""#),
            (r#"[{"type":"blur"}]"#, "[0]: expected a size"),
            (r#"[{"type":"opacity","value":"half"}]"#, "[0]: value: "),
            (r#"[{"type":"blur","size":["get","size"]}]"#, "[0]: size: data expressions not supported"),
            (r#"[{"type":"combine"}]"#, "[0]: expected a target"),
            (
                r#"[{"type":"combine","target":"a","mode":"screen"}]"#,
                "[0]: expected a mode of multiply, subtract, max, min, over or under",
            ),
            (r#"[{"type":"invert","value":1}]"#, r#"[0]: no member "value""#),
            (r#"[{"type":"luminance","value":1}]"#, r#"[0]: no member "value""#),
            (r#"[{"type":"sharpen"}]"#, "[0]: expected a size"),
            (r#"[{"type":"high-pass"}]"#, "[0]: expected a size"),
            (r#"[{"type":"convolve"}]"#, "[0]: expected a kernel"),
            (r#"[{"type":"convolve","kernel":[1,2,3,4]}]"#, "[0]: kernel: expected 9, 25, or 49 weights"),
            (r#"[{"type":"convolve","kernel":["a",0,0,0,0,0,0,0,0]}]"#, "[0]: kernel: [0]: expected a number"),
            (r#"[{"type":"dilate"}]"#, "[0]: expected a size"),
            (r#"[{"type":"erode"}]"#, "[0]: expected a size"),
            (r#"[{"type":"offset"}]"#, "[0]: expected a translate"),
            (r#"[{"type":"offset","translate":[1]}]"#, "[0]: translate: "),
            (r#"[{"type":"offset","translate":["get","off"]}]"#, "[0]: translate: data expressions not supported"),
            (r#"[{"type":"ramp"}]"#, "[0]: expected stops"),
            (r#"[{"type":"ramp","stops":[]}]"#, "[0]: stops: expected 1 to 8 stops"),
            (r#"[{"type":"ramp","stops":[[0]]}]"#, "[0]: stops: [0]: expected a [coverage, color] pair"),
            (
                r##"[{"type":"ramp","stops":[[0,"#000"],[0.1,"#111"],[0.2,"#222"],[0.3,"#333"],[0.4,"#444"],[0.5,"#555"],[0.6,"#666"],[0.7,"#777"],[1,"#fff"]]}]"##,
                "[0]: stops: expected 1 to 8 stops",
            ),
            (r#"[{"type":"bands"}]"#, "[0]: expected a count"),
            (r#"[{"type":"gradient","kind":"conic"}]"#, r#"[0]: expected a kind of "linear" or "radial""#),
            (r#"[{"type":"gradient","kind":"linear","radius":50}]"#, r#"[0]: no member "radius""#),
            (r#"[{"type":"gradient","kind":"radial","angle":45}]"#, r#"[0]: no member "angle""#),
            (r#"[{"type":"gradient","kind":"radial","length":50}]"#, r#"[0]: no member "length""#),
            (r#"[{"type":"noise","amount":0.5}]"#, "[0]: expected a size"),
            (r#"[{"type":"noise","size":16}]"#, "[0]: expected an amount"),
            (r#"[{"type":"noise","size":16,"amount":0.5,"anchor":"world"}]"#, r"[0]: expected an anchor"),
            (
                r#"[{"type":"noise","size":16,"amount":0.5,"anchor":"map"}]"#,
                r#"[0]: expected a reference-zoom when anchor is "map""#,
            ),
            (
                r#"[{"type":"noise","size":16,"amount":0.5,"anchor":"adaptive","reference-zoom":10}]"#,
                r#"[0]: reference-zoom is only valid when anchor is "map""#,
            ),
            (
                r#"[{"type":"noise","size":16,"amount":0.5,"anchor":"viewport","reference-zoom":10}]"#,
                r#"[0]: reference-zoom is only valid when anchor is "map""#,
            ),
        ];
        for &(json, expected) in cases {
            assert_refused(&layer_refusal(operations, json), expected);
        }
    }

    #[test]
    fn all_seventeen_operations_parse_with_defaults_and_expressions() {
        let ops_json = r##"[
            {"type":"blur","size":["interpolate",["linear"],["zoom"],0,1,10,8]},
            {"type":"noise","size":16,"amount":0.4},
            {"type":"noise","size":12,"amount":0.3,"speed":4,"anchor":"map","reference-zoom":8},
            {"type":"noise","size":8,"amount":0.2,"anchor":"viewport"},
            {"type":"threshold"},
            {"type":"invert"},
            {"type":"sharpen","size":3,"amount":1.5},
            {"type":"high-pass","size":4},
            {"type":"convolve","kernel":[0,-1,0,-1,5,-1,0,-1,0]},
            {"type":"offset","translate":["interpolate",["linear"],["zoom"],0,["literal",[0,0]],10,["literal",[8,-4]]]},
            {"type":"dilate","size":2},
            {"type":"erode","size":1},
            {"type":"combine","target":"mask","mode":"subtract"},
            {"type":"opacity","value":0.75},
            {"type":"color","color":"#108880"},
            {"type":"luminance"},
            {"type":"ramp","stops":[[0,"rgba(0,0,0,0)"],[0.5,"#4080ff"],[1,"#ffffff"]]},
            {"type":"gradient","kind":"linear","angle":45,"center":[10,-5],"length":100},
            {"type":"gradient","kind":"radial","center":[0,0],"radius":60},
            {"type":"bands","count":6,"width":0.4}
        ]"##;
        let mut s = style(PROCESS);
        s.set_layer_property_json("process", OPERATIONS_MEMBER, ops_json).unwrap();
        let parsed = s.layer("process").unwrap().members().get_by_name::<Operations>(OPERATIONS_MEMBER).unwrap();
        assert_eq!(parsed.0.len(), 20);
        assert!(matches!(parsed.0[1], Operation::Noise { anchor: NoiseAnchor::Adaptive, .. }));
        assert!(matches!(parsed.0[2], Operation::Noise { anchor: NoiseAnchor::Map { reference_zoom: 8.0 }, .. }));
        assert!(matches!(parsed.0[3], Operation::Noise { anchor: NoiseAnchor::Viewport, .. }));
        assert!(matches!(parsed.0[17], Operation::Gradient { kind: GradientKind::Linear { length: Some(_), .. } }));
        assert!(matches!(parsed.0[18], Operation::Gradient { kind: GradientKind::Radial { radius: Some(_), .. } }));
    }

    #[test]
    fn a_style_writes_back_the_members_it_parsed() {
        let targets =
            r#"[{"id":"shapes"},{"id":"soft","max-scale":0.5,"precision":"high"},{"id":"capped","max-scale":1}]"#;
        // In the order the style writes members out: by name.
        let operations = r##"[{"size":{"stops":[[0,1],[10,4]]},"type":"blur"},{"type":"threshold"},{"color":"#108880","type":"color"},{"type":"opacity","value":0.5},{"mode":"over","target":"shapes","type":"combine"}]"##;
        let process = format!(
            r#"{{"id":"process","org.maplibre:destination-target":"soft","org.maplibre:operations":{operations},"org.maplibre:source-target":"shapes","type":"org.maplibre.image-process"}}"#
        );
        let mut style = style(&process);
        style.set_root_property_json(TARGETS_MEMBER, targets).unwrap();
        assert_eq!(Some(targets.to_owned()), style.root_property_json(TARGETS_MEMBER).unwrap());
        let layer = style.layer_json("process").unwrap();
        assert_eq!(process, layer);

        let members = style.members();
        let declared = [
            TargetDecl { id: "shapes".into(), precision: TextureChannelType::UnsignedByte, max_scale: None },
            TargetDecl { id: "soft".into(), precision: TextureChannelType::HalfFloat, max_scale: Some(0.5) },
            TargetDecl { id: "capped".into(), precision: TextureChannelType::UnsignedByte, max_scale: Some(1.0) },
        ];
        assert_eq!(Some(&Targets(declared.into())), members.get_by_name::<Targets>(TARGETS_MEMBER));
        // A layer's JSON adds back as the same layer.
        let mut copy = self::style("");
        copy.add_layer_json(&layer, None).unwrap();
        let (layer, copied) = (style.layer("process").unwrap(), copy.layer("process").unwrap());
        assert_eq!(layer.members(), copied.members());
        let parsed = copied.members().get_by_name::<Operations>(OPERATIONS_MEMBER).unwrap();
        assert_eq!(
            Some(&Combine::Over),
            parsed.0.iter().find_map(|op| match op {
                Operation::Combine { mode, .. } => Some(mode),
                _ => None,
            })
        );
    }
}
