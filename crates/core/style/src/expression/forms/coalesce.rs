use crate::conversion::Convertible;
use crate::expression::functions::builtin::read_feature;
use crate::expression::image::Image;
use crate::expression::parse::{ParseResult, ParsingContext, TypeAnnotationOption};
use crate::expression::type_::{Type, check_subtype};
use crate::expression::value::{Value, from_expression_value, from_feature_value_ref};
use crate::expression::{EvalResult, EvaluationContext, EvaluationResult, Expr, Node, Output};

/// `["coalesce", ...]`: the first operand that is not null.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub(crate) struct Coalesce {
    ty: Type,
    args: Box<[Expr]>,
}

impl Coalesce {
    pub(crate) fn new_expr(ty: Type, args: Vec<Expr>) -> Expr {
        Expr::new(Node::Coalesce(Box::new(Coalesce { ty, args: args.into() })))
    }

    pub(crate) fn ty(&self) -> &Type {
        &self.ty
    }

    pub(crate) fn args(&self) -> &[Expr] {
        &self.args
    }

    pub(crate) fn parse(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
        debug_assert!(value.is_array());
        let length = value.array_length();
        if length < 2 {
            ctx.error("Expected at least one argument.".to_owned());
            return None;
        }

        let mut output_type: Option<Type> = None;
        let expected_type = ctx.expected();
        if let Some(expected) = &expected_type
            && *expected != Type::Value
        {
            output_type = Some(expected.clone());
        }

        let mut args = Vec::with_capacity(length - 1);
        for i in 1..length {
            let parsed = ctx.parse(&value.array_member(i), i, output_type.clone(), Some(TypeAnnotationOption::Omit))?;
            if output_type.is_none() {
                output_type = Some(parsed.ty());
            }
            args.push(parsed);
        }
        let Some(output_type) = output_type else {
            ctx.error("Expected at least one argument.".to_owned());
            return None;
        };

        // Above, we parse arguments without inferred type annotation so that
        // they don't produce a runtime error for `null` input, which would
        // preempt the desired null-coalescing behavior. Thus, if any of our
        // arguments would have needed an annotation, we need to wrap the
        // enclosing coalesce expression with it instead.
        let needs_annotation = expected_type
            .as_ref()
            .is_some_and(|expected| args.iter().any(|arg| check_subtype(expected, &arg.ty()).is_some()));

        Some(Coalesce::new_expr(if needs_annotation { Type::Value } else { output_type }, args))
    }

    pub(crate) fn evaluate(&self, params: &EvaluationContext<'_>) -> EvaluationResult {
        let mut result: EvaluationResult = Ok(Value::Null);
        let mut args_count = self.args.len();
        let mut requested_image: Option<Image> = None;
        for arg in &self.args {
            args_count -= 1;
            result = arg.evaluate(params);
            // We need to keep track of the first requested image in a
            // coalesce statement. If coalesce can't find a valid image, we
            // return the first requested image.
            if self.ty == Type::Image
                && let Ok(r) = &result
                && let Some(image) = from_expression_value::<Image>(r)
                && !image.is_available()
            {
                let requested_image = requested_image.get_or_insert_with(|| Image::new(image.id()));
                if args_count == 0 {
                    result = Ok(Value::Image(requested_image.clone()));
                }
                continue;
            }

            match &result {
                Err(_) => break,
                Ok(v) if *v != Value::Null => break,
                Ok(_) => {}
            }
        }
        result
    }

    /// The typed evaluation, for a coalesce of type `ty`. An operand of
    /// that type is never null, so the first one decides; an operand that
    /// the parser left a value (it omits annotations here) is skipped while
    /// it is null.
    pub(crate) fn eval_typed<'e, T: Output<'e>>(&'e self, params: &EvaluationContext<'_>, ty: &Type) -> EvalResult<T> {
        debug_assert_eq!(&self.ty, ty);
        for arg in &self.args {
            if arg.has_type(ty) {
                return T::eval(arg, params);
            }
            if let Some(read) = read_feature(arg, params, |value| match value {
                None => Ok(None),
                Some(value) => match T::from_feature(value) {
                    Some(typed) => Ok(Some(typed)),
                    None => T::from_value(from_feature_value_ref(value)).map(Some),
                },
            }) {
                if let Some(typed) = read?? {
                    return Ok(typed);
                }
                continue;
            }
            match arg.evaluate(params)? {
                Value::Null => {}
                value => return T::from_value(value),
            }
        }
        T::from_value(Value::Null)
    }
}
