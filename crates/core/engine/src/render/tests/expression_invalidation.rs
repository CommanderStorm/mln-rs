//! Re-evaluation of `Dependency::CAMERA` and `Dependency::HOST` custom
//! expression functions across camera updates and targeted host invalidation.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use mln_style::Style;
use mln_style::expression::functions::{DynamicEvaluator, DynamicOverload, Params, register_builtin_functions};
use mln_style::expression::{Dependency, EvaluationContext, EvaluationResult, Expr, Type, Value};
use mln_style::layer::{LayerStyle, LayerTypeInfo, NoProperties, SourceKind, StyleLayerType};
use mln_style::property::table::{PropertyTable, PropertyVisitor};
use mln_style::size::Size;
use parking_lot::Mutex;

use super::{TestRenderer, update_parameters};
use crate::RegistryBuilder;
use crate::camera::transform::Transform;
use crate::camera::{CameraOptions, ConstrainMode};
use crate::draw::draws::Draws;
use crate::layer::{EvaluateCx, Evaluation, FrameTile, Layer, LayerValues, NoTiles, PrepareCx};
use crate::map::MapMode;
use crate::render::update_parameters::{HostExpressionEpochs, UpdateParameters};

mln_style::layer_properties!(
    #[expect(non_snake_case, reason = "matches layer property set naming")]
    mod ProbePaint: paint {
        probe_value: constant f32 = 0.0_f32,
    }
);

struct ProbeStyle;

impl StyleLayerType for ProbeStyle {
    const INFO: LayerTypeInfo = LayerTypeInfo { name: "test.expr-probe", source: SourceKind::None, from_json: true };
    const PROPERTIES: &'static PropertyTable = &PROPERTIES;

    type LayoutProperties = NoProperties;
    type PaintProperties = ProbePaint::Transitionable;
    type Extra = ();

    fn visit_property<V: PropertyVisitor<LayerStyle<Self>>>(slot: usize, visitor: V) -> Option<V::Output> {
        visit(slot, visitor)
    }
}

#[derive(Default)]
struct Recorded {
    values: Vec<(String, f32)>,
}

static RECORDED: Mutex<Recorded> = Mutex::new(Recorded { values: Vec::new() });

struct ProbeLayer {
    id: String,
}

impl Layer for ProbeLayer {
    type Style = ProbeStyle;
    type Input = NoTiles;
    type Tile = ();

    fn new(values: &LayerValues<Self::Style>) -> Self {
        ProbeLayer { id: values.style.id.clone() }
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        let val = *cx.evaluated.paint.probe_value.uniform();
        RECORDED.lock().values.push((self.id.clone(), val));
        Evaluation::TRANSLUCENT
    }

    fn prepare(&mut self, _cx: &mut PrepareCx<'_, '_, Self>, _tiles: &[FrameTile<'_, Self>], _draws: &mut Draws) {}
}

#[derive(Debug)]
struct PitchExpr(Arc<AtomicUsize>);

impl DynamicEvaluator for PitchExpr {
    fn evaluate(&self, _args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Value::Number(cx.camera.map_or(0.0, |c| c.pitch)))
    }
}

#[derive(Debug)]
struct HostValueExpr {
    bits: Arc<AtomicU64>,
    calls: Arc<AtomicUsize>,
}

impl DynamicEvaluator for HostValueExpr {
    fn evaluate(&self, _args: &[Expr], _cx: &EvaluationContext<'_>) -> EvaluationResult {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Value::Number(f64::from_bits(self.bits.load(Ordering::Relaxed))))
    }
}

fn view_with_pitch(pitch_deg: f64) -> crate::camera::View {
    let mut transform = Transform::new(ConstrainMode::HeightOnly);
    transform.resize(Size::new(256, 256)).unwrap();
    transform.jump_to(&CameraOptions { zoom: Some(5.0), pitch: Some(pitch_deg), ..CameraOptions::default() });
    transform.view().clone()
}

#[test]
fn camera_and_host_expression_layers_reevaluate_only_when_their_inputs_change() {
    let pitch_calls = Arc::new(AtomicUsize::new(0));
    let font_bits = Arc::new(AtomicU64::new(1.0_f64.to_bits()));
    let font_calls = Arc::new(AtomicUsize::new(0));
    let other_bits = Arc::new(AtomicU64::new(10.0_f64.to_bits()));
    let other_calls = Arc::new(AtomicUsize::new(0));

    let mut builder = RegistryBuilder::new();
    register_builtin_functions(builder.functions_mut()).unwrap();
    builder.add_layer_type::<ProbeLayer>().unwrap();
    builder
        .functions_mut()
        .add_dynamic(
            "test:pitch",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::CAMERA,
                eval: Arc::new(PitchExpr(Arc::clone(&pitch_calls))),
            }],
        )
        .unwrap();
    builder
        .functions_mut()
        .add_dynamic(
            "test:font-scale",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::HOST,
                eval: Arc::new(HostValueExpr { bits: Arc::clone(&font_bits), calls: Arc::clone(&font_calls) }),
            }],
        )
        .unwrap();
    builder
        .functions_mut()
        .add_dynamic(
            "test:other-host",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::HOST,
                eval: Arc::new(HostValueExpr { bits: Arc::clone(&other_bits), calls: Arc::clone(&other_calls) }),
            }],
        )
        .unwrap();

    let registry = builder.build();
    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": {},
                "layers": [
                    {"id": "cam", "type": "test.expr-probe", "paint": {"probe-value": ["test:pitch"]}},
                    {"id": "font", "type": "test.expr-probe", "paint": {"probe-value": ["test:font-scale"]}},
                    {"id": "other", "type": "test.expr-probe", "paint": {"probe-value": ["test:other-host"]}}
                ]
            }"#,
        )
        .unwrap(),
    );

    RECORDED.lock().values.clear();
    let mut renderer = TestRenderer::with_registry(Size::new(256, 256), registry, &crate::tests::pool());

    // Frame 1: initial evaluation at pitch = 15 deg, font-scale = 1.0, other-host = 10.0.
    let mut params = update_parameters(Arc::clone(&style), view_with_pitch(15.0), MapMode::Continuous);
    renderer.frame(&Arc::new(params.clone()));
    let initial = std::mem::take(&mut RECORDED.lock().values);
    assert_eq!(initial, vec![("cam".into(), 15.0), ("font".into(), 1.0), ("other".into(), 10.0)]);

    // Frame 2: pitch changes to 45 deg. Only `cam` re-evaluates; host expressions are untouched.
    let font_before = font_calls.load(Ordering::Relaxed);
    let other_before = other_calls.load(Ordering::Relaxed);
    params.view = view_with_pitch(45.0);
    renderer.frame(&Arc::new(params.clone()));
    let after_pitch = std::mem::take(&mut RECORDED.lock().values);
    assert_eq!(after_pitch, vec![("cam".into(), 45.0)]);
    assert_eq!(font_calls.load(Ordering::Relaxed), font_before);
    assert_eq!(other_calls.load(Ordering::Relaxed), other_before);

    // Frame 3: targeted host invalidation of `test:font-scale` only.
    font_bits.store(1.75_f64.to_bits(), Ordering::Relaxed);
    let mut epochs = HostExpressionEpochs::default();
    epochs.by_name.insert("test:font-scale".to_owned(), 1);
    params.host_expression_epochs = Arc::new(epochs.clone());
    renderer.frame(&Arc::new(params.clone()));
    let after_font = std::mem::take(&mut RECORDED.lock().values);
    // `font` re-evaluates to 1.75; `other` is NOT called again even though its layer has HOST dep.
    assert!(after_font.contains(&("font".into(), 1.75)), "{after_font:?}");
    assert_eq!(other_calls.load(Ordering::Relaxed), other_before);

    // Frame 4: wildcard invalidation bumps `all` -> both host expressions re-evaluate.
    other_bits.store(22.0_f64.to_bits(), Ordering::Relaxed);
    epochs.all = 1;
    params.host_expression_epochs = Arc::new(epochs);
    renderer.frame(&Arc::new(UpdateParameters { ..params }));
    let after_all = std::mem::take(&mut RECORDED.lock().values);
    assert!(after_all.contains(&("other".into(), 22.0)), "{after_all:?}");
}

#[test]
fn light_and_sky_respect_targeted_host_and_camera_invalidation() {
    let light_bits = Arc::new(AtomicU64::new(0.4_f64.to_bits()));
    let light_calls = Arc::new(AtomicUsize::new(0));
    let sky_bits = Arc::new(AtomicU64::new(0.2_f64.to_bits()));
    let sky_calls = Arc::new(AtomicUsize::new(0));

    let mut builder = RegistryBuilder::new();
    builder
        .functions_mut()
        .add_dynamic(
            "test:light-host",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::HOST,
                eval: Arc::new(HostValueExpr { bits: Arc::clone(&light_bits), calls: Arc::clone(&light_calls) }),
            }],
        )
        .unwrap();
    builder
        .functions_mut()
        .add_dynamic(
            "test:sky-host",
            vec![DynamicOverload {
                result: Type::Number,
                params: Params::Fixed(vec![]),
                dependencies: Dependency::HOST,
                eval: Arc::new(HostValueExpr { bits: Arc::clone(&sky_bits), calls: Arc::clone(&sky_calls) }),
            }],
        )
        .unwrap();
    let registry = builder.build();
    let style = Arc::new(
        Style::from_json(
            registry.style(),
            r#"{
                "version": 8,
                "sources": {},
                "light": { "intensity": ["test:light-host"] },
                "sky": { "atmosphere-blend": ["test:sky-host"] },
                "layers": []
            }"#,
        )
        .unwrap(),
    );

    let mut renderer = TestRenderer::with_registry(Size::new(64, 64), registry, &crate::tests::pool());

    // Frame 1: initial evaluation runs both light and sky HOST expressions.
    let mut params = update_parameters(Arc::clone(&style), view_with_pitch(10.0), MapMode::Continuous);
    renderer.frame(&Arc::new(params.clone()));
    let light_after_init = light_calls.load(Ordering::Relaxed);
    let sky_after_init = sky_calls.load(Ordering::Relaxed);
    assert!(light_after_init >= 1);
    assert!(sky_after_init >= 1);

    // Frame 2: pitch-only camera change does not re-evaluate unrelated HOST light/sky properties.
    params.view = view_with_pitch(40.0);
    renderer.frame(&Arc::new(params.clone()));
    assert_eq!(light_calls.load(Ordering::Relaxed), light_after_init);
    assert_eq!(sky_calls.load(Ordering::Relaxed), sky_after_init);

    // Frame 3: invalidating `test:sky-host` re-evaluates sky without touching `test:light-host`.
    sky_bits.store(0.8_f64.to_bits(), Ordering::Relaxed);
    let mut epochs = HostExpressionEpochs::default();
    epochs.by_name.insert("test:sky-host".to_owned(), 1);
    params.host_expression_epochs = Arc::new(epochs.clone());
    renderer.frame(&Arc::new(params.clone()));
    assert!(sky_calls.load(Ordering::Relaxed) > sky_after_init);
    assert_eq!(light_calls.load(Ordering::Relaxed), light_after_init);

    // Frame 4: invalidating `test:light-host` re-evaluates light without touching `test:sky-host`.
    let sky_after_sky = sky_calls.load(Ordering::Relaxed);
    light_bits.store(0.9_f64.to_bits(), Ordering::Relaxed);
    epochs.by_name.insert("test:light-host".to_owned(), 1);
    params.host_expression_epochs = Arc::new(epochs);
    renderer.frame(&Arc::new(params));
    assert!(light_calls.load(Ordering::Relaxed) > light_after_init);
    assert_eq!(sky_calls.load(Ordering::Relaxed), sky_after_sky);
}
