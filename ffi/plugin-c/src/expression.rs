//! Memory-isolated Plugin ABI adapter for [`mln_plugin::ExpressionPlugin`].

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use mln_plugin::{
    CanonicalTileId, Error, ExprArg, ExprCamera, ExprEvalCx, ExprValue, ExpressionPlugin, LatLng, Result,
};
use mln_plugin_abi::json::{ExprFunctionDescJson, ExprOverloadDescJson};
use mln_plugin_abi::wire::{ExprEvalReply, WireExprArgRef, WireExprValue, decode_expr_eval_req_borrowed};
use mln_plugin_abi::{GuestOp, HostOp};

use crate::convert::{
    abi_err, color_from_wire, color_to_wire, expr_capabilities_to_json, expr_params_to_json, expr_type_to_json,
};
use crate::transport::{GuestRegistration, GuestReply, HostClient};

struct ExprReg<P: ExpressionPlugin> {
    plugin: P,
}

fn wire_arg_ref_to_sdk(arg: WireExprArgRef<'_>) -> ExprArg<'_> {
    match arg {
        WireExprArgRef::Null => ExprArg::Null,
        WireExprArgRef::Bool(b) => ExprArg::Bool(b),
        WireExprArgRef::Number(n) => ExprArg::Number(n),
        WireExprArgRef::String(s) => ExprArg::String(s),
        WireExprArgRef::Color(c) => ExprArg::Color(color_from_wire(c)),
        WireExprArgRef::ArrayJson(s) => ExprArg::ArrayJson(s),
        WireExprArgRef::ObjectJson(s) => ExprArg::ObjectJson(s),
    }
}

impl<P: ExpressionPlugin> GuestRegistration for ExprReg<P> {
    fn invoke(
        &self,
        _host: HostClient,
        op: GuestOp,
        _handle: u64,
        request: &[u8],
        _payload: &[u8],
    ) -> Result<GuestReply> {
        if op != GuestOp::ExprEval {
            return Err(Error::unsupported("unsupported guest opcode for ExpressionPlugin"));
        }
        decode_expr_eval_req_borrowed(request, |meta, wire_args| {
            const STACK_ARGS: usize = 8;
            let camera = meta.camera.map(|c| ExprCamera {
                zoom: c.zoom,
                bearing: c.bearing,
                pitch: c.pitch,
                roll: c.roll,
                field_of_view: c.field_of_view,
                center: LatLng::new(c.center.latitude, c.center.longitude),
                center_altitude: c.center_altitude,
                viewport_width: c.viewport_width,
                viewport_height: c.viewport_height,
                meters_per_pixel: c.meters_per_pixel,
                is_globe: c.is_globe,
            });
            let tile = meta.tile.map(|t| CanonicalTileId::new(t.z, t.x, t.y));
            let cx = ExprEvalCx { camera: camera.as_ref(), tile };

            let outcome = if wire_args.len() <= STACK_ARGS {
                let mut stack_args = [ExprArg::Null; STACK_ARGS];
                for (dst, &src) in stack_args.iter_mut().zip(wire_args.iter()) {
                    *dst = wire_arg_ref_to_sdk(src);
                }
                let slice = &stack_args[..wire_args.len()];
                catch_unwind(AssertUnwindSafe(|| self.plugin.evaluate(meta.overload_index as usize, slice, &cx)))
            } else {
                let args: Vec<ExprArg<'_>> = wire_args.iter().copied().map(wire_arg_ref_to_sdk).collect();
                catch_unwind(AssertUnwindSafe(|| self.plugin.evaluate(meta.overload_index as usize, &args, &cx)))
            };

            let reply = match outcome {
                Ok(Ok(val)) => ExprEvalReply::Ok(match val {
                    ExprValue::Null => WireExprValue::Null,
                    ExprValue::Bool(b) => WireExprValue::Bool(b),
                    ExprValue::Number(n) => WireExprValue::Number(n),
                    ExprValue::String(s) => WireExprValue::String(s),
                    ExprValue::Color(c) => WireExprValue::Color(color_to_wire(c)),
                    ExprValue::Json(j) => WireExprValue::Json(j),
                }),
                Ok(Err(msg)) => ExprEvalReply::Err(msg),
                Err(_) => ExprEvalReply::Err("expression plugin panicked".to_owned()),
            };
            GuestReply::wire(&reply)
        })
        .map_err(abi_err)?
    }
}

pub(crate) fn register_expression<P: ExpressionPlugin>(host: HostClient, plugin: P) -> Result<()> {
    let overloads_sdk = plugin.overloads();
    let mut overloads = Vec::with_capacity(overloads_sdk.len());
    for desc in &overloads_sdk {
        overloads.push(ExprOverloadDescJson {
            params: expr_params_to_json(&desc.params)?,
            result: expr_type_to_json(&desc.result)?,
            capabilities: expr_capabilities_to_json(desc.capabilities)?,
        });
    }
    let desc = ExprFunctionDescJson { name: plugin.name().to_owned(), overloads };
    let desc_json = mln_plugin_abi::encode_json(&desc).map_err(abi_err)?;
    host.register(HostOp::RegisterExpression, &desc_json, Arc::new(ExprReg { plugin }))?;
    Ok(())
}
