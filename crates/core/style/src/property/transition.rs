use std::sync::Arc;
use std::time::Duration;

use crate::collections::VecSet;
#[cfg(doc)]
use crate::constants::DEFAULT_STYLE_TRANSITION_EASE;
use crate::conversion::{Converter, Convertible, Error};
use crate::expression::GlobalStateMap;
use crate::feature::{Value, ValueObject};
use crate::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, mln_wire::Wire)]
pub struct TransitionOptions {
    pub duration: Option<Duration>,
    pub delay: Option<Duration>,
    /// The control points (x1, y1, x2, y2) of the cubic Bézier that eases
    /// the transition, with x1 and x2 between 0 and 1.
    /// [`DEFAULT_STYLE_TRANSITION_EASE`] when no transition sets one.
    ///
    /// A style can't set it: the style spec has no such key.
    pub easing: Option<[f64; 4]>,
    pub enable_placement_transitions: bool,
}

impl Default for TransitionOptions {
    fn default() -> Self {
        TransitionOptions::new(None, None, true)
    }
}

impl TransitionOptions {
    #[must_use]
    pub fn new(duration: Option<Duration>, delay: Option<Duration>, enable_placement_transitions: bool) -> Self {
        TransitionOptions { duration, delay, easing: None, enable_placement_transitions }
    }

    #[must_use]
    pub(crate) fn with_duration(duration: Duration) -> Self {
        TransitionOptions::new(Some(duration), None, true)
    }

    #[must_use]
    pub(crate) fn is_defined(&self) -> bool {
        self.duration.is_some() || self.delay.is_some()
    }

    #[must_use]
    pub(crate) fn serialize(&self) -> Value {
        PropertyTransition { duration: self.duration, delay: self.delay }.serialize()
    }
}

/// A property's own transition, as a layer's `*-transition` sets it. The
/// style's default transition fills in what it leaves unset, and holds what
/// only the host sets.
#[derive(Clone, Copy, Debug, Default, PartialEq, mln_wire::Wire)]
pub(crate) struct PropertyTransition {
    pub(crate) duration: Option<Duration>,
    pub(crate) delay: Option<Duration>,
}

impl PropertyTransition {
    /// This transition, with the style's `defaults` for what it leaves unset.
    #[must_use]
    pub(crate) fn merged(&self, defaults: &TransitionOptions) -> TransitionOptions {
        TransitionOptions {
            duration: self.duration.or(defaults.duration),
            delay: self.delay.or(defaults.delay),
            ..*defaults
        }
    }

    #[must_use]
    pub(crate) fn is_defined(&self) -> bool {
        self.duration.is_some() || self.delay.is_some()
    }

    #[must_use]
    pub(crate) fn serialize(&self) -> Value {
        let mut result = ValueObject::new();
        // Whole milliseconds, as integers.
        let millis = |duration: Duration| Value::Int(i64::try_from(duration.as_millis()).unwrap_or(i64::MAX));
        if let Some(duration) = self.duration {
            result.insert("duration".to_owned(), millis(duration));
        }
        if let Some(delay) = self.delay {
            result.insert("delay".to_owned(), millis(delay));
        }
        Value::Object(result)
    }
}

/// A change of the style's global state, across which the values that read it
/// transition from what they showed before.
#[derive(Clone, Debug)]
pub struct GlobalStateChange {
    /// The state before the change, which transitions already running keep reading.
    pub prior_state: Arc<GlobalStateMap>,
    /// The keys whose values differ between the prior and the current state.
    pub changed_keys: Arc<VecSet<String>>,
    /// Whether the global state is all that changed, so only the values that
    /// read a changed key start a new transition.
    pub state_only: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TransitionParameters {
    /// When the transitions start; `None` starts them ended.
    pub now: Option<Instant>,
    pub transition: TransitionOptions,
    /// Set when the global state changed since the last transition.
    pub global_state_change: Option<GlobalStateChange>,
}

impl TransitionParameters {
    /// Parameters without a global-state change.
    #[must_use]
    pub fn new(now: Option<Instant>, transition: TransitionOptions) -> Self {
        TransitionParameters { now, transition, global_state_change: None }
    }
}

/// `number` milliseconds, truncated to whole milliseconds; a negative
/// number, below the style spec's minimum of 0, gives zero, as does NaN.
fn whole_milliseconds(number: f32) -> Duration {
    Duration::from_millis(number as u64)
}

impl Converter for TransitionOptions {
    fn convert(value: &Convertible<'_>, error: &mut Error) -> Option<TransitionOptions> {
        let PropertyTransition { duration, delay } = PropertyTransition::convert(value, error)?;
        Some(TransitionOptions::new(duration, delay, true))
    }
}

impl Converter for PropertyTransition {
    fn convert(value: &Convertible<'_>, error: &mut Error) -> Option<PropertyTransition> {
        if !value.is_object() {
            error.message = "transition must be an object".to_owned();
            return None;
        }

        let mut result = PropertyTransition::default();

        if let Some(duration) = value.object_member("duration") {
            let Some(number) = duration.to_number() else {
                error.message = "duration must be a number".to_owned();
                return None;
            };
            result.duration = Some(whole_milliseconds(number));
        }

        if let Some(delay) = value.object_member("delay") {
            let Some(number) = delay.to_number() else {
                error.message = "delay must be a number".to_owned();
                return None;
            };
            result.delay = Some(whole_milliseconds(number));
        }

        Some(result)
    }
}
