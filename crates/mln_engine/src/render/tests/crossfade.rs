//! Once the zoom crosses an integer, a continuous map cross-fades the
//! properties that do (patterns, line dash arrays) for its fade duration,
//! and asks for frames until the cross-fade ends, whatever its layers draw.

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

const STYLE: &str = r#"{"version": 8, "transition": {"duration": 0}, "sources": {}, "layers": [{"id": "background", "type": "background", "paint": {"background-color": "white"}}]}"#;

#[test]
fn a_cross_fade_asks_for_frames_until_it_ends() {
    let style = Arc::new(style_of(STYLE));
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
    assert!(frame(3.5, start), "the zoom crossed 3");
    assert!(frame(3.5, start + fade / 2), "halfway through the cross-fade");
    assert!(!frame(3.5, start + fade), "the cross-fade ended");
}
