// Once the zoom crosses an integer, a continuous map cross-fades the
// properties that do (patterns, line dash arrays) for its fade duration,
// and asks for frames until the cross-fade ends, as MapLibre GL JS does,
// whatever its layers draw.

use std::sync::Arc;
use std::time::Duration;

use mln_gfx::frame::FrameTarget;
use mln_gfx::offscreen_target::OffscreenTarget;
use mln_style::size::Size;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::time::Instant;
use mln_style::{Edit, Style};

use super::fake_gpu::FakeGpu;
use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode};
use crate::map::{MapMode, TerrainOptions};
use crate::render::events::{RendererEvent, RendererEvents};
use crate::render::renderer::Renderer;
use crate::render::update_parameters::UpdateParameters;
use crate::tile_store::TileLodMode;

const STYLE: &str = r#"{"version": 8, "sources": {}, "layers": [{"id": "background", "type": "background", "paint": {"background-color": "white"}}]}"#;

#[test]
fn a_cross_fade_asks_for_frames_until_it_ends() {
    let registry = crate::tests::registry();
    let parsed = Style::from_json(registry.style(), STYLE).expect("the style");
    let mut style = Style::new(Arc::clone(registry.style()));
    for layer in parsed.layer_list().iter() {
        style.apply(Edit::AddLayer { layer: layer.clone(), before: None }).unwrap();
    }
    let style = Arc::new(style);
    let mut gpu = FakeGpu::default();
    let mut target = OffscreenTarget::<FakeGpu>::new(mln_gfx::Size::new(64, 64));
    let pool = crate::tests::pool();
    let mut renderer = Renderer::new(
        &gpu,
        1.0,
        crate::text::local_fonts::LocalGlyphs::default(),
        Arc::clone(&registry),
        Arc::new(|| {}),
        &pool,
    );
    let events = RendererEvents::new();
    renderer.set_event_queue(Some(events.clone()));
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(64, 64)).unwrap();
    let start = crate::tests::start_time();
    let fade = Duration::from_secs(1);
    // Draws a frame at `zoom` and `time`: whether it asks for another.
    let mut frame = |zoom: f64, time: Instant| {
        transform.jump_to(&CameraOptions { zoom: Some(zoom), ..Default::default() });
        let parameters = Arc::new(UpdateParameters {
            style_loaded: true,
            mode: MapMode::Continuous,
            pixel_ratio: 1.0,
            time_point: Some(time),
            view: transform.view().clone(),
            min_zoom: 0.0,
            max_zoom: 22.0,
            camera_moving: false,
            style: Arc::clone(&style),
            font_faces: None,
            sprite_loaded: true,
            feature_states: Arc::default(),
            file_source: None,
            prefetch_zoom_delta: 0,
            still_image_request: false,
            still_image_request_id: 0,
            update_id: 0,
            cross_source_collisions: true,
            fast_pfor_enabled: false,
            fade_duration: Some(fade),
            fades: true,
            terrain: TerrainOptions::default(),
            elevation: None,
            tile_lod_min_radius: 3.0,
            tile_lod_scale: 1.0,
            tile_lod_pitch_threshold: mln_style::math::deg2rad(60.0),
            tile_lod_zoom_shift: 0.0,
            tile_lod_mode: TileLodMode::Default,
            subdivision_granularity: SubdivisionGranularitySetting::none(),
        });
        let frame = renderer.update(&mut gpu, &parameters).expect("a continuous map's frame");
        let image = target.begin_frame(&mut gpu).expect("the frame's image");
        let drawn = renderer.render(&mut gpu, &image, frame);
        let handoff = target.end_frame(&mut gpu);
        renderer.finish_frame(&mut gpu, drawn, handoff);
        events
            .take()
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
    target.tear_down(&mut gpu);
}
