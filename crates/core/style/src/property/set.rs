//! The values a property holds on its way from the style to the screen.
//!
//! [`TransitionableValue`] is a value as the style sets it,
//! [`TransitioningValue`] is one moving from an earlier value, and
//! [`Evaluated`] is one evaluated at a zoom. A property set's struct holds
//! these through `property::stage`, and `derive(PropertySet)` writes the code
//! that moves it between them.

use std::fmt::Debug;
use std::time::Duration;

use crate::constants::DEFAULT_STYLE_TRANSITION_EASE;
use crate::expression::{Dependency, global_state_refs_intersect, host_function_refs_intersect};
use crate::interpolate::Interpolate;
use crate::property::evaluated::{Evaluated, Evaluation};
use crate::property::evaluation::PropertyEvaluationParameters;
use crate::property::transition::{GlobalStateChange, PropertyTransition, TransitionOptions, TransitionParameters};
use crate::property::value::StyleValue;
use crate::time::Instant;
use crate::unitbezier::UnitBezier;

/// A value, and the values it transitions from.
#[derive(Clone, Debug, Default)]
pub struct TransitioningValue<V> {
    /// The value transitioned from, until the transition ends: evaluating
    /// after that drops it.
    prior: Option<Box<Prior<V>>>,
    /// When the transition from `prior` was set up; `None` without a clock,
    /// where it has already ended.
    start: Option<Instant>,
    /// How long after `start` the transition begins.
    delay: Duration,
    /// How long it lasts once it has begun.
    duration: Duration,
    value: V,
}

/// The value a transition comes from, and how it eases from it.
#[derive(Clone, Debug)]
struct Prior<V> {
    value: TransitioningValue<V>,
    easing: UnitBezier,
}

/// Where a transition stands at a time.
enum Stage {
    /// Its delay hasn't passed yet.
    Delayed,
    /// It is this share of the way from the prior value, in [0, 1).
    Running(f64),
    Ended,
}

impl<V: StyleValue> TransitioningValue<V> {
    #[must_use]
    pub fn new(value: V) -> Self {
        TransitioningValue { prior: None, start: None, delay: Duration::ZERO, duration: Duration::ZERO, value }
    }

    /// A transition from `prior` that starts at `now`, or one that has
    /// already ended for `None`.
    pub(crate) fn with_prior(
        value: V,
        prior: TransitioningValue<V>,
        transition: &TransitionOptions,
        now: Option<Instant>,
    ) -> Self {
        TransitioningValue {
            prior: transition.is_defined().then(|| {
                let [x1, y1, x2, y2] = transition.easing.unwrap_or(DEFAULT_STYLE_TRANSITION_EASE);
                Box::new(Prior { value: prior, easing: UnitBezier::new(x1, y1, x2, y2) })
            }),
            start: now,
            delay: transition.delay.unwrap_or_default(),
            duration: transition.duration.unwrap_or_default(),
            value,
        }
    }

    fn stage(&self, now: Option<Instant>) -> Stage {
        let (Some(now), Some(start)) = (now, self.start) else {
            return Stage::Ended;
        };
        let Some(running) = now.saturating_duration_since(start).checked_sub(self.delay) else {
            return Stage::Delayed;
        };
        if running < self.duration { Stage::Running(running.div_duration_f64(self.duration)) } else { Stage::Ended }
    }

    /// The value at `parameters.now`, as `evaluation` says, with `default`
    /// for an undefined value. A transition that has ended, or that ends in
    /// a data-driven value, drops the value it came from.
    ///
    /// Not inlined: the property sets call these once
    /// per property, so inlining copies them into every call.
    #[inline(never)]
    pub fn evaluate(
        &mut self,
        evaluation: Evaluation<V::Type>,
        parameters: &PropertyEvaluationParameters,
        default: V::Type,
    ) -> Evaluated<V::Type>
    where
        V::Type: Interpolate,
    {
        let final_value = self.value.evaluate(evaluation, parameters, default.clone());
        let stage = self.stage(parameters.now);
        let Some(prior) = self.prior.as_deref_mut() else {
            return final_value;
        };
        if matches!(stage, Stage::Ended) || self.value.is_data_driven() {
            // Transitions to data-driven properties are not supported: snap
            // to the data-driven value, so that layout sees the expression
            // and populates vertex buffers from it.
            self.prior = None;
            return final_value;
        }
        let prior_value = prior.value.evaluate(evaluation, parameters, default);
        match stage {
            Stage::Running(t) => prior_value.interpolate(&final_value, prior.easing.solve(t, 1e-6)),
            Stage::Delayed | Stage::Ended => prior_value,
        }
    }

    pub fn has_transition(&self) -> bool {
        self.prior.is_some()
    }

    pub fn is_undefined(&self) -> bool {
        self.value.is_undefined()
    }

    /// Keeps every step that reads a key changed by `change` on the state from
    /// before it, so that a new transition starts from what this one shows.
    pub(crate) fn retain_prior_global_state(&mut self, change: &GlobalStateChange) {
        self.value.retain_prior_global_state(change);
        if let Some(prior) = &mut self.prior {
            prior.value.retain_prior_global_state(change);
        }
    }

    pub fn value(&self) -> &V {
        &self.value
    }

    /// Evaluates the value if it may have changed since `previous`, or
    /// copies `previous`.
    #[inline(never)]
    pub fn evaluate_with_previous(
        &mut self,
        evaluation: Evaluation<V::Type>,
        parameters: &PropertyEvaluationParameters,
        default: V::Type,
        previous: &Evaluated<V::Type>,
    ) -> Evaluated<V::Type>
    where
        V::Type: Interpolate,
    {
        let dependencies = self.value.dependencies();
        let need_evaluate = parameters.layer_changed
            || parameters.has_crossfade
            || self.has_transition()
            || (parameters.zoom_changed && dependencies.intersects(Dependency::ZOOM))
            || (parameters.camera_changed && dependencies.intersects(Dependency::CAMERA))
            || (parameters.host_changed
                && dependencies.intersects(Dependency::HOST)
                && host_function_refs_intersect(
                    self.value.host_function_refs(),
                    parameters.invalidated_host_functions.as_deref(),
                ))
            || (parameters.global_state_changed
                && dependencies.intersects(Dependency::GLOBAL_STATE)
                && global_state_refs_intersect(
                    self.value.global_state_refs(),
                    parameters.changed_global_state_keys.as_deref(),
                ));
        if need_evaluate { self.evaluate(evaluation, parameters, default) } else { previous.clone() }
    }
}

/// A value as the style sets it, and how it transitions.
#[derive(Clone, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct TransitionableValue<V> {
    pub value: V,
    pub(crate) options: PropertyTransition,
}

impl<V: StyleValue> TransitionableValue<V> {
    /// A value that transitions with the style's default transition.
    #[must_use]
    pub fn new(value: V) -> Self {
        TransitionableValue { value, options: PropertyTransition::default() }
    }

    /// The value, in transition from `prior` as `params` and the value's
    /// own options say.
    #[inline(never)]
    pub fn transition(&self, params: &TransitionParameters, mut prior: TransitioningValue<V>) -> TransitioningValue<V> {
        if let Some(change) = &params.global_state_change {
            prior.retain_prior_global_state(change);
            if change.state_only && !self.value.transitions_on_global_state_change(Some(&change.changed_keys)) {
                return prior;
            }
        }
        TransitioningValue::with_prior(self.value.clone(), prior, &self.options.merged(&params.transition), params.now)
    }
}

/// What an overridable property's override reads: whether a formatted
/// section sets a text color.
pub trait OverridableSection {
    fn has_text_color(&self) -> bool;
}

impl OverridableSection for crate::expression::formatted::FormattedSection {
    fn has_text_color(&self) -> bool {
        self.text_color.is_some()
    }
}

impl OverridableSection for crate::expression::forms::format::FormatExpressionSection {
    fn has_text_color(&self) -> bool {
        self.text_color.is_some()
    }
}

#[cfg(test)]
#[path = "set_test.rs"]
mod tests;
