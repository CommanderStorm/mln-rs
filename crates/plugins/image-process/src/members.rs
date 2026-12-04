//! The crate's style extension members, the values they parse to, and the
//! router that turns them into the frames' shared targets and the layers'
//! routes.

use std::any::Any;
use std::sync::Arc;

use mln_plugin::{
    Color, CompiledExpr, Error, ExprCompileCx, MemberPlace, Result, Routes, StyleMember, StyleView, TargetRouter,
    TextureChannelType,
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

/// The shared targets the style declares, in its order, each with the type
/// of its texture's channels.
#[derive(Debug, PartialEq)]
pub(crate) struct Targets(pub(crate) Vec<(Arc<str>, TextureChannelType)>);

/// The name of a shared target that a layer draws into or reads.
#[derive(Debug, PartialEq)]
pub(crate) struct TargetName(pub(crate) Arc<str>);

/// What an image-process layer does to what it reads, in order.
#[derive(Debug, Default)]
pub(crate) struct Operations(pub(crate) Vec<Operation>);

/// One of an image-process layer's operations, on premultiplied colors,
/// whose alpha is their coverage. Its numbers and colors may follow the
/// zoom.
#[derive(Debug)]
pub(crate) enum Operation {
    /// A Gaussian blur whose standard deviation is `size` logical pixels,
    /// from 0 to 64.
    Blur { size: CompiledExpr<f32> },
    /// Coverage above `cutoff`, from 0 to 255, made whole and below it
    /// none, antialiased over an edge centered on the cutoff.
    Threshold { cutoff: CompiledExpr<f32> },
    /// Every pixel painted `value`, its coverage kept.
    Color { value: CompiledExpr<Color> },
    /// Coverage scaled by `value`, from 0 to 1.
    Opacity { value: CompiledExpr<f32> },
    /// The image put together with the shared target `target`'s, as `mode`
    /// says.
    Combine { target: Arc<str>, mode: Combine },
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
            for (name, kind) in &targets.0 {
                let _ = routes.target(name, *kind);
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
        only(object, &["id", "precision"])?;
        let id = object.get("id").ok_or_else(|| Error::invalid_argument("expected an id"))?;
        let id = name(id)?;
        if names.contains(&id) {
            return Err(Error::invalid_argument(format!("a second target \"{id}\"")));
        }
        names.push(Arc::clone(&id));
        let kind = match object.get("precision") {
            None => TextureChannelType::UnsignedByte,
            Some(Value::String(precision)) if precision == "standard" => TextureChannelType::UnsignedByte,
            Some(Value::String(precision)) if precision == "high" => TextureChannelType::HalfFloat,
            Some(_) => return Err(Error::invalid_argument("expected a precision of \"standard\" or \"high\"")),
        };
        Ok((id, kind))
    })?;
    Ok(Targets(targets))
}

fn parse_operations(value: &Value, cx: &mut ExprCompileCx<'_>) -> Result<Operations> {
    array(value, "operations", |operation| parse_operation(operation, cx)).map(Operations)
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
    let json = serde_json::to_string(member).map_err(|err| Error::invalid_argument(format!("{field}: {err}")))?;
    cx.compile_f32(&json).map(Some).map_err(|err| Error::invalid_argument(format!("{field}: {}", err.message)))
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
    let json = serde_json::to_string(member).map_err(|err| Error::invalid_argument(format!("{field}: {err}")))?;
    cx.compile_color(&json).map(Some).map_err(|err| Error::invalid_argument(format!("{field}: {}", err.message)))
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
        "threshold" => {
            only(object, &["type", "cutoff"])?;
            let cutoff = compile_f32_param(object, "cutoff", cx)?.unwrap_or(CompiledExpr::constant(128.0));
            Operation::Threshold { cutoff }
        }
        "color" => {
            only(object, &["type", "value"])?;
            let value =
                compile_color_param(object, "value", cx)?.ok_or_else(|| Error::invalid_argument("expected a value"))?;
            Operation::Color { value }
        }
        "opacity" => {
            only(object, &["type", "value"])?;
            let value =
                compile_f32_param(object, "value", cx)?.ok_or_else(|| Error::invalid_argument("expected a value"))?;
            Operation::Opacity { value }
        }
        "combine" => {
            only(object, &["type", "target", "mode"])?;
            let target = object.get("target").ok_or_else(|| Error::invalid_argument("expected a target"))?;
            let target = name(target)?;
            let mode = match object.get("mode") {
                None => Combine::Multiply,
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
        other => {
            return Err(Error::invalid_argument(format!(
                "no operation \"{other}\": expected blur, threshold, color, opacity or combine"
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
    }

    #[test]
    fn the_target_names_refuse_what_isnt_a_name() {
        assert_refused(&layer_refusal(DESTINATION_MEMBER, "1"), "expected a target's id");
        assert_refused(&layer_refusal(SOURCE_MEMBER, r#"["a"]"#), "expected a target's id");
    }

    #[test]
    fn the_operations_refuse_unknown_operations_members_and_values() {
        let operations = OPERATIONS_MEMBER;
        assert_refused(&layer_refusal(operations, r#"{"type":"blur"}"#), "expected an array of operations");
        assert_refused(&layer_refusal(operations, r#"[{"size":2}]"#), "[0]: expected an operation's type");
        assert_refused(&layer_refusal(operations, r#"[{"type":"sharpen"}]"#), r#"[0]: no operation "sharpen""#);
        let unknown = layer_refusal(operations, r#"[{"type":"color","value":"red"},{"type":"blur","size":2,"x":1}]"#);
        assert_refused(&unknown, r#"[1]: no member "x""#);
        assert_refused(&layer_refusal(operations, r#"[{"type":"blur"}]"#), "[0]: expected a size");
        assert_refused(&layer_refusal(operations, r#"[{"type":"opacity","value":"half"}]"#), "[0]: value: ");
        let data = layer_refusal(operations, r#"[{"type":"blur","size":["get","size"]}]"#);
        assert_refused(&data, "[0]: size: data expressions not supported");
        assert_refused(&layer_refusal(operations, r#"[{"type":"combine"}]"#), "[0]: expected a target");
        let mode = layer_refusal(operations, r#"[{"type":"combine","target":"a","mode":"screen"}]"#);
        assert_refused(&mode, "[0]: expected a mode of multiply, subtract, max, min, over or under");
    }

    #[test]
    fn a_style_writes_back_the_members_it_parsed() {
        let targets = r#"[{"id":"shapes"},{"id":"soft","precision":"high"}]"#;
        // In the order the style writes members out: by name.
        let operations = r##"[{"size":{"stops":[[0,1],[10,4]]},"type":"blur"},{"type":"threshold"},{"type":"color","value":"#108880"},{"type":"opacity","value":0.5},{"mode":"over","target":"shapes","type":"combine"}]"##;
        let process = format!(
            r#"{{"id":"process","org.maplibre:destination-target":"soft","org.maplibre:operations":{operations},"org.maplibre:source-target":"shapes","type":"org.maplibre.image-process"}}"#
        );
        let mut style = style(&process);
        style.set_root_property_json(TARGETS_MEMBER, targets).unwrap();
        assert_eq!(Some(targets.to_owned()), style.root_property_json(TARGETS_MEMBER).unwrap());
        let layer = style.layer_json("process").unwrap();
        assert_eq!(process, layer);

        let members = style.members();
        let declared =
            [("shapes".into(), TextureChannelType::UnsignedByte), ("soft".into(), TextureChannelType::HalfFloat)];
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
