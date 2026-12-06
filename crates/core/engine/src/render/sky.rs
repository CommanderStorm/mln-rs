use std::sync::Arc;

use mln_style::expression::Dependency;
use mln_style::property::stage::{PossiblyEvaluated, Transitioning};
use mln_style::sky::{Sky, SkyProperties};
use mln_style::{PropertyEvaluationParameters, TransitionParameters};

pub(crate) type TransitioningSky = SkyProperties<Transitioning>;
pub(crate) type EvaluatedSky = SkyProperties<PossiblyEvaluated>;

pub(crate) struct RenderSky {
    pub(crate) sky: Arc<Sky>,
    transitioning: TransitioningSky,
    evaluated: EvaluatedSky,
}

impl RenderSky {
    #[must_use]
    pub(crate) fn new(sky: Arc<Sky>) -> Self {
        let transitioning = sky.properties.untransitioned();
        RenderSky { sky, transitioning, evaluated: EvaluatedSky::default() }
    }

    pub(crate) fn transition(&mut self, parameters: &TransitionParameters) {
        let prior = std::mem::take(&mut self.transitioning);
        self.transitioning = self.sky.properties.transitioned(parameters, prior);
    }

    pub(crate) fn evaluate(&mut self, parameters: &PropertyEvaluationParameters) {
        self.evaluated = self.transitioning.evaluate_with_previous(parameters, &self.evaluated);
    }

    pub(crate) fn dependencies(&self) -> Dependency {
        self.transitioning.dependencies()
    }

    pub(crate) fn has_transition(&self) -> bool {
        self.transitioning.has_transition()
    }

    pub(crate) fn evaluated(&self) -> &EvaluatedSky {
        &self.evaluated
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use approx::assert_ulps_eq;
    use mln_style::property::transition::TransitionOptions;
    use mln_style::property::value::PropertyValue;

    use super::*;

    /// A changed sky eases from its last value to the new one over the
    /// transition's duration, which the time of each evaluation measures.
    #[test]
    fn a_changed_sky_transitions_over_the_duration() {
        let mut sky = Sky::new();
        sky.properties.atmosphere_blend.value = PropertyValue::Constant(0.4);
        let mut changed = sky.clone();
        changed.properties.atmosphere_blend.value = PropertyValue::Constant(0.9);
        let mut render_sky = RenderSky::new(Arc::new(sky));
        render_sky.sky = Arc::new(changed);
        let start = crate::tests::start_time();
        let duration = Duration::from_millis(100);
        render_sky.transition(&TransitionParameters::new(
            Some(start),
            TransitionOptions { duration: Some(duration), ..TransitionOptions::default() },
        ));
        assert!(render_sky.has_transition());

        let blend_at = |render_sky: &mut RenderSky, elapsed| {
            let mut evaluation = PropertyEvaluationParameters::new(0.0);
            evaluation.now = Some(start + elapsed);
            render_sky.evaluate(&evaluation);
            *render_sky.evaluated().atmosphere_blend.uniform()
        };
        assert_ulps_eq!(0.4, blend_at(&mut render_sky, Duration::ZERO));
        let halfway = blend_at(&mut render_sky, duration / 2);
        assert!(0.4 < halfway && halfway < 0.9, "{halfway}");
        assert_ulps_eq!(0.9, blend_at(&mut render_sky, duration));
        assert!(!render_sky.has_transition());
    }
}
