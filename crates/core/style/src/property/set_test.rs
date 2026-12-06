use std::sync::Arc;

use super::*;
use crate::collections::VecSet;
use crate::conversion::{Converter, Convertible, Error};
use crate::expression::{Functions, GlobalStateMap, Image, ValueConverter, dsl};
use crate::feature::Value;
use crate::light::LightProperties;
use crate::property::convert::convert_property_value;
use crate::property::evaluation::ZoomHistory;
use crate::property::expression::PropertyExpression;
use crate::property::value::PropertyValue;
use crate::tests::util::{parse_json, start};

fn parameters(elapsed: Duration, global_state: Option<Arc<GlobalStateMap>>) -> PropertyEvaluationParameters {
    let mut zoom_history = ZoomHistory::default();
    zoom_history.update(0.0, Some(start() + elapsed));
    let mut parameters =
        PropertyEvaluationParameters::with_zoom_history(zoom_history, Some(start() + elapsed), Duration::ZERO);
    parameters.global_state = global_state;
    parameters
}

fn evaluate(property: &mut TransitioningValue<PropertyValue<f32>>, elapsed: Duration) -> f32 {
    *property.evaluate(Evaluated::plain, &parameters(elapsed, None), 0.0).uniform()
}

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// A constant set with `options` after a constant 0.
fn from_zero_to_one(options: TransitionOptions) -> TransitioningValue<PropertyValue<f32>> {
    let zero = TransitioningValue::with_prior(
        PropertyValue::Constant(0.0),
        TransitioningValue::default(),
        &options,
        Some(start()),
    );
    TransitioningValue::with_prior(PropertyValue::Constant(1.0), zero, &options, Some(start()))
}

#[test]
fn a_constant_transitions_after_its_delay_easing_in_and_out() {
    let mut unset = TransitioningValue::<PropertyValue<f32>>::default();
    assert_eq!(evaluate(&mut unset, Duration::ZERO), 0.0);

    let untransitioned = TransitionOptions::default();
    let undelayed = TransitionOptions { duration: Some(ms(1000)), ..TransitionOptions::default() };
    let delayed = TransitionOptions { delay: Some(ms(1000)), ..undelayed };
    for (options, elapsed, value) in [
        (untransitioned, 0, 1.0),
        (undelayed, 0, 0.0),
        (undelayed, 500, 0.5),
        (undelayed, 1500, 1.0),
        (delayed, 500, 0.0),
        (delayed, 612, 0.0),
        (delayed, 1500, 0.5),
        (delayed, 2500, 1.0),
    ] {
        let mut property = from_zero_to_one(options);
        assert_eq!(evaluate(&mut property, ms(elapsed)), value, "{options:?} after {elapsed} ms");
    }
}

/// Evaluating past its end drops the transition.
#[test]
fn a_transition_ends_at_its_duration() {
    let mut property = from_zero_to_one(TransitionOptions { duration: Some(ms(1000)), ..TransitionOptions::default() });
    assert_eq!(evaluate(&mut property, ms(500)), 0.5);
    assert!(property.has_transition());
    assert_eq!(evaluate(&mut property, ms(1000)), 1.0);
    assert!(!property.has_transition());
}

/// A transition eases with the style's curve, or the default curve, which
/// eases in.
#[test]
fn a_transition_eases_with_the_styles_curve() {
    let style = |easing| TransitionOptions { duration: Some(ms(1000)), easing, ..TransitionOptions::default() };
    // (the style's transition, progress after 250 ms)
    for (style, expected) in [(style(None), 0.0708), (style(Some([0.0, 0.0, 0.25, 1.0])), 0.5481)] {
        let property = TransitionableValue::new(PropertyValue::Constant(1.0_f32));
        let prior = TransitioningValue::new(PropertyValue::Constant(0.0_f32));
        let mut property = property.transition(&TransitionParameters::new(Some(start()), style), prior);
        let progress = evaluate(&mut property, ms(250));
        assert!((progress - expected).abs() < 1e-3, "{style:?}: {progress}");
    }
}

/// A transition to a data-driven value shows the final value at once.
#[test]
fn a_transition_to_a_data_driven_value_ends_at_once() {
    let transition =
        TransitionOptions { delay: Some(ms(1000)), duration: Some(ms(1000)), ..TransitionOptions::default() };
    let zero = TransitioningValue::new(PropertyValue::Constant(0.0_f32));
    let expression = PropertyExpression::<f32>::from_expr(dsl::number(dsl::get_str("property_name"), None));
    let mut property =
        TransitioningValue::with_prior(PropertyValue::Expression(expression), zero, &transition, Some(start()));
    assert!(!property.evaluate(Evaluated::plain, &parameters(Duration::ZERO, None), 0.0).is_constant());
}

fn global_state_value<T: Converter + ValueConverter + Clone>(json: &str) -> PropertyValue<T> {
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

fn width(width: f64) -> Arc<GlobalStateMap> {
    Arc::new(GlobalStateMap::from_iter([("width".to_owned(), Value::Double(width))]))
}

/// A change of `changed_key` from `prior_state`, `elapsed` after the start,
/// with a one second transition.
fn state_change(
    prior_state: Arc<GlobalStateMap>,
    changed_key: &str,
    elapsed: u64,
    state_only: bool,
) -> TransitionParameters {
    TransitionParameters {
        now: Some(start() + ms(elapsed)),
        transition: TransitionOptions { duration: Some(ms(1000)), ..TransitionOptions::default() },
        global_state_change: Some(GlobalStateChange {
            prior_state,
            changed_keys: Arc::new(VecSet::from_iter([changed_key.to_owned()])),
            state_only,
        }),
    }
}

fn untransitioned() -> TransitionParameters {
    TransitionParameters::new(Some(start()), TransitionOptions::default())
}

fn evaluate_with(
    property: &mut TransitioningValue<PropertyValue<f32>>,
    state: Arc<GlobalStateMap>,
    elapsed: u64,
) -> f32 {
    *property.evaluate(Evaluated::plain, &parameters(ms(elapsed), Some(state)), 0.0).uniform()
}

/// A global state change transitions a property that reads the changed key
/// from the value the prior state gave it; a change back halfway, with or
/// without a layer change in the same frame, starts from the value shown.
#[test]
fn a_global_state_change_transitions_from_the_value_shown() {
    for state_only in [true, false] {
        let set = TransitionableValue::new(global_state_value::<f32>(r#"["global-state", "width"]"#));
        let mut property = set.transition(&untransitioned(), TransitioningValue::default());
        assert_eq!(evaluate_with(&mut property, width(0.0), 0), 0.0);

        property = set.transition(&state_change(width(0.0), "width", 0, true), property);
        assert_eq!(evaluate_with(&mut property, width(1.0), 0), 0.0);
        assert_eq!(evaluate_with(&mut property, width(1.0), 500), 0.5);

        property = set.transition(&state_change(width(1.0), "width", 500, state_only), property);
        assert_eq!(evaluate_with(&mut property, width(0.0), 500), 0.5, "state only: {state_only}");
        assert_eq!(evaluate_with(&mut property, width(0.0), 2500), 0.0, "state only: {state_only}");
    }
}

#[test]
fn a_global_state_change_leaves_a_property_that_doesnt_read_the_key() {
    let set = TransitionableValue::new(global_state_value::<f32>(r#"["global-state", "width"]"#));
    let mut property = set.transition(&untransitioned(), TransitioningValue::default());
    property = set.transition(&state_change(width(0.0), "color", 0, true), property);
    assert!(!property.has_transition());
    assert_eq!(evaluate_with(&mut property, width(1.0), 0), 1.0);

    let mut light: LightProperties = LightProperties::default();
    light.intensity.value = global_state_value::<f32>(r#"["global-state", "width"]"#);
    let mut transitioning = light.transitioned(&untransitioned(), light.untransitioned());
    transitioning = light.transitioned(&state_change(width(0.0), "width", 0, true), transitioning);
    assert!(transitioning.intensity.has_transition());
    assert!(!transitioning.color.has_transition());
}

/// Pattern images are laid out into tiles, not interpolated, so a state
/// change applies at once.
#[test]
fn a_global_state_change_switches_a_pattern_at_once() {
    let set = TransitionableValue::new(global_state_value::<Image>(r#"["image", ["global-state", "pattern"]]"#));
    let mut property = set.transition(&untransitioned(), TransitioningValue::default());
    let prior_state = Arc::new(GlobalStateMap::from_iter([("pattern".to_owned(), Value::String("a".to_owned()))]));
    property = set.transition(&state_change(prior_state, "pattern", 0, true), property);
    assert!(!property.has_transition());
}
