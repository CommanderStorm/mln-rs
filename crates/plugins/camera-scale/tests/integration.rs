use mln_camera_scale::{CAMERA_SCALE_EXPRESSION, CameraScalePlugin};
use mln_engine::RegistryBuilder;
use mln_style::StyleValue as _;
use mln_style::conversion::Convertible;
use mln_style::expression::functions::register_builtin_functions;
use mln_style::expression::{CameraContext, EvaluationContext, ParsingContext, Value};
use mln_style::property::table::PropertyInfo;
use mln_style::property::value::PropertyValue;

#[test]
fn camera_scale_reads_meters_per_pixel_and_enforces_placement_rules() {
    let mut builder = RegistryBuilder::new();
    register_builtin_functions(builder.functions_mut()).expect("builtins");
    builder.add_expression_plugin(CameraScalePlugin::new()).expect("camera-scale");
    let registry = builder.build();
    let functions = registry.functions();

    let json = serde_json::json!([CAMERA_SCALE_EXPRESSION]);
    let mut ctx = ParsingContext::new(functions);
    let expr = ctx.parse_expression(&Convertible::from(&json), None).expect("parse");
    assert!(expr.literal_value().is_none(), "CAMERA expression must not constant-fold");

    let cam = CameraContext { meters_per_pixel: 19.109, ..CameraContext::default() };
    assert_eq!(
        expr.evaluate(&EvaluationContext::default().with_camera(Some(cam))).expect("eval"),
        Value::Number(19.109)
    );

    let paint = PropertyInfo::paint("line-width");
    let layout = PropertyInfo::layout("text-size");
    let width_json = serde_json::json!(["/", 50, [CAMERA_SCALE_EXPRESSION]]);
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&width_json), &paint, functions).is_ok());
    assert!(PropertyValue::<f32>::convert(&Convertible::from(&width_json), &layout, functions).is_err());
}
