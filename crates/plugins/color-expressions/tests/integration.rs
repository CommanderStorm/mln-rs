use std::sync::Arc;

use mln_color_expressions::{CONTRAST_COLOR_EXPRESSION, ContrastColorPlugin, MIX_COLOR_EXPRESSION, MixColorPlugin};
use mln_engine::RegistryBuilder;
use mln_style::conversion::Convertible;
use mln_style::expression::functions::register_builtin_functions;
use mln_style::expression::{EvaluationContext, Expr, Functions, ParsingContext, Value};

fn parse(functions: &Arc<Functions>, json: &serde_json::Value) -> Expr {
    let mut ctx = ParsingContext::new(functions);
    ctx.parse_expression(&Convertible::from(json), None)
        .unwrap_or_else(|| panic!("failed to parse {json}: {}", ctx.combined_errors()))
}

#[test]
fn mix_color_and_contrast_color() {
    let mut builder = RegistryBuilder::new();
    register_builtin_functions(builder.functions_mut()).expect("builtins");
    builder.add_expression_plugin(MixColorPlugin::new()).expect("mix-color");
    builder.add_expression_plugin(ContrastColorPlugin::new()).expect("contrast-color");
    let registry = builder.build();
    let functions = registry.functions();

    // mix-color: pure, constant-folds.
    let mixed = parse(functions, &serde_json::json!([MIX_COLOR_EXPRESSION, "#ff0000", "#0000ff", 0.5]));
    assert!(mixed.literal_value().is_some(), "pure expression should constant-fold");
    let Value::Color(c) = mixed.evaluate(&EvaluationContext::default()).expect("mix-color") else {
        panic!("expected color");
    };
    let [r, g, b, a] = c.straight_rgba();
    assert!((r - 0.5).abs() < 1e-4 && g.abs() < 1e-4 && (b - 0.5).abs() < 1e-4 && (a - 1.0).abs() < 1e-4);

    // contrast-color: 1-arg overload picks white on dark, black on light.
    let on_dark = parse(functions, &serde_json::json!([CONTRAST_COLOR_EXPRESSION, "#101820"]));
    let Value::Color(c) = on_dark.evaluate(&EvaluationContext::default()).expect("on dark") else {
        panic!("expected color");
    };
    assert_eq!(c.straight_rgba(), [1.0, 1.0, 1.0, 1.0]);

    let on_light = parse(functions, &serde_json::json!([CONTRAST_COLOR_EXPRESSION, "#f8fafc"]));
    let Value::Color(c) = on_light.evaluate(&EvaluationContext::default()).expect("on light") else {
        panic!("expected color");
    };
    assert_eq!(c.straight_rgba(), [0.0, 0.0, 0.0, 1.0]);

    // contrast-color: 3-arg overload picks the better candidate.
    let picked = parse(functions, &serde_json::json!([CONTRAST_COLOR_EXPRESSION, "#202020", "#303030", "#ffee00"]));
    let Value::Color(c) = picked.evaluate(&EvaluationContext::default()).expect("picked") else {
        panic!("expected color");
    };
    assert!((c.straight_rgba()[0] - 1.0).abs() < 1e-4, "should pick bright yellow over dark gray");

    // Translucent candidate is composited over bg, so near-transparent white loses to opaque 50% gray on black.
    let translucent = parse(
        functions,
        &serde_json::json!([
            CONTRAST_COLOR_EXPRESSION,
            ["rgba", 0, 0, 0, 1],
            ["rgba", 255, 255, 255, 0.01],
            ["rgba", 128, 128, 128, 1]
        ]),
    );
    let Value::Color(c) = translucent.evaluate(&EvaluationContext::default()).expect("translucent") else {
        panic!("expected color");
    };
    assert!((c.straight_rgba()[3] - 1.0).abs() < 1e-4, "opaque gray should beat 1% alpha white on black");

    // Non-opaque background is rejected in both overloads (including near-1.0 alpha).
    for expr_json in [
        serde_json::json!([CONTRAST_COLOR_EXPRESSION, ["rgba", 0, 0, 0, ["min", 0.1, ["zoom"]]]]),
        serde_json::json!([CONTRAST_COLOR_EXPRESSION, ["rgba", 0, 0, 0, ["min", 0.999_995, ["zoom"]]]]),
        serde_json::json!([
            CONTRAST_COLOR_EXPRESSION,
            ["rgba", 0, 0, 0, ["min", 0.1, ["zoom"]]],
            ["rgba", 255, 255, 255, 1],
            ["rgba", 0, 0, 0, 1]
        ]),
    ] {
        let expr = parse(functions, &expr_json);
        let err = expr.evaluate(&EvaluationContext::new(10.0)).unwrap_err();
        assert!(err.message().contains("opaque"), "unexpected error: {}", err.message());
    }
}
