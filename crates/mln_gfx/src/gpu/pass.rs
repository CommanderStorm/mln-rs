//! Per-pass draw state tracking shared by GPU backends.
//!
//! Each backend records draws into an open render pass and skips redundant
//! pipeline, bindings, geometry, and dynamic-state commands when consecutive
//! draws share them. [`PassState`] owns that diffing and clamps scissors to
//! the pass target's size.

use super::validation::PassTarget;
use super::{BindingsId, DynamicState, GeometryId, PipelineId, Scissor};
use crate::color_mode::Rgba;

/// The dynamic state fields that changed between two draws in a pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicChanges {
    pub depth_range: Option<(f32, f32)>,
    /// The new scissor, clamped to the pass target's size.
    pub scissor: Option<Scissor>,
    pub stencil_reference: Option<u32>,
    pub blend_constant: Option<Rgba>,
    pub line_width: Option<f32>,
}

/// What the draws in an open render pass have bound and set so far.
///
/// `G` is the geometry key the backend caches: [`GeometryId`] on backends that
/// bind raw vertex/index buffers directly, or a tuple including emulated draw
/// offsets on backends that shift vertex buffer bindings per draw.
#[derive(Clone, Copy, Debug)]
pub struct PassState<G = GeometryId> {
    pub target: PassTarget,
    pub pipeline: Option<PipelineId>,
    pub bindings: Option<BindingsId>,
    pub global_index: Option<u32>,
    pub geometry: Option<G>,
    dynamic: Option<DynamicState>,
}

impl<G> PassState<G> {
    /// A fresh pass with unknown initial state, so the first draw emits
    /// every binding and dynamic state.
    #[must_use]
    pub fn new(target: PassTarget) -> PassState<G> {
        PassState { target, pipeline: None, bindings: None, global_index: None, geometry: None, dynamic: None }
    }

    /// A fresh pass whose graphics API initializes dynamic state to `dynamic`
    /// (such as WebGPU's render-pass defaults), so the first draw skips
    /// dynamic state that already matches.
    #[must_use]
    pub fn with_dynamic(target: PassTarget, dynamic: DynamicState) -> PassState<G> {
        let clamped = DynamicState { scissor: dynamic.scissor.clamp(target.size), ..dynamic };
        PassState { target, pipeline: None, bindings: None, global_index: None, geometry: None, dynamic: Some(clamped) }
    }

    /// Forgets everything the draws set, as after lending the pass to a custom
    /// layer.
    pub fn forget(&mut self) {
        self.pipeline = None;
        self.bindings = None;
        self.global_index = None;
        self.geometry = None;
        self.dynamic = None;
    }

    /// Updates the bound pipeline and returns `true` if it changed.
    pub fn set_pipeline(&mut self, pipeline: PipelineId) -> bool {
        update(&mut self.pipeline, pipeline)
    }

    /// Updates the bound bindings and returns `true` if they changed.
    pub fn set_bindings(&mut self, bindings: BindingsId) -> bool {
        update(&mut self.bindings, bindings)
    }

    /// Updates the bound global index and returns `true` if it changed.
    pub fn set_global_index(&mut self, global_index: u32) -> bool {
        update(&mut self.global_index, global_index)
    }

    /// Updates the bound geometry key and returns `true` if it changed.
    pub fn set_geometry(&mut self, geometry: G) -> bool
    where
        G: PartialEq,
    {
        update(&mut self.geometry, geometry)
    }

    /// Compares `dynamic` against the last draw's state (clamping the scissor
    /// to `self.target.size`) without recording it yet. When `force` is true,
    /// every field is reported as changed.
    #[must_use]
    pub fn diff_dynamic(&self, dynamic: DynamicState, force: bool) -> DynamicChanges {
        let scissor = dynamic.scissor.clamp(self.target.size);
        let last = if force { None } else { self.dynamic };
        DynamicChanges {
            depth_range: last.is_none_or(|l| l.depth_range != dynamic.depth_range).then_some(dynamic.depth_range),
            scissor: last.is_none_or(|l| l.scissor != scissor).then_some(scissor),
            stencil_reference: last
                .is_none_or(|l| l.stencil_reference != dynamic.stencil_reference)
                .then_some(dynamic.stencil_reference),
            blend_constant: last
                .is_none_or(|l| l.blend_constant != dynamic.blend_constant)
                .then_some(dynamic.blend_constant),
            line_width: last.is_none_or(|l| l.line_width != dynamic.line_width).then_some(dynamic.line_width),
        }
    }

    /// Records `dynamic` (with its scissor clamped to `self.target.size`) as
    /// the pass's current dynamic state.
    pub fn record_dynamic(&mut self, dynamic: DynamicState) {
        self.dynamic = Some(DynamicState { scissor: dynamic.scissor.clamp(self.target.size), ..dynamic });
    }

    /// Records `dynamic` (with its scissor clamped to `self.target.size`) and
    /// returns the fields that changed since the last draw.
    pub fn update_dynamic(&mut self, dynamic: DynamicState) -> DynamicChanges {
        let changes = self.diff_dynamic(dynamic, false);
        self.record_dynamic(dynamic);
        changes
    }
}

fn update<T: PartialEq>(slot: &mut Option<T>, value: T) -> bool {
    if slot.as_ref() == Some(&value) {
        false
    } else {
        *slot = Some(value);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::size::Size;

    fn dynamic(scissor: Scissor) -> DynamicState {
        DynamicState {
            depth_range: (0.0, 1.0),
            scissor,
            stencil_reference: 0,
            blend_constant: Rgba::new(0.0, 0.0, 0.0, 0.0),
            line_width: 1.0,
        }
    }

    #[test]
    fn clamps_scissors_diffs_state_and_resets_on_forget() {
        let size = Size::new(64, 32);
        let target = PassTarget { size, targets: None };
        let mut state: PassState = PassState::new(target);

        let first = dynamic(Scissor { x: 10, y: 5, width: 100, height: 100 });
        let clamped = Scissor { x: 10, y: 5, width: 54, height: 27 };
        let changes = state.update_dynamic(first);
        assert_eq!(changes.depth_range, Some((0.0, 1.0)));
        assert_eq!(changes.scissor, Some(clamped));
        assert_eq!(changes.stencil_reference, Some(0));
        assert_eq!(changes.blend_constant, Some(Rgba::new(0.0, 0.0, 0.0, 0.0)));
        assert_eq!(changes.line_width, Some(1.0));

        // Same clamped scissor and state reports no changes.
        let same_clamped = dynamic(clamped);
        let changes = state.update_dynamic(same_clamped);
        assert_eq!(
            changes,
            DynamicChanges {
                depth_range: None,
                scissor: None,
                stencil_reference: None,
                blend_constant: None,
                line_width: None,
            }
        );

        // Force reports everything changed without mutating state.
        let forced = state.diff_dynamic(same_clamped, true);
        assert_eq!(forced.scissor, Some(clamped));
        assert_eq!(forced.depth_range, Some((0.0, 1.0)));

        // Forget clears both bindings and dynamic state.
        assert!(state.set_global_index(3));
        assert!(!state.set_global_index(3));
        state.forget();
        assert!(state.set_global_index(3));
        assert_eq!(state.update_dynamic(same_clamped).scissor, Some(clamped));
    }

    #[test]
    fn with_dynamic_skips_matching_defaults() {
        let size = Size::new(100, 50);
        let target = PassTarget { size, targets: None };
        let defaults = dynamic(Scissor::whole(size));
        let mut state: PassState = PassState::with_dynamic(target, defaults);

        let changes = state.update_dynamic(DynamicState { stencil_reference: 7, ..defaults });
        assert_eq!(changes.depth_range, None);
        assert_eq!(changes.scissor, None);
        assert_eq!(changes.stencil_reference, Some(7));
        assert_eq!(changes.blend_constant, None);
        assert_eq!(changes.line_width, None);
    }
}
