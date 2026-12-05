//! In-process host adapter for [`mln_plugin::StyleMember`],
//! [`mln_plugin::CompiledExpr`], and [`mln_plugin::TargetRouter`].

use std::any::Any;
use std::sync::Arc;

use mln_gfx::types::TextureChannelDataType;
use mln_plugin::backend::{CompiledExprHandle, ExprCompileCxBackend, RoutesBackend, StyleViewBackend};
use mln_plugin::{
    Color as PluginColor, CompiledExpr, Error as PluginError, ExprCompileCx, MemberPlace, Result as PluginResult,
    Routes as PluginRoutes, StyleMember, StyleView, TargetRouter, TextureChannelType, Vec2 as PluginVec2,
};
use mln_style::color::Color;
use mln_style::conversion::{Convertible, Error as ConversionError, value_to_json};
use mln_style::expression::{Dependency, EvaluationContext, Functions, ValueConverter};
use mln_style::member::{ErasedMember, Place, is_extension_member};
use mln_style::property::convert::convert_property_value;
use mln_style::property::value::PropertyValue;
use mln_style::{PropertyEvaluationParameters, Style};

use crate::render::shared_targets::{Router, Routes};

// ---------------------------------------------------------------------------
// Compiled expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(crate) enum EngineCompiledExpr {
    F32(PropertyValue<f32>),
    Color(PropertyValue<Color>),
    Vec2(PropertyValue<[f32; 2]>),
}

impl CompiledExprHandle for EngineCompiledExpr {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) fn compile_property_value<T>(
    json: &str,
    functions: &Arc<Functions>,
) -> PluginResult<(PropertyValue<T>, Dependency)>
where
    T: mln_style::conversion::Converter + ValueConverter + Clone,
{
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| PluginError::invalid_argument(format!("invalid JSON: {err}")))?;
    let convertible = Convertible::from(&value);
    let mut error = ConversionError::default();
    let Some(prop) = convert_property_value::<T>(&convertible, &mut error, false, false, T::INTERPOLATED, functions)
    else {
        return Err(PluginError::invalid_argument(error.message));
    };
    let deps = match &prop {
        PropertyValue::Expression(expr) => expr.dependencies(),
        PropertyValue::Undefined | PropertyValue::Constant(_) => Dependency::NONE,
    };
    Ok((prop, deps))
}

pub(crate) fn eval_property_value<T: Clone + ValueConverter>(
    prop: &PropertyValue<T>,
    parameters: &PropertyEvaluationParameters,
    fallback: T,
) -> T {
    match prop {
        PropertyValue::Undefined => fallback,
        PropertyValue::Constant(value) => value.clone(),
        PropertyValue::Expression(expr) => {
            let context = EvaluationContext::new(parameters.zoom())
                .with_global_state(parameters.global_state.as_deref())
                .with_camera(parameters.camera)
                .with_canonical_tile_id(parameters.canonical.as_ref());
            expr.evaluate(&context, fallback)
        }
    }
}

pub(crate) fn eval_compiled_f32(
    expr: &CompiledExpr<f32>,
    parameters: &PropertyEvaluationParameters,
    fallback: f32,
) -> f32 {
    if let Some(&value) = expr.constant_value() {
        return value;
    }
    let Some(handle) = expr.handle() else {
        return fallback;
    };
    let Some(EngineCompiledExpr::F32(prop)) = handle.as_any().downcast_ref::<EngineCompiledExpr>() else {
        return fallback;
    };
    eval_property_value(prop, parameters, fallback)
}

pub(crate) fn eval_compiled_color(
    expr: &CompiledExpr<PluginColor>,
    parameters: &PropertyEvaluationParameters,
    fallback: PluginColor,
) -> PluginColor {
    if let Some(&value) = expr.constant_value() {
        return value;
    }
    let Some(handle) = expr.handle() else {
        return fallback;
    };
    let Some(EngineCompiledExpr::Color(prop)) = handle.as_any().downcast_ref::<EngineCompiledExpr>() else {
        return fallback;
    };
    let c = eval_property_value(
        prop,
        parameters,
        Color::rgba(fallback.r, fallback.g, fallback.b, fallback.a.clamp(0.0, 1.0)),
    );
    let [r, g, b, a] = c.straight_rgba();
    PluginColor::rgba(r, g, b, a)
}

pub(crate) fn eval_compiled_vec2(
    expr: &CompiledExpr<PluginVec2>,
    parameters: &PropertyEvaluationParameters,
    fallback: PluginVec2,
) -> PluginVec2 {
    if let Some(&value) = expr.constant_value() {
        return value;
    }
    let Some(handle) = expr.handle() else {
        return fallback;
    };
    let Some(EngineCompiledExpr::Vec2(prop)) = handle.as_any().downcast_ref::<EngineCompiledExpr>() else {
        return fallback;
    };
    let [x, y] = eval_property_value(prop, parameters, [fallback.x, fallback.y]);
    PluginVec2::new(x, y)
}

struct EngineExprCompileCx<'a> {
    functions: &'a Arc<Functions>,
    dependencies: Dependency,
}

impl ExprCompileCxBackend for EngineExprCompileCx<'_> {
    fn compile_f32(&mut self, json: &str) -> PluginResult<CompiledExpr<f32>> {
        let (prop, deps) = compile_property_value::<f32>(json, self.functions)?;
        self.dependencies |= deps;
        match prop {
            PropertyValue::Constant(value) => Ok(CompiledExpr::constant(value)),
            other => Ok(CompiledExpr::from_handle(Box::new(EngineCompiledExpr::F32(other)))),
        }
    }

    fn compile_color(&mut self, json: &str) -> PluginResult<CompiledExpr<PluginColor>> {
        let (prop, deps) = compile_property_value::<Color>(json, self.functions)?;
        self.dependencies |= deps;
        match prop {
            PropertyValue::Constant(c) => {
                let [r, g, b, a] = c.straight_rgba();
                Ok(CompiledExpr::constant(PluginColor::rgba(r, g, b, a)))
            }
            other => Ok(CompiledExpr::from_handle(Box::new(EngineCompiledExpr::Color(other)))),
        }
    }

    fn compile_vec2(&mut self, json: &str) -> PluginResult<CompiledExpr<PluginVec2>> {
        let (prop, deps) = compile_property_value::<[f32; 2]>(json, self.functions)?;
        self.dependencies |= deps;
        match prop {
            PropertyValue::Constant([x, y]) => Ok(CompiledExpr::constant(PluginVec2::new(x, y))),
            other => Ok(CompiledExpr::from_handle(Box::new(EngineCompiledExpr::Vec2(other)))),
        }
    }
}

// ---------------------------------------------------------------------------
// Style extension member adapter
// ---------------------------------------------------------------------------

struct EngineStyleMember<M: StyleMember> {
    name: Box<str>,
    place: Place,
    member: M,
}

impl<M: StyleMember> ErasedMember for EngineStyleMember<M> {
    fn name(&self) -> &str {
        &self.name
    }

    fn place(&self) -> Place {
        self.place
    }

    fn parse(
        &self,
        value: &Convertible<'_>,
        functions: &Arc<Functions>,
    ) -> Result<Arc<dyn Any + Send + Sync>, ConversionError> {
        self.parse_with_dependencies(value, functions).map(|(parsed, _)| parsed)
    }

    fn parse_with_dependencies(
        &self,
        value: &Convertible<'_>,
        functions: &Arc<Functions>,
    ) -> Result<(Arc<dyn Any + Send + Sync>, Dependency), ConversionError> {
        let style_val = mln_style::member::to_value(value);
        let json = serde_json::to_string(&value_to_json(&style_val))
            .map_err(|err| ConversionError::new(format!("failed to serialize member JSON: {err}")))?;
        let mut backend = EngineExprCompileCx { functions, dependencies: Dependency::NONE };
        let mut cx = ExprCompileCx::from_backend(&mut backend);
        let parsed = self.member.parse(&json, &mut cx).map_err(|err| ConversionError::new(err.message))?;
        Ok((Arc::from(parsed), backend.dependencies))
    }
}

pub(crate) fn build_member_plugin<M: StyleMember>(member: M) -> PluginResult<Arc<dyn ErasedMember>> {
    let name = member.name();
    if !is_extension_member(name) {
        return Err(PluginError::invalid_argument(format!(
            "extension member name '{name}' must have the form `<namespace>:<name>`"
        )));
    }
    let place = match member.place() {
        MemberPlace::Root => Place::Root,
        MemberPlace::Layer => Place::Layer,
    };
    Ok(Arc::new(EngineStyleMember { name: Box::from(name), place, member }))
}

// ---------------------------------------------------------------------------
// Shared-target router adapter
// ---------------------------------------------------------------------------

struct EngineStyleView<'a> {
    style: &'a Style,
}

impl StyleViewBackend for EngineStyleView<'_> {
    fn root_member_any(&self, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        self.style.members().parsed(name)
    }

    fn layer_count(&self) -> usize {
        self.style.layers().len()
    }

    fn layer_id(&self, index: usize) -> Option<&str> {
        self.style.layers().nth(index).map(mln_style::Layer::id)
    }

    fn layer_member_any(&self, index: usize, name: &str) -> Option<&(dyn Any + Send + Sync)> {
        self.style.layers().nth(index)?.members().parsed(name)
    }
}

struct EngineRoutes<'a> {
    routes: &'a mut Routes,
}

fn to_channel_kind(channel_type: TextureChannelType) -> TextureChannelDataType {
    match channel_type {
        TextureChannelType::UnsignedByte => TextureChannelDataType::UnsignedByte,
        TextureChannelType::HalfFloat => TextureChannelDataType::HalfFloat,
        TextureChannelType::Float => TextureChannelDataType::Float,
    }
}

impl RoutesBackend for EngineRoutes<'_> {
    fn target(&mut self, name: &str, channel_type: TextureChannelType) -> PluginResult<()> {
        self.routes.target(name, to_channel_kind(channel_type));
        Ok(())
    }

    fn target_with_max_scale(
        &mut self,
        name: &str,
        channel_type: TextureChannelType,
        max_scale: Option<f32>,
    ) -> PluginResult<()> {
        self.routes.target_with_max_scale(name, to_channel_kind(channel_type), max_scale);
        Ok(())
    }

    fn route(&mut self, layer_id: &str, target_name: &str) -> PluginResult<()> {
        self.routes.route(layer_id, target_name);
        Ok(())
    }
}

struct EngineTargetRouter<R: TargetRouter> {
    router: R,
}

impl<R: TargetRouter> Router for EngineTargetRouter<R> {
    fn route(&self, style: &Style, routes: &mut Routes) {
        let style_backend = EngineStyleView { style };
        let style_view = StyleView::from_backend(&style_backend);
        let mut routes_backend = EngineRoutes { routes };
        let mut plugin_routes = PluginRoutes::from_backend(&mut routes_backend);
        self.router.route(&style_view, &mut plugin_routes);
    }
}

pub(crate) fn build_router_plugin<R: TargetRouter>(router: R) -> Arc<dyn Router> {
    Arc::new(EngineTargetRouter { router })
}
