//! Style extension members, compiled camera/zoom expressions, and shared-target
//! routers (`HOST_OP_REGISTER_MEMBER`, `HOST_OP_REGISTER_ROUTER`,
//! `HOST_OP_EXPR_COMPILE`, `HOST_OP_STYLE_VIEW_*`, `HOST_OP_ROUTES_*`).

use std::any::Any;
use std::sync::Arc;

use mln_engine::layer::{Router, Routes};
use mln_plugin_abi::json::{MemberDescJson, MemberPlaceJson, RouterDescJson};
use mln_plugin_abi::pod::{MemberParseReqPod, RouterRouteReqPod};
use mln_plugin_abi::wire::{
    CompiledExprKind, CompiledExprValue, EvalCompiledExprReq, ExprCompileReq, MemberValueRef, NameReq,
    OptionalMemberValueReply, RoutesRouteReq, RoutesTargetReq, StyleViewLayerMemberReq, WireVec2,
};
use mln_plugin_abi::{GuestOp, decode_json, decode_json_or_default, decode_wire, pod};
use mln_style::color::Color;
use mln_style::conversion::{Convertible, Error as ConversionError, value_to_json};
use mln_style::error::ErrorKind;
use mln_style::expression::{Dependency, EvaluationContext, Functions, ValueConverter};
use mln_style::layer::ErasedLayerStyle;
use mln_style::member::{ErasedMember, Place, is_extension_member};
use mln_style::property::convert::convert_property_value;
use mln_style::property::value::PropertyValue;
use mln_style::{PropertyEvaluationParameters, Style};

use crate::error::Error;
use crate::plugin_host::context::{borrow_evaluate_cx, borrow_evaluated_layer};
use crate::plugin_host::resources::to_channel_type;
use crate::plugin_host::{
    BorrowedEntry, CallScope, GLOBAL_HANDLES, GuestTarget, HandleOwner, HostReply, abi_error, from_color,
    lookup_borrowed, next_handle, parse_registration_target, to_color, with_registration,
};
use crate::process_exit;

// ---------------------------------------------------------------------------
// Compiled expressions
// ---------------------------------------------------------------------------

pub(crate) enum HostCompiledExpr {
    F32(PropertyValue<f32>),
    Color(PropertyValue<Color>),
    Vec2(PropertyValue<[f32; 2]>),
}

pub(crate) struct HostExprCompileCx<'a> {
    functions: &'a Arc<Functions>,
    dependencies: Dependency,
}

fn compile_prop<T>(json: &str, functions: &Arc<Functions>) -> Result<(PropertyValue<T>, Dependency), Error>
where
    T: mln_style::conversion::Converter + ValueConverter + Clone,
{
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| Error::invalid_argument(format!("invalid JSON: {err}")))?;
    let convertible = Convertible::from(&value);
    let mut error = ConversionError::default();
    let Some(prop) = convert_property_value::<T>(&convertible, &mut error, false, false, T::INTERPOLATED, functions)
    else {
        return Err(Error::invalid_argument(error.message));
    };
    let deps = match &prop {
        PropertyValue::Expression(expr) => expr.dependencies(),
        PropertyValue::Undefined | PropertyValue::Constant(_) => Dependency::NONE,
    };
    Ok((prop, deps))
}

fn eval_prop<T: Clone + ValueConverter>(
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

fn borrow_compile_cx<'a>(handle: u64) -> Result<&'a mut HostExprCompileCx<'a>, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `MemberParse` call.
        Some(BorrowedEntry::ExprCompileCx(ptr)) => Ok(unsafe { &mut *ptr.cast::<HostExprCompileCx<'a>>() }),
        _ => Err(Error::invalid_argument(format!("invalid expr_compile_cx handle {handle}"))),
    }
}

pub(crate) fn expr_compile(owner: HandleOwner, handle: u64, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_compile_cx(handle)?;
    let ExprCompileReq { kind } = decode_wire(req).map_err(abi_error)?;
    let json_str =
        core::str::from_utf8(payload).map_err(|_| Error::invalid_argument("expression JSON must be valid UTF-8"))?;
    let (compiled, deps) = match kind {
        CompiledExprKind::F32 => {
            let (prop, deps) = compile_prop::<f32>(json_str, cx.functions)?;
            (HostCompiledExpr::F32(prop), deps)
        }
        CompiledExprKind::Color => {
            let (prop, deps) = compile_prop::<Color>(json_str, cx.functions)?;
            (HostCompiledExpr::Color(prop), deps)
        }
        CompiledExprKind::Vec2 => {
            let (prop, deps) = compile_prop::<[f32; 2]>(json_str, cx.functions)?;
            (HostCompiledExpr::Vec2(prop), deps)
        }
    };
    cx.dependencies |= deps;
    let id = next_handle();
    GLOBAL_HANDLES.lock().compiled_exprs.insert(owner, id, Arc::new(compiled));
    Ok(HostReply::reply(pod::encode_u64(id).to_vec()))
}

pub(crate) fn compiled_expr_release(owner: HandleOwner, handle: u64) -> HostReply {
    if handle != 0 {
        // Drop the removed expression outside the `GLOBAL_HANDLES` lock so any
        // plugin evaluator destructor cannot deadlock if it releases handles.
        let removed = GLOBAL_HANDLES.lock().compiled_exprs.remove(owner, handle);
        drop(removed);
    }
    HostReply::empty()
}

pub(crate) fn evaluate_cx_eval_expr(owner: HandleOwner, handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let cx = borrow_evaluate_cx(handle)?;
    let EvalCompiledExprReq { expr_handle, fallback } = decode_wire(req).map_err(abi_error)?;
    let expr = GLOBAL_HANDLES.lock().compiled_exprs.get(owner, expr_handle).cloned();
    let result = match (expr.as_deref(), fallback) {
        (Some(HostCompiledExpr::F32(prop)), CompiledExprValue::F32(fb)) => {
            CompiledExprValue::F32(eval_prop(prop, cx.parameters, fb))
        }
        (Some(HostCompiledExpr::Color(prop)), CompiledExprValue::Color(fb)) => {
            let fallback_color = to_color(fb)?;
            CompiledExprValue::Color(from_color(eval_prop(prop, cx.parameters, fallback_color)))
        }
        (Some(HostCompiledExpr::Vec2(prop)), CompiledExprValue::Vec2(fb)) => {
            let [x, y] = eval_prop(prop, cx.parameters, [fb.x, fb.y]);
            CompiledExprValue::Vec2(WireVec2 { x, y })
        }
        _ => fallback,
    };
    HostReply::wire(&result)
}

// ---------------------------------------------------------------------------
// Style extension members
// ---------------------------------------------------------------------------

pub(crate) struct HostMemberValue {
    pub(crate) registration_id: u64,
    pub(crate) value_handle: u64,
    target: Arc<GuestTarget>,
}

impl Drop for HostMemberValue {
    fn drop(&mut self) {
        if process_exit::exiting() || self.value_handle == 0 {
            return;
        }
        crate::export::catch_and_log(|| {
            let _ = self.target.invoke_isolated(GuestOp::MemberDestroyValue, self.value_handle, &[], &[]);
        });
    }
}

struct PluginStyleMember {
    registration_id: u64,
    name: Box<str>,
    place: Place,
    target: Arc<GuestTarget>,
}

impl ErasedMember for PluginStyleMember {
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
        let mut cx = HostExprCompileCx { functions, dependencies: Dependency::NONE };
        let scope = CallScope::enter();
        let compile_cx = scope.register(BorrowedEntry::ExprCompileCx(core::ptr::from_mut(&mut cx).cast()));
        let req = MemberParseReqPod { compile_cx }.to_bytes();
        let reply = self
            .target
            .invoke_scoped(&scope, GuestOp::MemberParse, self.registration_id, &req, json.as_bytes())
            .map_err(|err| ConversionError::new(err.message().to_owned()))?;
        drop(scope);
        let value_handle = pod::decode_u64(&reply.reply)
            .map_err(|err| ConversionError::new(format!("invalid member handle: {err}")))?;
        let parsed: Arc<dyn Any + Send + Sync> = Arc::new(HostMemberValue {
            registration_id: self.registration_id,
            value_handle,
            target: Arc::clone(&self.target),
        });
        Ok((parsed, cx.dependencies))
    }
}

pub(crate) fn register_member(owner: HandleOwner, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let desc: MemberDescJson = decode_json(req).map_err(abi_error)?;
    if !is_extension_member(&desc.name) {
        return Err(Error::invalid_argument(format!(
            "extension member name '{}' must have the form `<namespace>:<name>`",
            desc.name
        )));
    }
    let place = match desc.place {
        MemberPlaceJson::Root => Place::Root,
        MemberPlaceJson::Layer => Place::Layer,
    };
    let registration_id = next_handle();
    let target = parse_registration_target(owner, payload, registration_id, true)?;
    let name_box: Box<str> = Box::from(desc.name);

    let place_str = match place {
        Place::Root => "root",
        Place::Layer => "layer",
    };
    with_registration(|builder, staged| {
        if builder.has_member(place, &name_box) || staged.has_member(place, &name_box) {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("{place_str} member {name_box} is already registered"),
            ));
        }
        Ok(())
    })?;

    Ok(HostReply::reply(pod::encode_u64(registration_id).to_vec()).with_on_commit(move || {
        with_registration(|builder, staged| {
            if builder.has_member(place, &name_box) || staged.has_member(place, &name_box) {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{place_str} member {name_box} is already registered"),
                ));
            }
            let member =
                Arc::new(PluginStyleMember { registration_id, name: name_box, place, target: Arc::clone(&target) });
            target.accept();
            staged.stage_member(member, target);
            Ok(())
        })
    }))
}

pub(crate) fn evaluated_layer_member(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let layer = borrow_evaluated_layer(handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    let value = layer
        .style
        .base()
        .members()
        .get_by_name::<HostMemberValue>(&name)
        .map(|v| MemberValueRef { registration_id: v.registration_id, value_handle: v.value_handle });
    HostReply::wire(&OptionalMemberValueReply { value })
}

// ---------------------------------------------------------------------------
// Shared-target routers
// ---------------------------------------------------------------------------

struct PluginTargetRouter {
    registration_id: u64,
    target: Arc<GuestTarget>,
}

impl Router for PluginTargetRouter {
    fn route(&self, style: &Style, routes: &mut Routes) {
        let scope = CallScope::enter();
        let style_view = scope.register(BorrowedEntry::StyleView(core::ptr::from_ref(style)));
        let routes_handle = scope.register(BorrowedEntry::Routes(core::ptr::from_mut(routes)));
        let req = RouterRouteReqPod { style_view, routes: routes_handle }.to_bytes();
        let _ = self.target.invoke_scoped(&scope, GuestOp::RouterRoute, self.registration_id, &req, &[]);
        drop(scope);
    }
}

pub(crate) fn register_router(owner: HandleOwner, req: &[u8], payload: &[u8]) -> Result<HostReply, Error> {
    let _desc: RouterDescJson = decode_json_or_default(req).map_err(abi_error)?;
    let registration_id = next_handle();
    let target = parse_registration_target(owner, payload, registration_id, true)?;
    with_registration(|_, _| Ok(()))?;
    Ok(HostReply::reply(pod::encode_u64(registration_id).to_vec()).with_on_commit(move || {
        with_registration(|_, staged| {
            let router = Arc::new(PluginTargetRouter { registration_id, target: Arc::clone(&target) });
            target.accept();
            staged.stage_router(router, target);
            Ok(())
        })
    }))
}

fn borrow_style_view<'a>(handle: u64) -> Result<&'a Style, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `RouterRoute` call.
        Some(BorrowedEntry::StyleView(ptr)) => Ok(unsafe { &*ptr }),
        _ => Err(Error::invalid_argument(format!("invalid style_view handle {handle}"))),
    }
}

fn borrow_routes<'a>(handle: u64) -> Result<&'a mut Routes, Error> {
    match lookup_borrowed(handle) {
        // SAFETY: borrowed handle is valid for the enclosing synchronous `RouterRoute` call.
        Some(BorrowedEntry::Routes(ptr)) => Ok(unsafe { &mut *ptr }),
        _ => Err(Error::invalid_argument(format!("invalid routes handle {handle}"))),
    }
}

pub(crate) fn style_view_layers(handle: u64) -> Result<HostReply, Error> {
    let style = borrow_style_view(handle)?;
    let ids: Vec<String> = style.layers().map(|layer| layer.id().to_owned()).collect();
    HostReply::wire(&ids)
}

pub(crate) fn style_view_root_member(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let style = borrow_style_view(handle)?;
    let NameReq { name } = decode_wire(req).map_err(abi_error)?;
    let value = style
        .members()
        .get_by_name::<HostMemberValue>(&name)
        .map(|v| MemberValueRef { registration_id: v.registration_id, value_handle: v.value_handle });
    HostReply::wire(&OptionalMemberValueReply { value })
}

pub(crate) fn style_view_layer_member(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let style = borrow_style_view(handle)?;
    let StyleViewLayerMemberReq { layer_index, name } = decode_wire(req).map_err(abi_error)?;
    let value = style
        .layers()
        .nth(layer_index as usize)
        .and_then(|layer| layer.members().get_by_name::<HostMemberValue>(&name))
        .map(|v| MemberValueRef { registration_id: v.registration_id, value_handle: v.value_handle });
    HostReply::wire(&OptionalMemberValueReply { value })
}

pub(crate) fn routes_target(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let routes = borrow_routes(handle)?;
    let RoutesTargetReq { name, channel_type, max_scale } = decode_wire(req).map_err(abi_error)?;
    let kind = to_channel_type(channel_type);
    if let Some(scale) = max_scale {
        if !scale.is_finite() {
            return Err(Error::invalid_argument("max_scale must be finite"));
        }
        let scale = if scale <= 0.0 { None } else { Some(scale) };
        routes.target_with_max_scale(&name, kind, scale);
    } else {
        routes.target(&name, kind);
    }
    Ok(HostReply::empty())
}

pub(crate) fn routes_route(handle: u64, req: &[u8]) -> Result<HostReply, Error> {
    let routes = borrow_routes(handle)?;
    let RoutesRouteReq { layer_id, target_name } = decode_wire(req).map_err(abi_error)?;
    routes.route(&layer_id, &target_name);
    Ok(HostReply::empty())
}
