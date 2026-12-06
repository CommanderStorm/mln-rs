//! Once the zoom crosses an integer, a continuous map cross-fades the
//! properties that do (patterns, line dash arrays) for its fade duration,
//! and asks for frames until the cross-fade ends only when a visible layer
//! uses a cross-faded property.

use std::sync::Arc;
use std::time::Duration;

use mln_style::size::Size;
use mln_style::time::Instant;

use super::{TestRenderer, style_of, update_parameters};
use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode};
use crate::map::MapMode;
use crate::render::events::RendererEvent;
use crate::render::update_parameters::UpdateParameters;

const PATTERN_STYLE: &str = r#"{"version": 8, "transition": {"duration": 0}, "sources": {}, "layers": [{"id": "background", "type": "background", "paint": {"background-pattern": "dots"}}]}"#;
const SOLID_STYLE: &str = r#"{"version": 8, "transition": {"duration": 0}, "sources": {}, "layers": [{"id": "background", "type": "background", "paint": {"background-color": "white"}}]}"#;

#[test]
fn a_cross_fade_asks_for_frames_until_it_ends() {
    let cases = [(PATTERN_STYLE, true), (SOLID_STYLE, false)];
    for (source, expects_fade) in cases {
        let style = Arc::new(style_of(source));
        let mut renderer = TestRenderer::new(Size::new(64, 64), &crate::tests::pool());
        let mut transform = Transform::new(ConstrainMode::HeightOnly);
        transform.resize(Size::new(64, 64)).unwrap();
        let start = crate::tests::start_time();
        let fade = Duration::from_secs(1);
        // Draws a frame at `zoom` and `time`: whether it asks for another.
        let mut frame = |zoom: f64, time: Instant| {
            transform.jump_to(&CameraOptions { zoom: Some(zoom), ..Default::default() });
            let parameters = UpdateParameters {
                time_point: Some(time),
                fade_duration: Some(fade),
                ..update_parameters(Arc::clone(&style), transform.view().clone(), MapMode::Continuous)
            };
            renderer
                .frame(&Arc::new(parameters))
                .into_iter()
                .find_map(|event| match event {
                    RendererEvent::RenderFrameFinished { needs_repaint, .. } => Some(needs_repaint),
                    _ => None,
                })
                .expect("the frame's report")
        };
        assert!(!frame(2.5, start), "nothing fades at first");
        assert_eq!(expects_fade, frame(3.5, start), "the zoom crossed 3");
        assert_eq!(expects_fade, frame(3.5, start + fade / 2), "halfway through the cross-fade");
        assert!(!frame(3.5, start + fade), "the cross-fade ended");
    }
}

/// Removing a pattern property with a nonzero paint transition keeps
/// cross-fade parameters active until the transition finishes.
#[test]
fn removing_a_pattern_with_a_transition_preserves_crossfade() {
    let mut style = style_of(PATTERN_STYLE);
    style
        .apply(mln_style::Edit::SetTransition(mln_style::TransitionOptions {
            duration: Some(Duration::from_millis(500)),
            ..Default::default()
        }))
        .unwrap();
    let style = Arc::new(style);
    let mut renderer = TestRenderer::new(Size::new(64, 64), &crate::tests::pool());
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    let start = crate::tests::start_time();
    let fade = Duration::from_secs(1);

    let mut run = |style: &Arc<mln_style::Style>, zoom: f64, time: Instant| {
        transform.jump_to(&CameraOptions { zoom: Some(zoom), ..Default::default() });
        let parameters = UpdateParameters {
            time_point: Some(time),
            fade_duration: Some(fade),
            ..update_parameters(Arc::clone(style), transform.view().clone(), MapMode::Continuous)
        };
        renderer.frame(&Arc::new(parameters));
    };

    run(&style, 2.5, start);
    // Remove background-pattern while crossing an integer zoom: the prior
    // pattern stays active during the 500ms paint transition, so crossfade
    // scales must be populated (non-zero).
    let mut cleared = (*style).clone();
    cleared
        .apply(mln_style::Edit::SetLayerProperty {
            layer: "background".to_owned(),
            name: "background-pattern".to_owned(),
            value: serde_json::Value::Null,
        })
        .unwrap();
    let cleared = Arc::new(cleared);
    run(&cleared, 3.5, start + Duration::from_millis(100));
    let evaluated = renderer.renderer.layer_evaluated("background").expect("background layer");
    let evaluated: &dyn std::any::Any = evaluated.as_ref();
    let evaluated = evaluated.downcast_ref::<crate::layer::EvaluatedLayer<mln_style::layers::Background>>().unwrap();
    assert!(evaluated.crossfade.from_scale > 0.0 && evaluated.crossfade.to_scale > 0.0, "{:?}", evaluated.crossfade);
}
