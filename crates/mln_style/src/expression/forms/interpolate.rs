use crate::color::{Color, ColorSpace};
use crate::conversion::Convertible;
use crate::expression::interpolator::{CubicBezierInterpolator, ExponentialInterpolator, Interpolator};
use crate::expression::parse::{ParseResult, ParsingContext};
use crate::expression::stops::{Stops, covering_stops};
use crate::expression::type_::{self, Type};
use crate::expression::value::{Value, type_of};
use crate::expression::{EvalResult, EvaluationContext, EvaluationError, EvaluationResult, Expr, Node};
use crate::feature::Value as FeatureValue;
use crate::padding::Padding;
use crate::range::Range;
use crate::types::{ColorArray, NumberArray, VariableAnchorOffsetCollection};

/// The type of an interpolation's outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mln_wire::Wire)]
enum InterpolateOutput {
    Number,
    Color,
    NumberArray,
    ColorArray,
    Padding,
    ProjectionDefinition,
    VariableAnchorOffsetCollection,
    Array,
}

impl InterpolateOutput {
    fn expression_type(self) -> Type {
        match self {
            InterpolateOutput::Number => Type::Number,
            InterpolateOutput::Color => Type::Color,
            InterpolateOutput::NumberArray => Type::NumberArray,
            InterpolateOutput::ColorArray => Type::ColorArray,
            InterpolateOutput::Padding => Type::Padding,
            InterpolateOutput::ProjectionDefinition => Type::ProjectionDefinition,
            InterpolateOutput::VariableAnchorOffsetCollection => Type::VariableAnchorOffsetCollection,
            InterpolateOutput::Array => Type::array(Type::Value),
        }
    }

    fn holds(self, v: &Value) -> bool {
        matches!(
            (self, v),
            (InterpolateOutput::Number, Value::Number(_))
                | (InterpolateOutput::Color, Value::Color(_))
                | (InterpolateOutput::NumberArray, Value::NumberArray(_))
                | (InterpolateOutput::ColorArray, Value::ColorArray(_))
                | (InterpolateOutput::Padding, Value::Padding(_))
                | (InterpolateOutput::ProjectionDefinition, Value::ProjectionDefinition(_))
                | (InterpolateOutput::VariableAnchorOffsetCollection, Value::VariableAnchorOffsetCollection(_))
                | (InterpolateOutput::Array, Value::Array(_))
        )
    }
}

fn interpolate_float(a: f32, b: f32, t: f64) -> f32 {
    (f64::from(a) * (1.0 - t) + f64::from(b) * t) as f32
}

/// Linear interpolation from `a` to `b`.
fn interpolate_double(a: f64, b: f64, t: f64) -> f64 {
    a * (1.0 - t) + b * t
}

/// `["interpolate", interpolation, input, label, output, ...]` and its color
/// space variants.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub struct Interpolate {
    type_: Type,
    interpolator: Interpolator,
    color_space: ColorSpace,
    input: Expr,
    stops: Stops,
    output: InterpolateOutput,
}

/// The stops an input falls between.
enum Located<'a> {
    At(&'a Expr),
    Between(&'a Expr, &'a Expr, f64),
}

impl Interpolate {
    pub(crate) fn type_(&self) -> &Type {
        &self.type_
    }

    #[must_use]
    pub(crate) fn input(&self) -> &Expr {
        &self.input
    }

    #[must_use]
    pub fn stop_count(&self) -> usize {
        self.stops.len()
    }

    pub fn each_stop(&self, mut visit: impl FnMut(f64, &Expr)) {
        for (k, v) in self.stops.iter() {
            visit(k, v);
        }
    }

    /// The inputs of the stops, in order.
    pub(crate) fn stop_inputs(&self) -> impl Iterator<Item = f64> + '_ {
        self.stops.iter().map(|(input, _)| input)
    }

    /// Return the smallest range of stops that covers the interval
    /// [lower, upper].
    #[must_use]
    pub fn covering_stops(&self, lower: f64, upper: f64) -> Range<f64> {
        covering_stops(&self.stops, lower, upper)
    }

    #[must_use]
    pub fn interpolation_factor(&self, input_levels: Range<f64>, input_value: f64) -> f64 {
        self.interpolator.interpolation_factor(input_levels, input_value)
    }

    pub(crate) fn operator(&self) -> &'static str {
        match self.color_space {
            ColorSpace::Lab => "interpolate-lab",
            ColorSpace::Hcl => "interpolate-hcl",
            ColorSpace::Oklch => "interpolate-oklch",
            ColorSpace::Oklab => "interpolate-oklab",
            ColorSpace::Rgb => "interpolate",
        }
    }

    pub(crate) fn each_child<'a>(&'a self, visit: &mut dyn FnMut(&'a Expr)) {
        visit(&self.input);
        self.stops.values().for_each(visit);
    }

    /// The stop outputs the input selects, and how far it is between them.
    fn locate(&self, params: &EvaluationContext<'_>) -> EvalResult<Located<'_>> {
        let x = self.input.eval_num(params)?;
        if x.is_nan() {
            return Err(EvaluationError::new("Input is not a number."));
        }

        if self.stops.is_empty() {
            return Err(EvaluationError::new("No stops in exponential curve."));
        }

        let it = self.stops.upper_bound(x);
        if it == self.stops.len() {
            return Ok(Located::At(self.stops.output(self.stops.len() - 1)));
        }
        if it == 0 {
            return Ok(Located::At(self.stops.output(0)));
        }
        let t = self.interpolation_factor(Range::new(self.stops.key(it - 1), self.stops.key(it)), x);
        let (lower, upper) = (self.stops.output(it - 1), self.stops.output(it));
        Ok(if t == 0.0 {
            Located::At(lower)
        } else if t == 1.0 {
            Located::At(upper)
        } else {
            Located::Between(lower, upper, t)
        })
    }

    pub(crate) fn eval_num(&self, params: &EvaluationContext<'_>) -> EvalResult<f64> {
        match self.locate(params)? {
            Located::At(output) => output.eval_num(params),
            Located::Between(lower, upper, t) => {
                Ok(interpolate_double(lower.eval_num(params)?, upper.eval_num(params)?, t))
            }
        }
    }

    pub(crate) fn eval_color(&self, params: &EvaluationContext<'_>) -> EvalResult<Color> {
        match self.locate(params)? {
            Located::At(output) => output.eval_color(params),
            Located::Between(lower, upper, t) => {
                let (lower, upper) = (lower.eval_color(params)?, upper.eval_color(params)?);
                Ok(Color::interpolate(&lower, &upper, t, self.color_space))
            }
        }
    }

    pub(crate) fn evaluate(&self, params: &EvaluationContext<'_>) -> EvaluationResult {
        let (lower_expr, upper_expr, t) = match self.locate(params)? {
            Located::At(output) => return output.evaluate(params),
            Located::Between(lower, upper, t) => (lower, upper, t),
        };
        let lower = lower_expr.evaluate(params)?;
        let upper = upper_expr.evaluate(params)?;

        if !self.output.holds(&lower) {
            return Err(EvaluationError::new(format!(
                "Expected value to be of type {}, but found {} instead.",
                type_::to_string(&self.output.expression_type()),
                type_::to_string(&type_of(&lower))
            )));
        }

        if !self.output.holds(&upper) {
            return Err(EvaluationError::new(format!(
                "Expected value to be of type {}, but found {} instead.",
                type_::to_string(&self.output.expression_type()),
                type_::to_string(&type_of(&upper))
            )));
        }
        self.interpolate_outputs(&lower, &upper, t)
    }

    fn interpolate_outputs(&self, lower: &Value, upper: &Value, t: f64) -> EvaluationResult {
        Ok(match (lower, upper) {
            (Value::Number(a), Value::Number(b)) => Value::Number(interpolate_double(*a, *b, t)),
            (Value::Color(a), Value::Color(b)) => Value::Color(Color::interpolate(a, b, t, self.color_space)),
            (Value::NumberArray(a), Value::NumberArray(b)) => match NumberArray::interpolate_checked(a, b, t) {
                Ok(v) => Value::NumberArray(v),
                Err(e) => return Err(EvaluationError::new(e)),
            },
            (Value::ColorArray(a), Value::ColorArray(b)) => {
                match ColorArray::interpolate_in_space(a, b, t, self.color_space) {
                    Ok(v) => Value::ColorArray(v),
                    Err(e) => return Err(EvaluationError::new(e)),
                }
            }
            (Value::Padding(a), Value::Padding(b)) => Value::Padding(Padding::new(
                interpolate_float(a.top, b.top, t),
                interpolate_float(a.right, b.right, t),
                interpolate_float(a.bottom, b.bottom, t),
                interpolate_float(a.left, b.left, t),
            )),
            (Value::ProjectionDefinition(a), Value::ProjectionDefinition(b)) => {
                Value::ProjectionDefinition(crate::interpolate::interpolate(a, b, t))
            }
            (Value::VariableAnchorOffsetCollection(a), Value::VariableAnchorOffsetCollection(b)) => {
                // The offsets are f32. Collections whose anchors differ fail
                // to evaluate.
                match VariableAnchorOffsetCollection::interpolate(a, b, t) {
                    Ok(v) => Value::VariableAnchorOffsetCollection(v),
                    Err(e) => return Err(EvaluationError::new(e)),
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                debug_assert_eq!(a.len(), b.len());
                if a.is_empty() {
                    return Ok(Value::Array(Vec::new()));
                }
                let mut result = Vec::with_capacity(a.len());
                for (ai, bi) in a.iter().zip(b) {
                    let (Value::Number(ai), Value::Number(bi)) = (ai, bi) else {
                        let item = if matches!(ai, Value::Number(_)) { bi } else { ai };
                        return Err(EvaluationError::type_mismatch(&Type::Number, item));
                    };
                    result.push(Value::Number(interpolate_double(*ai, *bi, t)));
                }
                Value::Array(result)
            }
            _ => return Err(EvaluationError::type_mismatch(&type_of(lower), upper)),
        })
    }

    pub(crate) fn serialize(&self) -> FeatureValue {
        let mut serialized = vec![FeatureValue::String(self.operator().to_owned())];

        match &self.interpolator {
            Interpolator::Exponential(exponential) => {
                if exponential.base == 1.0 {
                    serialized.push(FeatureValue::Array(vec![FeatureValue::String("linear".to_owned())]));
                } else {
                    serialized.push(FeatureValue::Array(vec![
                        FeatureValue::String("exponential".to_owned()),
                        FeatureValue::Double(exponential.base),
                    ]));
                }
            }
            Interpolator::CubicBezier(cubic_bezier) => {
                let [x1, y1, x2, y2] = cubic_bezier.control_points();
                serialized.push(FeatureValue::Array(vec![
                    FeatureValue::String("cubic-bezier".to_owned()),
                    FeatureValue::Double(x1),
                    FeatureValue::Double(y1),
                    FeatureValue::Double(x2),
                    FeatureValue::Double(y2),
                ]));
            }
        }
        serialized.push(self.input.serialize());
        for (k, v) in self.stops.iter() {
            serialized.push(FeatureValue::Double(k));
            serialized.push(v.serialize());
        }
        FeatureValue::Array(serialized)
    }
}

/// The label of an interpolate/step stop: a number.
pub(crate) fn parse_stop_label(value: &Convertible<'_>) -> Option<f64> {
    value.to_double()
}

pub(crate) fn parse_interpolate(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
    debug_assert!(value.is_array());

    let length = value.array_length();

    if length < 2 {
        ctx.error("Expected an interpolation type expression.".to_owned());
        return None;
    }

    let interp = value.array_member(1);
    if !interp.is_array() || interp.array_length() == 0 {
        ctx.error("Expected an interpolation type expression.".to_owned());
        return None;
    }

    let op = value.array_member(0).to_string();
    let color_space = match op.as_deref() {
        Some("interpolate-lab") => ColorSpace::Lab,
        Some("interpolate-hcl") => ColorSpace::Hcl,
        Some("interpolate-oklch") => ColorSpace::Oklch,
        Some("interpolate-oklab") => ColorSpace::Oklab,
        _ => ColorSpace::Rgb,
    };

    let mut interpolator: Option<Interpolator> = None;

    let interp_name = interp.array_member(0).to_string();
    if interp_name.as_deref() == Some("linear") {
        interpolator = Some(ExponentialInterpolator::new(1.0).into());
    } else if interp_name.as_deref() == Some("exponential") {
        let mut base = None;
        if interp.array_length() >= 2 {
            base = interp.array_member(1).to_double();
        }
        let Some(base) = base else {
            ctx.error_at2("Exponential interpolation requires a numeric base.".to_owned(), 1, 1);
            return None;
        };
        interpolator = Some(ExponentialInterpolator::new(base).into());
    } else if interp_name.as_deref() == Some("cubic-bezier") {
        let (mut x1, mut y1, mut x2, mut y2) = (None, None, None, None);
        if interp.array_length() == 5 {
            x1 = interp.array_member(1).to_double();
            y1 = interp.array_member(2).to_double();
            x2 = interp.array_member(3).to_double();
            y2 = interp.array_member(4).to_double();
        }
        let in_unit = |v: Option<f64>| v.filter(|&v| !(v < 0.0 || v > 1.0));
        let (Some(x1), Some(y1), Some(x2), Some(y2)) = (in_unit(x1), in_unit(y1), in_unit(x2), in_unit(y2)) else {
            ctx.error_at(
                "Cubic bezier interpolation requires four numeric arguments with values between 0 and 1.".to_owned(),
                1,
            );
            return None;
        };
        interpolator = Some(CubicBezierInterpolator::new(x1, y1, x2, y2).into());
    }

    let Some(interpolator) = interpolator else {
        ctx.error_at2(format!("Unknown interpolation type {}", interp_name.as_deref().unwrap_or("")), 1, 0);
        return None;
    };

    let min_args = 4;
    if length - 1 < min_args {
        ctx.error(format!("Expected at least 4 arguments, but found only {}.", length - 1));
        return None;
    }

    // [interpolation, interp_type, input, 2 * (n pairs)...]
    if !(length - 1).is_multiple_of(2) {
        ctx.error("Expected an even number of arguments.".to_owned());
        return None;
    }

    let input = ctx.parse(&value.array_member(2), 2, Some(Type::Number), None)?;

    let mut stops = Stops::new();
    let mut output_type: Option<Type> = None;
    if color_space != ColorSpace::Rgb {
        output_type = Some(if ctx.expected() == Some(Type::ColorArray) { Type::ColorArray } else { Type::Color });
    } else if let Some(expected) = ctx.expected()
        && expected != Type::Value
    {
        output_type = Some(expected);
    }

    let mut previous = f64::NEG_INFINITY;

    let mut i = 3;
    while i + 1 < length {
        let Some(label) = parse_stop_label(&value.array_member(i)) else {
            ctx.error_at(
                r#"Input/output pairs for "interpolate" expressions must be defined using literal numeric values (not computed expressions) for the input values."#
                    .to_owned(),
                i,
            );
            return None;
        };

        if label <= previous {
            ctx.error_at(
                r#"Input/output pairs for "interpolate" expressions must be arranged with input values in strictly ascending order."#
                    .to_owned(),
                i,
            );
            return None;
        }
        previous = label;

        let output = ctx.parse(&value.array_member(i + 1), i + 1, output_type.clone(), None)?;
        if output_type.is_none() {
            output_type = Some(output.type_());
        }

        stops.emplace(label, output);
        i += 2;
    }

    let Some(output_type) = output_type else {
        ctx.error(format!("Expected at least 4 arguments, but found only {}.", length - 1));
        return None;
    };

    create_interpolate(output_type, interpolator, color_space, input, stops, ctx)
}

pub(crate) fn create_interpolate(
    type_: Type,
    interpolator: Interpolator,
    color_space: ColorSpace,
    input: Expr,
    stops: Stops,
    ctx: &mut ParsingContext,
) -> ParseResult {
    debug_assert!(color_space == ColorSpace::Rgb || matches!(type_, Type::Color | Type::ColorArray));
    let output = match &type_ {
        Type::Number => InterpolateOutput::Number,
        Type::Color => InterpolateOutput::Color,
        Type::NumberArray => InterpolateOutput::NumberArray,
        Type::ColorArray => InterpolateOutput::ColorArray,
        Type::Padding => InterpolateOutput::Padding,
        Type::ProjectionDefinition => InterpolateOutput::ProjectionDefinition,
        Type::VariableAnchorOffsetCollection => InterpolateOutput::VariableAnchorOffsetCollection,
        Type::Array(array_type) => {
            if array_type.item_type != Type::Number || array_type.n.is_none() {
                ctx.error(format!("Type {} is not interpolatable.", type_::to_string(&type_)));
                return None;
            }
            InterpolateOutput::Array
        }
        _ => {
            ctx.error(format!("Type {} is not interpolatable.", type_::to_string(&type_)));
            return None;
        }
    };
    assert_eq!(input.type_(), Type::Number);
    Some(Expr::new(Node::Interpolate(Box::new(Interpolate { type_, interpolator, color_space, input, stops, output }))))
}
