use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::conversion::{Converter, Convertible, Error};
use crate::expression::{EvaluationContext, Functions, GlobalStateMap, Image, ValueConverter};
use crate::feature::{PropertyMap, Value};
use crate::layer::{LayoutSet, PaintSet};
use crate::property::convert::convert_property_value;
use crate::property::evaluated::Faded;
use crate::property::evaluation::{PropertyEvaluationParameters, ZoomHistory};
use crate::property::table::{PropertyInfo, PropertyTable, SetTable};
use crate::property::transition::{TransitionOptions, TransitionParameters};
use crate::tests::util::{StubGeometryTileFeature, parse_json, start};
use crate::types::LineCapType;

fn parsed<T: Converter + ValueConverter + Clone>(json: &str) -> PropertyValue<T> {
    let mut error = Error::default();
    let value = convert_property_value::<T>(
        &Convertible::from(&parse_json(json)),
        &mut error,
        true,
        false,
        T::INTERPOLATED,
        &Functions::with_builtins(),
    );
    value.unwrap_or_else(|| panic!("{json}: {}", error.message))
}

fn parameters_at(zoom: f64, millis: u64) -> PropertyEvaluationParameters {
    let now = start() + Duration::from_millis(millis);
    let mut zoom_history = ZoomHistory::default();
    zoom_history.update(zoom, Some(now));
    PropertyEvaluationParameters::with_zoom_history(zoom_history, Some(now), Duration::ZERO)
}

fn one_second_transition() -> TransitionParameters {
    TransitionParameters::new(
        Some(start()),
        TransitionOptions { duration: Some(Duration::from_secs(1)), ..TransitionOptions::default() },
    )
}

fn constant(value: f32) -> TransitionableValue<PropertyValue<f32>> {
    TransitionableValue::new(PropertyValue::Constant(value))
}

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint, crate = crate)]
struct Opacity<S: Stage = Transitionable> {
    #[property(default = 1.0_f32)]
    opacity: S::Of<f32>,
}

#[test]
fn a_paint_value_goes_from_its_prior_value_to_its_new_one_over_its_transition() {
    for (millis, opacity) in [(500, 0.5), (1000, 0.0)] {
        let prior = Opacity { opacity: constant(1.0) };
        let paint = Opacity { opacity: constant(0.0) };
        let mut transitioning = paint.transitioned(&one_second_transition(), prior.untransitioned());

        let possibly_evaluated = transitioning.evaluate(&parameters_at(10.0, millis));

        assert_eq!(possibly_evaluated.opacity, Evaluated::Constant(opacity), "{millis} ms");
    }
}

#[test]
fn a_paint_set_has_a_transition_until_its_transition_ends() {
    let prior = Opacity { opacity: constant(1.0) };
    let paint = Opacity { opacity: constant(0.0) };
    let mut transitioning = paint.transitioned(&one_second_transition(), prior.untransitioned());

    transitioning.evaluate(&parameters_at(10.0, 500));
    assert!(transitioning.has_transition());

    transitioning.evaluate(&parameters_at(10.0, 1000));
    assert!(!transitioning.has_transition());
}

#[test]
fn an_untransitioned_paint_set_has_no_transition() {
    let paint = Opacity { opacity: constant(0.0) };

    let transitioning = paint.untransitioned();

    assert!(!transitioning.has_transition());
}

#[test]
fn a_paint_set_s_constants_mask_clears_the_bit_of_a_value_that_reads_the_feature() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(data_driven, default = 1.0_f32)]
        width: S::Of<f32>,
        #[property(constant, default = 1.0_f32)]
        opacity: S::Of<f32>,
        #[property(data_driven, default = Color::black())]
        color: S::Of<Color>,
    }
    let paint = Paint {
        width: constant(2.0),
        opacity: constant(0.5),
        color: TransitionableValue::new(parsed(r#"["to-color", ["get", "color"]]"#)),
    };

    let possibly_evaluated = paint.untransitioned().evaluate(&parameters_at(10.0, 0));

    assert_eq!(possibly_evaluated.constants_mask(), 0b01);
}

#[test]
fn a_paint_set_of_constants_crosses_the_wire() {
    let paint: Opacity = Opacity { opacity: constant(0.25) };

    let bytes = mln_wire::to_vec(&paint).unwrap();

    assert_eq!(mln_wire::from_slice::<Opacity>(&bytes).unwrap(), Opacity { opacity: constant(0.25) });
}

#[test]
fn an_evaluated_paint_set_crosses_the_wire() {
    let possibly_evaluated = Opacity { opacity: constant(0.25) }.untransitioned().evaluate(&parameters_at(10.0, 0));

    let bytes = mln_wire::to_vec(&possibly_evaluated).unwrap();

    let back: Opacity<PossiblyEvaluated> = mln_wire::from_slice(&bytes).unwrap();
    assert_eq!(back.opacity, Evaluated::Constant(0.25));
}

#[test]
fn a_layout_set_of_constants_crosses_the_wire() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(data_driven, default = 2.0_f32)]
        miter_limit: S::Of<f32>,
    }
    let layout: Layout = Layout { miter_limit: PropertyValue::Constant(4.0) };

    let bytes = mln_wire::to_vec(&layout).unwrap();

    assert_eq!(mln_wire::from_slice::<Layout>(&bytes).unwrap(), Layout { miter_limit: PropertyValue::Constant(4.0) });
}

#[test]
fn a_cross_faded_image_fades_from_the_lower_integer_zoom_s_image() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(cross_faded, default = Image::default())]
        pattern: S::Of<Image>,
    }
    let paint = Paint { pattern: TransitionableValue::new(parsed(r#"["step", ["zoom"], "low", 10, "high"]"#)) };

    let possibly_evaluated = paint.untransitioned().evaluate(&parameters_at(10.5, 0));

    let faded = Faded { from: Image::new("low"), to: Image::new("high") };
    assert_eq!(possibly_evaluated.pattern, Evaluated::CrossFaded(faded));
}

#[test]
fn a_dash_array_that_doesnt_read_the_feature_cross_fades() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(cross_faded_or_data_driven, default = Vec::new())]
        dasharray: S::Of<Vec<f32>>,
    }
    let paint = Paint {
        dasharray: TransitionableValue::new(parsed(
            r#"["step", ["zoom"], ["literal", [1, 2]], 10, ["literal", [3, 4]]]"#,
        )),
    };

    let possibly_evaluated = paint.untransitioned().evaluate(&parameters_at(10.5, 0));

    let faded = Faded { from: vec![1.0, 2.0], to: vec![3.0, 4.0] };
    assert_eq!(possibly_evaluated.dasharray, Evaluated::CrossFaded(faded));
}

#[test]
fn a_derived_value_takes_no_room_as_the_style_sets_it() {
    assert_eq!(size_of::<<Transitionable as Stage>::Derived<f32>>(), 0);
}

#[test]
fn an_integer_zoom_value_derived_from_another_evaluates_its_source_at_the_integer_zoom_below() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Width<S: Stage = Transitionable> {
        #[property(data_driven, default = 1.0_f32)]
        width: S::Of<f32>,
        #[property(integer_zoom, default = 1.0_f32, derived_from = width)]
        floor_width: S::Derived<f32>,
    }
    let paint =
        Width { width: TransitionableValue::new(parsed(r#"["step", ["zoom"], 1, 10.5, 2]"#)), ..Width::default() };

    let possibly_evaluated = paint.untransitioned().evaluate(&parameters_at(10.7, 0));

    assert_eq!(possibly_evaluated.width, Evaluated::Constant(2.0));
    assert_eq!(possibly_evaluated.floor_width, Evaluated::Constant(1.0));
}

#[test]
fn a_derived_value_transitions_with_its_source_s_transition_options() {
    use crate::property::transition::PropertyTransition;

    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Width<S: Stage = Transitionable> {
        #[property(data_driven, default = 1.0_f32)]
        width: S::Of<f32>,
        #[property(integer_zoom, default = 1.0_f32, derived_from = width)]
        floor_width: S::Derived<f32>,
    }

    let prior = Width { width: constant(0.0), ..Width::default() };
    let paint = Width {
        width: TransitionableValue {
            value: PropertyValue::Constant(2.0),
            options: PropertyTransition { duration: Some(Duration::from_secs(2)), ..PropertyTransition::default() },
        },
        ..Width::default()
    };
    let mut transitioning = paint.transitioned(&one_second_transition(), prior.untransitioned());

    // At 1000 ms, a 1 s default transition would have finished (2.0), whereas
    // the 2 s per-property transition is halfway (1.0) for both fields.
    let mid = transitioning.evaluate(&parameters_at(10.0, 1000));
    assert_eq!(mid.width, Evaluated::Constant(1.0));
    assert_eq!(mid.floor_width, Evaluated::Constant(1.0));
}

#[test]
fn a_layout_value_that_reads_the_feature_evaluates_for_each_feature() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(data_driven, default = 2.0_f32)]
        miter_limit: S::Of<f32>,
    }
    let layout = Layout { miter_limit: parsed(r#"["get", "miter"]"#) };
    let feature = StubGeometryTileFeature::new(PropertyMap::from_iter([("miter".to_owned(), Value::Double(7.0))]));

    let possibly_evaluated = layout.evaluate(&parameters_at(10.0, 0));
    let evaluated = possibly_evaluated.evaluate_all(&EvaluationContext::with_zoom_feature(10.0, Some(&feature)));

    assert_eq!(evaluated, Layout { miter_limit: 7.0 });
}

#[test]
fn an_integer_zoom_layout_value_evaluates_at_the_integer_zoom_below() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(integer_zoom, default = 0.0_f32)]
        step: S::Of<f32>,
    }
    let layout = Layout { step: parsed(r#"["step", ["zoom"], 1, 10.5, 2]"#) };

    let possibly_evaluated = layout.evaluate(&parameters_at(10.7, 0));
    let evaluated = possibly_evaluated.evaluate_all(&EvaluationContext::with_zoom_feature(10.7, None));

    assert_eq!(evaluated, Layout { step: 1.0 });
}

#[test]
fn a_layout_value_reads_the_global_state() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(data_driven, default = 0.0_f32)]
        sort_key: S::Of<f32>,
    }
    let layout = Layout { sort_key: parsed(r#"["global-state", "key"]"#) };
    let mut parameters = parameters_at(10.0, 0);
    parameters.global_state = Some(Arc::new(GlobalStateMap::from_iter([("key".to_owned(), Value::Double(3.0))])));

    let possibly_evaluated = layout.evaluate(&parameters);
    let evaluated = possibly_evaluated.evaluate_all(&EvaluationContext::with_zoom_feature(10.0, None));

    assert_eq!(evaluated, Layout { sort_key: 3.0 });
}

#[test]
fn a_layout_set_s_constants_mask_clears_the_bit_of_a_value_that_reads_the_feature() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(data_driven, default = 2.0_f32)]
        miter_limit: S::Of<f32>,
        #[property(constant, default = 0.0_f32)]
        offset: S::Of<f32>,
        #[property(data_driven, default = 0.0_f32)]
        sort_key: S::Of<f32>,
    }
    let layout = Layout {
        miter_limit: parsed(r#"["get", "miter"]"#),
        offset: PropertyValue::Constant(1.0),
        sort_key: PropertyValue::Constant(1.0),
    };

    let possibly_evaluated = layout.evaluate(&parameters_at(10.0, 0));

    assert_eq!(possibly_evaluated.constants_mask(), 0b10);
}

fn paint_entries<P: PaintSet>() -> Vec<PropertyInfo> {
    PropertyTable::joined(&P::TABLE, &SetTable::EMPTY).iter().copied().collect()
}

fn layout_entries<L: LayoutSet>() -> Vec<PropertyInfo> {
    PropertyTable::joined(&SetTable::EMPTY, &L::TABLE).iter().copied().collect()
}

#[test]
fn a_property_s_name_is_its_field_s_with_each_underscore_a_dash() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(constant, default = 1.0_f32)]
        line_gap_width: S::Of<f32>,
    }

    assert_eq!(paint_entries::<Paint>(), [PropertyInfo::paint("line-gap-width").interpolated()]);
}

#[test]
fn the_name_attribute_gives_a_property_s_name() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(name = "intensity", constant, default = 0.5_f32)]
        light_intensity: S::Of<f32>,
    }

    assert_eq!(paint_entries::<Paint>(), [PropertyInfo::paint("intensity").interpolated()]);
}

#[test]
fn a_property_is_interpolated_as_its_value_type_is() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(constant, default = 2.0_f32)]
        line_miter_limit: S::Of<f32>,
        #[property(constant, default = LineCapType::Butt)]
        line_cap: S::Of<LineCapType>,
    }

    assert_eq!(
        layout_entries::<Layout>(),
        [PropertyInfo::layout("line-miter-limit").interpolated(), PropertyInfo::layout("line-cap")]
    );
}

#[test]
fn interpolated_false_overrides_the_value_type() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(layout, crate = crate)]
    struct Layout<S: Stage = Unevaluated> {
        #[property(data_driven, interpolated = false, default = 0.0_f32)]
        line_sort_key: S::Of<f32>,
    }

    assert_eq!(layout_entries::<Layout>(), [PropertyInfo::layout("line-sort-key").data_driven()]);
}

#[test]
fn the_tokens_overridable_and_elevation_attributes_set_their_flags() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(tokens, overridable, elevation, interpolated = false, default = 1.0_f32)]
        text_opacity: S::Of<f32>,
    }

    assert_eq!(paint_entries::<Paint>(), [PropertyInfo::paint("text-opacity").tokens().overridable().elevation()]);
}

#[test]
fn a_cross_faded_property_that_can_read_the_feature_is_cross_faded_in_the_table() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(cross_faded, default = Image::default())]
        background_pattern: S::Of<Image>,
        #[property(cross_faded_data_driven, default = Image::default())]
        fill_pattern: S::Of<Image>,
        #[property(cross_faded_or_data_driven, default = Vec::new())]
        line_dasharray: S::Of<Vec<f32>>,
    }

    assert_eq!(
        paint_entries::<Paint>(),
        [
            PropertyInfo::paint("background-pattern"),
            PropertyInfo::paint("fill-pattern").data_driven().cross_faded(),
            PropertyInfo::paint("line-dasharray").data_driven().cross_faded(),
        ]
    );
}

#[test]
fn a_derived_value_has_no_entry_in_the_table() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(data_driven, default = 1.0_f32)]
        line_width: S::Of<f32>,
        #[property(integer_zoom, default = 1.0_f32, derived_from = line_width)]
        line_floor_width: S::Derived<f32>,
    }

    assert_eq!(paint_entries::<Paint>(), [PropertyInfo::paint("line-width").data_driven().interpolated()]);
}

#[test]
fn a_set_s_table_finds_each_property_by_name_in_its_field_s_slot() {
    #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
    #[property_set(paint, crate = crate)]
    struct Paint<S: Stage = Transitionable> {
        #[property(default = 1.0_f32)]
        line_width: S::Of<f32>,
        #[property(default = 0.0_f32)]
        line_blur: S::Of<f32>,
        #[property(default = 1.0_f32)]
        line_opacity: S::Of<f32>,
    }

    let table = PropertyTable::joined(&<Paint as PaintSet>::TABLE, &SetTable::EMPTY);

    assert_eq!(table.find("line-width", None), Some(0));
    assert_eq!(table.find("line-blur", None), Some(1));
    assert_eq!(table.find("line-opacity", None), Some(2));
}
