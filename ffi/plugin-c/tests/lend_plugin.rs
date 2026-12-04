//! End-to-end validation of raw backend GPU command lending (`Draws::lend` +
//! `LayerInstance::lend` + `AfterGpu`) built purely on the C Plugin ABI
//! (`mln_plugin` + `libmaplibre_native_c`).

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use common::CMapHost;
use mln_plugin::{
    AfterGpu, Draws, EvaluateCx, EvaluatedLayer, Evaluation, GpuEnd, LayerDesc, LayerInput, LayerInstance, LayerPlugin,
    LendAt, LendEncoder, LendParameters, LendPass, LendStage, PrepareCx, RenderBackend, RenderPasses, Result,
    TerrainMode, TileOrder,
};
use mln_plugin_c::RegistryBuilder;

#[derive(Debug)]
struct LendEvent {
    at: LendAt,
    width: u32,
    height: u32,
    layer_depth: Option<f64>,
}

struct LendRecord {
    backend_handles_valid: AtomicBool,
    lend_after_gpu_runs: AtomicUsize,
    lend_after_gpu_completed: AtomicBool,
    lend_after_gpu_dropped: AtomicBool,
    drop_after_gpu_runs: AtomicUsize,
    drop_after_gpu_completed: AtomicBool,
    drop_after_gpu_dropped: AtomicBool,
    instance_dropped: AtomicBool,
}

impl LendRecord {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            backend_handles_valid: AtomicBool::new(true),
            lend_after_gpu_runs: AtomicUsize::new(0),
            lend_after_gpu_completed: AtomicBool::new(false),
            lend_after_gpu_dropped: AtomicBool::new(false),
            drop_after_gpu_runs: AtomicUsize::new(0),
            drop_after_gpu_completed: AtomicBool::new(false),
            drop_after_gpu_dropped: AtomicBool::new(false),
            instance_dropped: AtomicBool::new(false),
        })
    }
}

struct ClosureDropGuard(Arc<LendRecord>, bool);

impl Drop for ClosureDropGuard {
    fn drop(&mut self) {
        if self.1 {
            self.0.drop_after_gpu_dropped.store(true, Ordering::Release);
        } else {
            self.0.lend_after_gpu_dropped.store(true, Ordering::Release);
        }
    }
}

struct LendTestPlugin {
    record: Arc<LendRecord>,
    event_tx: mpsc::Sender<LendEvent>,
}

struct LendTestInstance {
    record: Arc<LendRecord>,
    event_tx: mpsc::Sender<LendEvent>,
    after_gpu: Option<AfterGpu>,
    scheduled_in_lend: bool,
}

impl Drop for LendTestInstance {
    fn drop(&mut self) {
        self.record.instance_dropped.store(true, Ordering::Release);
        if let Some(after_gpu) = self.after_gpu.take() {
            // Exercise `AfterGpu::clone` too before pushing a cleanup callback.
            let cloned = after_gpu;
            let rec = Arc::clone(&self.record);
            let guard = ClosureDropGuard(Arc::clone(&self.record), true);
            cloned
                .push(move |end| {
                    let _keep = &guard;
                    rec.drop_after_gpu_runs.fetch_add(1, Ordering::AcqRel);
                    if end == GpuEnd::Completed {
                        rec.drop_after_gpu_completed.store(true, Ordering::Release);
                    }
                })
                .expect("AfterGpu::push in Drop");
        }
    }
}

impl LayerPlugin for LendTestPlugin {
    type Instance = LendTestInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: "org.maplibre.test-lend-layer",
            input: LayerInput::Frame,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            properties: &[],
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        Ok(LendTestInstance {
            record: Arc::clone(&self.record),
            event_tx: self.event_tx.clone(),
            after_gpu: None,
            scheduled_in_lend: false,
        })
    }
}

impl LayerInstance for LendTestInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::TRANSLUCENT)
    }

    fn prepare(&mut self, _cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        draws.lend(LendAt::BeforePasses).expect("draws.lend(BeforePasses)");
        draws.lend(LendAt::Pass).expect("draws.lend(Pass)");
    }

    fn lend(&mut self, params: &LendParameters<'_>) {
        let frame = params.frame();
        let stage = params.stage();
        match stage {
            LendStage::BeforePasses { backend, encoder } => {
                let _ = self.event_tx.send(LendEvent {
                    at: LendAt::BeforePasses,
                    width: frame.width,
                    height: frame.height,
                    layer_depth: None,
                });
                let ok = match (backend, encoder) {
                    (RenderBackend::Metal, LendEncoder::Metal(m)) => !m.command_buffer.is_null(),
                    (RenderBackend::Vulkan, LendEncoder::Vulkan(v)) => {
                        !v.command_buffer.is_null() && !v.context.device.is_null()
                    }
                    (RenderBackend::D3d12, LendEncoder::D3d12(d)) => !d.device.is_null() && !d.command_list.is_null(),
                    (RenderBackend::OpenGl, LendEncoder::OpenGl(_)) => true,
                    (RenderBackend::WebGpu, LendEncoder::WebGpu(w)) => w.device != 0 && w.encoder != 0,
                    _ => false,
                };
                if !ok {
                    self.record.backend_handles_valid.store(false, Ordering::Release);
                }
            }
            LendStage::Pass { backend, pass, layer_depth } => {
                let _ = self.event_tx.send(LendEvent {
                    at: LendAt::Pass,
                    width: frame.width,
                    height: frame.height,
                    layer_depth: Some(layer_depth),
                });
                let ok = match (backend, pass) {
                    (RenderBackend::Metal, LendPass::Metal(m)) => {
                        !m.encoder.is_null()
                            && !m.command_buffer.is_null()
                            && m.color_format != 0
                            && m.sample_count >= 1
                    }
                    (RenderBackend::Vulkan, LendPass::Vulkan(v)) => {
                        !v.command_buffer.is_null() && v.render_pass != 0 && v.color_format != 0
                    }
                    (RenderBackend::D3d12, LendPass::D3d12(d)) => {
                        !d.device.is_null() && !d.command_list.is_null() && d.color_format != 0
                    }
                    (RenderBackend::OpenGl, LendPass::OpenGl(_)) => true,
                    (RenderBackend::WebGpu, LendPass::WebGpu { device, encoder, color_format, sample_count, .. }) => {
                        device != 0 && encoder != 0 && !color_format.is_empty() && sample_count >= 1
                    }
                    _ => false,
                };
                if !ok {
                    self.record.backend_handles_valid.store(false, Ordering::Release);
                }

                if let Some(after_gpu_ref) = params.after_gpu() {
                    if self.after_gpu.is_none() {
                        self.after_gpu = Some(after_gpu_ref.clone_handle().expect("clone_handle"));
                    }
                    if !self.scheduled_in_lend {
                        self.scheduled_in_lend = true;
                        let rec = Arc::clone(&self.record);
                        let guard = ClosureDropGuard(Arc::clone(&self.record), false);
                        after_gpu_ref
                            .push(move |end| {
                                let _keep = &guard;
                                rec.lend_after_gpu_runs.fetch_add(1, Ordering::AcqRel);
                                if end == GpuEnd::Completed {
                                    rec.lend_after_gpu_completed.store(true, Ordering::Release);
                                }
                            })
                            .expect("AfterGpuRef::push in lend");
                    }
                } else {
                    self.record.backend_handles_valid.store(false, Ordering::Release);
                }
            }
        }
    }
}

#[test]
fn lend_plugin_layer_receives_before_passes_and_pass_and_runs_after_gpu() {
    let record = LendRecord::new();
    let (event_tx, event_rx) = mpsc::channel();

    let mut builder = RegistryBuilder::new().expect("RegistryBuilder::new");
    builder.register_builtins().expect("register_builtins");
    builder.register_layer(LendTestPlugin { record: Arc::clone(&record), event_tx }).expect("register_layer");
    let registry = builder.build().expect("build registry");

    let host = CMapHost::new(&registry, 128, 128);
    host.set_style_json(
        r##"{
  "version": 8,
  "center": [0, 0],
  "zoom": 0,
  "layers": [
    {
      "id": "bg",
      "type": "background",
      "paint": { "background-color": "#204060" }
    },
    {
      "id": "lend-layer",
      "type": "org.maplibre.test-lend-layer"
    }
  ]
}"##,
    );

    host.render_still();

    let events: Vec<LendEvent> = event_rx.try_iter().collect();
    assert!(events.len() >= 2, "expected BeforePasses + Pass lend events, got {events:?}");
    assert_eq!(events[0].at, LendAt::BeforePasses, "BeforePasses must run before Pass");
    assert_eq!(events[1].at, LendAt::Pass, "Pass must follow BeforePasses");
    assert!(events.iter().all(|e| e.width == 128 && e.height == 128), "unexpected frame sizes: {events:?}");
    let depths: Vec<f64> = events.iter().filter_map(|e| e.layer_depth).collect();
    assert_ne!(depths.len(), 0);
    assert!(depths.iter().all(|&d| (0.0..=1.0).contains(&d)), "layer_depth should lie within [0, 1], got {depths:?}");
    assert!(record.backend_handles_valid.load(Ordering::Acquire), "backend encoder/pass handles must be valid");

    // Removing the layer and rendering again drops the instance on the render thread,
    // which pushes its `AfterGpu` teardown callback.
    host.remove_style_layer("lend-layer");
    host.render_still();
    drop(host);
    drop(registry);

    assert!(record.instance_dropped.load(Ordering::Acquire), "LayerInstance::drop must run");
    assert_eq!(record.lend_after_gpu_runs.load(Ordering::Acquire), 1, "lend AfterGpu callback must run once");
    assert!(record.lend_after_gpu_completed.load(Ordering::Acquire), "lend AfterGpu must finish with Completed");
    assert!(record.lend_after_gpu_dropped.load(Ordering::Acquire), "lend AfterGpu closure must drop (no leak)");
    assert_eq!(record.drop_after_gpu_runs.load(Ordering::Acquire), 1, "drop AfterGpu callback must run once");
    assert!(record.drop_after_gpu_completed.load(Ordering::Acquire), "drop AfterGpu must finish with Completed");
    assert!(record.drop_after_gpu_dropped.load(Ordering::Acquire), "drop AfterGpu closure must drop (no leak)");
}
