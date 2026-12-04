//! The renderer through its frames: what the terrain loads and tells the
//! map, which drapes draw again and what they hold, cross-fades, and what
//! the orchestrator drops on its workers.

mod crossfade;
mod drape_redraws;
mod drapes;
mod dynamic_plugins;
mod expression_invalidation;
mod layer_repaint;
mod orchestrator;
mod terrain;

use std::sync::Arc;

use mln_gfx::frame::FrameTarget;
use mln_gfx::offscreen_target::OffscreenTarget;
use mln_style::size::Size;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::{Edit, Style};

use crate::camera::View;
use crate::exec::pool::Pool;
use crate::map::{MapMode, TerrainOptions};
use crate::render::events::{RendererEvent, RendererEvents};
use crate::render::orchestrator::RenderOrchestrator;
use crate::render::renderer::Renderer;
use crate::render::update_parameters::UpdateParameters;
use crate::tests::fake_gpu::FakeGpu;
use crate::tile_store::TileLodMode;

/// An update in `mode` of `style`, loaded, in `view`, with the map's
/// defaults otherwise: no clock, file source, fades or ground.
pub(super) fn update_parameters(style: Arc<Style>, view: View, mode: MapMode) -> UpdateParameters {
    UpdateParameters {
        style_loaded: true,
        mode,
        pixel_ratio: 1.0,
        time_point: None,
        view,
        min_zoom: 0.0,
        max_zoom: 22.0,
        camera_moving: false,
        style,
        font_faces: None,
        sprite_loaded: true,
        feature_states: Arc::default(),
        file_source: None,
        prefetch_zoom_delta: 0,
        still_image_request: false,
        still_image_request_id: 0,
        update_id: 0,
        cross_source_collisions: true,
        fade_duration: None,
        fades: true,
        terrain: TerrainOptions::default(),
        elevation: None,
        tile_lod_min_radius: 3.0,
        tile_lod_scale: 1.0,
        tile_lod_pitch_threshold: mln_style::math::deg2rad(60.0),
        tile_lod_zoom_shift: 0.0,
        tile_lod_mode: TileLodMode::Default,
        subdivision_granularity: SubdivisionGranularitySetting::none(),
        host_expression_epochs: Arc::default(),
    }
}

/// The style of `json`: its sources with what their types know without a
/// fetch, its layers, its terrain and its transition.
pub(super) fn style_of(json: &str) -> Style {
    let registry = crate::tests::registry();
    let parsed = Style::from_json(registry.style(), json).expect("the style");
    let mut style = Style::new(Arc::clone(registry.style()));
    for source in parsed.sources().iter() {
        style.apply(Edit::AddSource(crate::tests::ready(source.clone()))).unwrap();
    }
    for layer in parsed.layer_list().iter() {
        style.apply(Edit::AddLayer { layer: layer.clone(), before: None }).unwrap();
    }
    style.apply(Edit::SetTerrain(parsed.terrain().map(|terrain| (**terrain).clone()))).unwrap();
    style.apply(Edit::SetTransition(parsed.transition_options())).unwrap();
    style
}

/// An orchestrator whose background work runs on `pool`.
pub(super) fn orchestrator(pool: &Pool) -> RenderOrchestrator {
    RenderOrchestrator::new(
        true,
        crate::text::local_fonts::LocalGlyphs::default(),
        Arc::default(),
        crate::text::font_face_engine::default_engine(),
        crate::tests::registry(),
        Arc::new(|| {}),
        pool,
    )
}

/// A renderer that draws its frames on the tests' GPU, which draws nothing,
/// into an offscreen target.
pub(super) struct TestRenderer {
    pub(super) gpu: FakeGpu,
    target: OffscreenTarget<FakeGpu>,
    pub(super) renderer: Renderer,
    events: RendererEvents,
}

impl TestRenderer {
    /// A renderer of `size` pixels whose background work runs on `pool`.
    pub(super) fn new(size: Size, pool: &Pool) -> Self {
        Self::with_registry(size, crate::tests::registry(), pool)
    }

    /// A renderer of `size` pixels with `registry` whose background work runs
    /// on `pool`.
    pub(super) fn with_registry(size: Size, registry: Arc<crate::Registry>, pool: &Pool) -> Self {
        let gpu = FakeGpu::default();
        let mut renderer =
            Renderer::new(&gpu, 1.0, crate::text::local_fonts::LocalGlyphs::default(), registry, Arc::new(|| {}), pool);
        let events = RendererEvents::new();
        renderer.set_event_queue(Some(events.clone()));
        let target = OffscreenTarget::new(mln_gfx::Size::new(size.width, size.height));
        TestRenderer { gpu, target, renderer, events }
    }

    /// Draws a frame of `parameters`, and returns what the renderer reported.
    pub(super) fn frame(&mut self, parameters: &Arc<UpdateParameters>) -> Vec<RendererEvent> {
        let (rendered, events) = self.try_frame(parameters);
        assert!(rendered, "a continuous map's frame");
        events
    }

    /// Updates and, if ready, draws a frame of `parameters`. Returns whether a
    /// frame was rendered alongside the events the renderer reported.
    pub(super) fn try_frame(&mut self, parameters: &Arc<UpdateParameters>) -> (bool, Vec<RendererEvent>) {
        let gpu = &mut self.gpu;
        let Some(frame) = self.renderer.update(gpu, parameters) else {
            return (false, self.events.take());
        };
        let image = self.target.begin_frame(gpu).expect("the frame's image");
        let drawn = self.renderer.render(gpu, &image, frame);
        let handoff = self.target.end_frame(gpu);
        self.renderer.finish_frame(gpu, drawn, handoff);
        (true, self.events.take())
    }
}

impl Drop for TestRenderer {
    fn drop(&mut self) {
        self.target.tear_down(&mut self.gpu);
    }
}
