//! Camera ground-resolution style expression plugin written solely on
//! [`mln_plugin`]:
//!
//! - [`CameraScalePlugin`] (`org.maplibre.camera-scale`): returns the ground
//!   resolution at the camera center in meters per logical pixel (`CAMERA`
//!   capability).
//!
//! Registers identically on an in-process `mln_engine::RegistryBuilder`
//! (`add_expression_plugin`) and on a C Plugin ABI host
//! (`mln_plugin_c::RegistryBuilder::register_expression`).

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(not(test), warn(clippy::unreachable, clippy::print_stdout, clippy::print_stderr))]

use mln_plugin::{
    ExprArg, ExprCapabilities, ExprEvalCx, ExprOverloadDesc, ExprParams, ExprType, ExprValue, ExpressionPlugin,
};

/// Style expression name for [`CameraScalePlugin`].
pub const CAMERA_SCALE_EXPRESSION: &str = "org.maplibre.camera-scale";

/// `["org.maplibre.camera-scale"] -> number` (`CAMERA` capability).
///
/// Returns `meters_per_pixel` at the camera center.
#[derive(Clone, Copy, Debug, Default)]
pub struct CameraScalePlugin;

impl CameraScalePlugin {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ExpressionPlugin for CameraScalePlugin {
    fn name(&self) -> &'static str {
        CAMERA_SCALE_EXPRESSION
    }

    fn overloads(&self) -> Vec<ExprOverloadDesc> {
        vec![
            ExprOverloadDesc::new(ExprParams::Fixed(vec![]), ExprType::Number)
                .with_capabilities(ExprCapabilities::CAMERA),
        ]
    }

    fn evaluate(
        &self,
        _overload_index: usize,
        _args: &[ExprArg<'_>],
        cx: &ExprEvalCx<'_>,
    ) -> Result<ExprValue, String> {
        let camera = cx.camera.ok_or("org.maplibre.camera-scale requires camera context")?;
        Ok(ExprValue::Number(camera.meters_per_pixel))
    }
}
