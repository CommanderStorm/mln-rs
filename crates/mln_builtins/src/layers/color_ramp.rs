//! Shared color-ramp evaluation and invalidation helpers for layers whose
//! paint properties sample a 1D color ramp (`heatmap`, `line`, `color-relief`).

use std::sync::Arc;

use mln_style::bitmap::PremultipliedImage;
use mln_style::expression::{Dependency, GlobalStateMap, global_state_refs_intersect};
use mln_style::property::color_ramp::ColorRampPropertyValue;
use mln_style::size::Size;
use mln_style::{PropertyEvaluationParameters, StyleValue as _};

/// The texels of a color ramp that blends between its colors.
pub(crate) const BLENDED_RAMP_WIDTH: u32 = 256;

/// A row of `width` texels of `color_value`, a `line-gradient` or
/// `heatmap-color` ramp, whose texel `i` holds the color at `i / width`;
/// `None` where the ramp is undefined.
pub(crate) fn color_ramp_image(
    color_value: &ColorRampPropertyValue,
    width: u32,
    global_state: Option<&GlobalStateMap>,
) -> Option<PremultipliedImage> {
    if color_value.is_undefined() {
        return None;
    }
    let mut image = PremultipliedImage::new(Size::new(width, 1));
    for (i, texel) in image.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let color = color_value.evaluate_ramp(i as f64 / f64::from(width), global_state);
        *texel = color.to_premultiplied().map(|c| (c * 255.0).floor() as u8);
    }
    Some(image)
}

/// Tracks the global-state snapshot last used to build a layer's color ramp
/// and reports when an evaluation invalidates the cached ramp.
#[derive(Default)]
pub(crate) struct ColorRampState {
    global_state: Option<Arc<GlobalStateMap>>,
}

impl ColorRampState {
    /// Updates the tracked global-state snapshot for `parameters` and returns
    /// whether the cached ramp for `ramp_value` needs to be rebuilt.
    ///
    /// A new or changed layer always needs a new ramp; otherwise only a change
    /// to a global-state key that `ramp_value` reads invalidates it.
    pub(crate) fn update(
        &mut self,
        ramp_value: &ColorRampPropertyValue,
        parameters: &PropertyEvaluationParameters,
    ) -> bool {
        let global_state_differs = match (&self.global_state, &parameters.global_state) {
            (None, None) => false,
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            _ => true,
        };
        let ramp_affected = parameters.layer_changed
            || (global_state_differs
                && ramp_value.dependencies().intersects(Dependency::GLOBAL_STATE)
                && global_state_refs_intersect(
                    ramp_value.global_state_refs(),
                    parameters.changed_global_state_keys.as_deref(),
                ));
        self.global_state = parameters.global_state.clone();
        ramp_affected
    }

    /// The global-state snapshot to evaluate the color ramp against.
    pub(crate) fn global_state(&self) -> Option<&GlobalStateMap> {
        self.global_state.as_deref()
    }
}
