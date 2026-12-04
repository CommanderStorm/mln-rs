use std::sync::Arc;

use crate::collections::VecSet;
use crate::color::Color;
use crate::conversion::to_value::make_color_ramp_style_property;
use crate::conversion::{Convertible, Error};
use crate::expression::value::from_expression_value;
use crate::expression::{
    CameraContext, Dependency, EvaluationContext, Expr, Functions, GlobalStateMap, ParsingContext, Type,
    collect_global_state_refs, collect_host_function_refs, is_expression,
};
use crate::property::convert::{check_elevation, check_tile};
use crate::property::evaluated::{Evaluated, Evaluation};
use crate::property::evaluation::PropertyEvaluationParameters;
use crate::property::table::{PropertyInfo, StyleProperty};
use crate::property::value::StyleValue;
use crate::wire::optional_expression;

/// Special-case implementation of (a subset of) the `PropertyValue<T>`
/// interface used for building the paint property traits classes for
/// `HeatmapColor`, `ColorReliefColor`, and `LineGradient`.
///
/// Generic paint-property evaluation uses a placeholder Color, while the
/// render layers evaluate the expression separately to build their
/// color-ramp textures. Referenced global-state keys are retained so those
/// textures are rebuilt only when one of those keys changes.
///
/// Crosses as the expression; the global-state keys are
/// collected from it again.
#[derive(Clone, Debug, Default)]
pub struct ColorRampPropertyValue {
    value: Option<Arc<Expr>>,
    global_state_refs: Option<Arc<VecSet<String>>>,
    host_function_refs: Option<Arc<VecSet<String>>>,
}

impl PartialEq for ColorRampPropertyValue {
    fn eq(&self, other: &Self) -> bool {
        (self.is_undefined() && other.is_undefined())
            || match (&self.value, &other.value) {
                (Some(lhs), Some(rhs)) => lhs == rhs,
                _ => false,
            }
    }
}

impl mln_wire::Wire for ColorRampPropertyValue {
    fn write(&self, w: &mut mln_wire::Writer<'_>) {
        optional_expression::write(&self.value, w);
    }

    fn read(r: &mut mln_wire::Reader<'_>) -> Option<Self> {
        optional_expression::read(r).map(ColorRampPropertyValue::new)
    }
}

impl ColorRampPropertyValue {
    #[must_use]
    pub(crate) fn new(value: Option<Arc<Expr>>) -> Self {
        let global_state_refs = match &value {
            Some(expression) if expression.has(Dependency::GLOBAL_STATE) => {
                let mut refs = VecSet::new();
                collect_global_state_refs(expression.as_ref(), &mut refs);
                Some(Arc::new(refs))
            }
            _ => None,
        };
        let host_function_refs = match &value {
            Some(expression) if expression.has(Dependency::HOST) => {
                let mut refs = VecSet::new();
                collect_host_function_refs(expression.as_ref(), &mut refs);
                Some(Arc::new(refs))
            }
            _ => None,
        };
        ColorRampPropertyValue { value, global_state_refs, host_function_refs }
    }

    /// The ramp's color at `ramp_evaluation_parameter`, or the default color
    /// when the value is undefined or doesn't evaluate to a color.
    #[must_use]
    pub fn evaluate_ramp(&self, ramp_evaluation_parameter: f64, global_state: Option<&GlobalStateMap>) -> Color {
        self.evaluate_ramp_with_camera(ramp_evaluation_parameter, global_state, None)
    }

    /// Like [`evaluate_ramp`](Self::evaluate_ramp), supplying optional camera
    /// state for expressions with `Dependency::CAMERA`.
    #[must_use]
    pub fn evaluate_ramp_with_camera(
        &self,
        ramp_evaluation_parameter: f64,
        global_state: Option<&GlobalStateMap>,
        camera: Option<CameraContext>,
    ) -> Color {
        let Some(value) = &self.value else {
            return Color::default();
        };
        let result = value.evaluate(
            &EvaluationContext::with_color_ramp(None, None, Some(ramp_evaluation_parameter))
                .with_global_state(global_state)
                .with_camera(camera),
        );
        let Ok(result) = result else {
            return Color::default();
        };
        from_expression_value::<Color>(&result).unwrap_or_default()
    }

    /// The expression, or `None` when the value is undefined.
    #[must_use]
    pub fn expression(&self) -> Option<&Expr> {
        self.value.as_deref()
    }
}

impl StyleValue for ColorRampPropertyValue {
    type Type = Color;

    /// A color ramp is always an expression, so of `info`'s flags only
    /// whether it may read `["elevation"]` applies.
    fn convert(value: &Convertible<'_>, info: &PropertyInfo, functions: &Arc<Functions>) -> Result<Self, Error> {
        let mut error = Error::default();
        let value = convert_color_ramp_property_value(value, &mut error, functions).ok_or(error)?;
        check_elevation(value.dependencies(), info.elevation)?;
        check_tile(value.dependencies(), false)?;
        Ok(value)
    }

    fn style_property(&self) -> StyleProperty {
        make_color_ramp_style_property(self)
    }

    /// The default: a layer builds its ramp from the expression itself.
    fn evaluate(&self, _: Evaluation<Color>, _: &PropertyEvaluationParameters, default: Color) -> Evaluated<Color> {
        Evaluated::Constant(default)
    }

    fn is_undefined(&self) -> bool {
        self.value.is_none()
    }

    fn is_data_driven(&self) -> bool {
        false
    }

    fn dependencies(&self) -> Dependency {
        match &self.value {
            Some(value) => value.dependencies(),
            None => Dependency::NONE,
        }
    }

    fn global_state_refs(&self) -> Option<&VecSet<String>> {
        self.global_state_refs.as_deref()
    }

    fn host_function_refs(&self) -> Option<&VecSet<String>> {
        self.host_function_refs.as_deref()
    }
}

/// Converts a color ramp property value, an expression that parses against
/// `functions`.
pub(crate) fn convert_color_ramp_property_value(
    value: &Convertible<'_>,
    error: &mut Error,
    functions: &Arc<Functions>,
) -> Option<ColorRampPropertyValue> {
    if value.is_undefined() {
        Some(ColorRampPropertyValue::default())
    } else if is_expression(value, functions) {
        let mut ctx = ParsingContext::with_expected(functions, Type::Color);
        let Some(expression) = ctx.parse_layer_property_expression(value) else {
            error.message = ctx.combined_errors();
            return None;
        };

        let deps = expression.dependencies();
        if deps.intersects(Dependency::FEATURE) && !deps.intersects(Dependency::ELEVATION) {
            error.message = "data expressions not supported".to_owned();
            return None;
        }
        if deps.intersects(Dependency::ZOOM) {
            error.message = "zoom expressions not supported".to_owned();
            return None;
        }

        Some(ColorRampPropertyValue::new(Some(Arc::from(expression))))
    } else {
        error.message = "color ramp must be an expression".to_owned();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::Value;

    /// A ramp reads the global state it's evaluated with, and without the
    /// state its expression needs it's the default color.
    #[test]
    fn evaluates_with_global_state() {
        let json = serde_json::json!(["to-color", ["global-state", "hotColor"]]);
        let mut ctx = ParsingContext::with_expected(&Functions::with_builtins(), Type::Color);
        let ramp =
            ColorRampPropertyValue::new(Some(Arc::new(ctx.parse_expression(&Convertible::from(&json), None).unwrap())));
        assert!(ramp.dependencies().intersects(Dependency::GLOBAL_STATE));
        let state = GlobalStateMap::from([("hotColor".to_owned(), Value::String("red".to_owned()))]);
        assert_eq!(ramp.evaluate_ramp(0.5, Some(&state)), Color::red());
        assert_eq!(ramp.evaluate_ramp(0.5, None), Color::default());
    }
}
