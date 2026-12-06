use std::cell::Cell;

use crate::collections::VecSet;
use crate::conversion::Convertible;
use crate::expression::image::Image;
use crate::expression::parse::{ParseResult, ParsingContext};
use crate::expression::type_::Type;
use crate::expression::value::{Value, to_string};
use crate::expression::{EvaluationContext, EvaluationResult, Expr, Node};
use crate::feature::Value as FeatureValue;

/// Collects the images that `image` expressions find unavailable. An
/// evaluation whose [`EvaluationContext`] carries both the available images
/// and a collector records each non-empty id it doesn't find. A tile layout
/// asks for these images too, so that it is redone when one is added, even
/// where a `coalesce` fell back past it.
#[derive(Default)]
pub struct UnavailableImages {
    // A `Cell`, as evaluation reaches the collector through a shared
    // context; `record` takes the set out and puts it back.
    ids: Cell<VecSet<String>>,
}

impl UnavailableImages {
    #[must_use]
    pub fn new() -> Self {
        UnavailableImages::default()
    }

    fn record(&self, id: &str) {
        let mut ids = self.ids.take();
        if !ids.contains(id) {
            ids.insert(id.to_owned());
        }
        self.ids.set(ids);
    }

    /// The images recorded.
    #[must_use]
    pub fn into_inner(self) -> VecSet<String> {
        self.ids.into_inner()
    }
}

/// `["image", id]`: the image of an id, and whether it is available.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub struct ImageExpression {
    image_id: Expr,
}

impl ImageExpression {
    #[must_use]
    pub fn new_expr(image_id: Expr) -> Expr {
        Expr::new(Node::Image(Box::new(ImageExpression { image_id })))
    }

    pub(crate) fn image_id(&self) -> &Expr {
        &self.image_id
    }

    pub(crate) fn parse(value: &Convertible<'_>, ctx: &mut ParsingContext) -> ParseResult {
        if value.array_length() != 2 {
            ctx.error("Expected two arguments.".to_owned());
            return None;
        }

        // Parse expression that evaluates to image id.
        let image_id_arg = value.array_member(1);
        let image_id_expr = ctx.parse(&image_id_arg, 1, Some(Type::String), None)?;

        Some(ImageExpression::new_expr(image_id_expr))
    }

    pub(crate) fn evaluate(&self, ctx: &EvaluationContext<'_>) -> EvaluationResult {
        let evaluated_image_id = if self.image_id.has_type(&Type::String) {
            self.image_id.eval_str(ctx)?.into_owned()
        } else {
            match self.image_id.evaluate(ctx)? {
                Value::String(s) => s,
                other => to_string(&other),
            }
        };

        let Some(available_images) = ctx.available_images else {
            return Ok(Value::Image(Image::with_available(evaluated_image_id, false)));
        };
        let available = available_images.contains(&evaluated_image_id);
        if !available
            && !evaluated_image_id.is_empty()
            && let Some(unavailable_images) = ctx.unavailable_images
        {
            unavailable_images.record(&evaluated_image_id);
        }
        Ok(Value::Image(Image::with_available(evaluated_image_id, available)))
    }

    pub(crate) fn serialize(&self) -> FeatureValue {
        FeatureValue::Array(vec![FeatureValue::String("image".to_owned()), self.image_id.serialize()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expression::Functions;

    /// Three images, of which a coalesce passes over the first two.
    fn coalesce() -> Expr {
        let document = serde_json::json!(["coalesce", ["image", "late"], ["image", ""], ["image", "fallback"]]);
        ParsingContext::with_expected(&Functions::with_builtins(), Type::Image)
            .parse_expression(&Convertible::from(&document), None)
            .unwrap()
    }

    fn evaluate(expression: &Expr, available: Option<&VecSet<String>>, unavailable: Option<&UnavailableImages>) {
        let context = EvaluationContext::new(0.0).with_available_images(available).with_unavailable_images(unavailable);
        expression.evaluate(&context).unwrap();
    }

    #[test]
    fn records_the_named_images_coalesce_passes_over_once() {
        let available: VecSet<String> = ["fallback".to_owned()].into_iter().collect();
        let unavailable = UnavailableImages::new();
        evaluate(&coalesce(), Some(&available), Some(&unavailable));
        evaluate(&coalesce(), Some(&available), Some(&unavailable));
        assert_eq!(unavailable.into_inner().into_iter().collect::<Vec<_>>(), ["late"]);
    }

    #[test]
    fn records_nothing_without_available_images() {
        let unavailable = UnavailableImages::new();
        evaluate(&coalesce(), None, Some(&unavailable));
        assert!(unavailable.into_inner().is_empty());
    }

    #[test]
    fn collectors_record_only_their_own_evaluations() {
        let (first, second) = (UnavailableImages::new(), UnavailableImages::new());
        evaluate(&coalesce(), Some(&VecSet::new()), Some(&first));
        evaluate(&coalesce(), Some(&VecSet::new()), None);
        assert_eq!(first.into_inner().len(), 2);
        assert!(second.into_inner().is_empty());
    }
}
