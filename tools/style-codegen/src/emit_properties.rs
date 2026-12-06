use proc_macro2::{Literal, TokenStream};
use quote::{format_ident, quote};

use crate::defaults::default_expr;
use crate::emit_table::{Entry, layer_entries};
use crate::rust::{file, tokens};
use crate::spec::{LayerSpec, Property, Scope};
use crate::types::{EvaluatedType, camelize, evaluated_type, imports_for, is_color_ramp, is_data_driven, snake};

/// A property's kind in `#[property(..)]`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Constant,
    DataDriven,
    CrossFaded,
    CrossFadedDataDriven,
    CrossFadedOrDataDriven,
    ColorRamp,
}

impl Kind {
    /// The kind's name in `#[property(..)]`, or `None` for `constant`, which
    /// the attribute leaves out.
    fn attribute(self) -> Option<&'static str> {
        match self {
            Kind::Constant => None,
            Kind::DataDriven => Some("data_driven"),
            Kind::CrossFaded => Some("cross_faded"),
            Kind::CrossFadedDataDriven => Some("cross_faded_data_driven"),
            Kind::CrossFadedOrDataDriven => Some("cross_faded_or_data_driven"),
            Kind::ColorRamp => Some("color_ramp"),
        }
    }
}

/// The kind of a property, and its value type.
fn kind_and_type(property: &Property, scope: Scope) -> (Kind, String) {
    if is_color_ramp(property) {
        return (Kind::ColorRamp, "Color".into());
    }
    let kind = match scope {
        Scope::Layout if is_data_driven(property) => Kind::DataDriven,
        Scope::Layout => Kind::Constant,
        Scope::Paint => match property.property_type() {
            Some("data-driven") => Kind::DataDriven,
            Some("cross-faded-data-driven") if evaluated_type(property) == EvaluatedType::Image => {
                Kind::CrossFadedDataDriven
            }
            Some("cross-faded-data-driven") => Kind::CrossFadedOrDataDriven,
            Some("cross-faded") => Kind::CrossFaded,
            _ => Kind::Constant,
        },
    };
    (kind, evaluated_type(property).rust())
}

/// Whether `derive(PropertySet)` takes a value of type `t` to be
/// interpolated: `ValueConverter::INTERPOLATED` of its Rust type.
fn type_interpolates(t: &EvaluatedType) -> bool {
    use mln_style::color::Color;
    use mln_style::expression::{Formatted, Image, ValueConverter};
    use mln_style::padding::Padding;
    use mln_style::types::{
        ColorArray, NumberArray, Position, Rotation, TranslateAnchorType, VariableAnchorOffsetCollection,
    };

    fn interpolates<T: ValueConverter>() -> bool {
        T::INTERPOLATED
    }

    match t {
        EvaluatedType::Bool => interpolates::<bool>(),
        EvaluatedType::Float => interpolates::<f32>(),
        EvaluatedType::Double => interpolates::<f64>(),
        EvaluatedType::String => interpolates::<String>(),
        EvaluatedType::Color => interpolates::<Color>(),
        EvaluatedType::NumberArray => interpolates::<NumberArray>(),
        EvaluatedType::ColorArray => interpolates::<ColorArray>(),
        EvaluatedType::Padding => interpolates::<Padding>(),
        EvaluatedType::Image => interpolates::<Image>(),
        EvaluatedType::Formatted => interpolates::<Formatted>(),
        EvaluatedType::VariableAnchorOffsetCollection => interpolates::<VariableAnchorOffsetCollection>(),
        EvaluatedType::Position => interpolates::<Position>(),
        EvaluatedType::Rotation => interpolates::<Rotation>(),
        EvaluatedType::Enum(_) => interpolates::<TranslateAnchorType>(),
        EvaluatedType::Array(inner, _) => type_interpolates(inner),
        EvaluatedType::Vector(_) => interpolates::<Vec<f32>>(),
    }
}

/// A field of a set, with its `#[property(..)]`.
fn field(property: &Property, scope: Scope) -> TokenStream {
    let name = format_ident!("{}", snake(&property.name));
    let (kind, t) = kind_and_type(property, scope);
    let value_type = if kind == Kind::ColorRamp { EvaluatedType::Color } else { evaluated_type(property) };
    let flags = [
        ("tokens", property.flag("tokens")),
        ("overridable", property.flag("overridable")),
        ("elevation", property.expression_parameter("elevation")),
    ];
    let flags = flags.iter().filter(|(_, on)| *on).map(|(flag, _)| format_ident!("{flag}"));
    let interpolated = (property.interpolated() != type_interpolates(&value_type)).then(|| {
        let interpolated = property.interpolated();
        quote! { interpolated = #interpolated, }
    });
    let (ty, default) = if kind == Kind::ColorRamp {
        (quote! { S::ColorRamp }, quote! { Color::default() })
    } else {
        let t = tokens(&t);
        (quote! { S::Of<#t> }, tokens(&default_expr(property)))
    };
    let kind = kind.attribute().map(|kind| {
        let kind = format_ident!("{kind}");
        quote! { #kind, }
    });
    quote! {
        #[property(#kind #(#flags,)* #interpolated default = #default)]
        pub #name: #ty,
    }
}

/// The struct of a layer type's paint or layout properties, and a module of
/// aliases for the struct at each of its stages.
fn set(layer_type: &str, name: &str, scope: Scope, properties: &[Property]) -> TokenStream {
    let doc = format!(" The {} properties of a {layer_type} layer.", scope.name());
    let (scope_ident, home) = (format_ident!("{}", scope.name()), format_ident!("{}", scope.home_stage()));
    let name = format_ident!("{name}");
    let fields = properties.iter().map(|property| field(property, scope));
    let derived = (scope == Scope::Paint && properties.iter().any(|p| p.name == "line-width")).then(|| {
        quote! {
            /// `line-width` at the integer zoom below.
            #[property(integer_zoom, default = 1.0_f32, derived_from = line_width)]
            pub line_floor_width: S::Derived<f32>,
        }
    });
    let stages = match scope {
        Scope::Layout => {
            [("Unevaluated", "Unevaluated"), ("PossiblyEvaluated", "PossiblyEvaluated"), ("Values", "Evaluated")]
        }
        Scope::Paint => [
            ("Transitionable", "Transitionable"),
            ("Unevaluated", "Transitioning"),
            ("PossiblyEvaluated", "PossiblyEvaluated"),
        ],
    };
    let aliases = stages.iter().map(|(alias, stage)| {
        let (alias, stage) = (format_ident!("{alias}"), format_ident!("{stage}"));
        quote! { pub type #alias = super::#name<super::#stage>; }
    });
    let module = format_ident!("{name}Properties");
    quote! {
        #[doc = #doc]
        #[derive(Clone, Debug, Default, PartialEq, PropertySet)]
        #[property_set(#scope_ident, crate = crate)]
        pub struct #name<S: Stage = #home> {
            #(#fields)*
            #derived
        }

        /// The set at each of its stages.
        #[expect(non_snake_case, reason = "named as a type: the module stands for the layer's set of properties")]
        pub mod #module {
            #(#aliases)*
        }
    }
}

/// `heatmap-color`'s default, which the renderer falls back to when the
/// style leaves the property undefined.
fn default_heatmap_color(property: &Property) -> TokenStream {
    let default = property.default().expect("heatmap-color has a default");
    assert!(default.is_array(), "heatmap-color's default is not an array");
    let default = tokens(&serde_json::to_string(default).expect("JSON"));
    quote! {
        /// The default `heatmap-color`.
        #[must_use]
        #[expect(clippy::expect_used, reason = "the generated style-spec default always converts")]
        pub fn default_heatmap_color() -> ColorRampPropertyValue {
            let mut error = Error::default();
            let raw_value = serde_json::json!(#default);
            convert_color_ramp_property_value(&Convertible::from(&raw_value), &mut error, &Functions::with_builtins())
                .expect("the heatmap-color default converts")
        }
    }
}

pub(crate) fn emit(layer: &LayerSpec) -> String {
    let t = camelize(&layer.kind);
    let has_layout = !layer.layout_properties.is_empty();

    let mut imports: Vec<String> = vec![
        "crate::property::stage::PropertySet".into(),
        "crate::property::stage::Stage".into(),
        "crate::property::stage::Transitionable".into(),
        "crate::property::stage::Transitioning".into(),
        "crate::property::stage::PossiblyEvaluated".into(),
    ];
    if has_layout {
        imports.push("crate::property::stage::Unevaluated".into());
        imports.push("crate::property::stage::Evaluated".into());
    }
    imports.extend(imports_for(layer.paint_properties.iter().chain(&layer.layout_properties)));
    let heatmap_color = layer.paint_properties.iter().find(|p| p.name == "heatmap-color");
    if heatmap_color.is_some() {
        imports.extend(
            [
                "crate::property::color_ramp::ColorRampPropertyValue",
                "crate::property::color_ramp::convert_color_ramp_property_value",
                "crate::expression::Functions",
                "crate::conversion::Convertible",
                "crate::conversion::Error",
            ]
            .map(str::to_owned),
        );
    }

    let layout = has_layout.then(|| set(&layer.kind, &format!("{t}Layout"), Scope::Layout, &layer.layout_properties));
    let paint = set(&layer.kind, &format!("{t}Paint"), Scope::Paint, &layer.paint_properties);
    let heatmap_color = heatmap_color.map(default_heatmap_color);
    file(
        imports,
        &quote! {
            #layout
            #paint
            #heatmap_color
        },
    )
}

pub(crate) fn emit_spec_tables(layers: &[LayerSpec]) -> String {
    let mut imports = vec![
        "crate::layer::StyleLayerType".to_owned(),
        "crate::property::table::PropertyInfo".to_owned(),
        "crate::property::table::PropertyTable".to_owned(),
    ];
    let rows: Vec<TokenStream> = layers
        .iter()
        .map(|layer| {
            let t = camelize(&layer.kind);
            imports.push(format!("crate::layers::{t}"));
            let (kind, t) = (&layer.kind, format_ident!("{t}"));
            let infos = layer_entries(&layer.paint_properties, &layer.layout_properties);
            let infos = infos.iter().map(Entry::info);
            quote! { (#kind, #t::PROPERTIES, &[#(#infos),*]) }
        })
        .collect();
    let count = Literal::usize_unsuffixed(rows.len());
    let table = quote! {
        pub(super) const SPEC_TABLES: [(&str, &PropertyTable, &[PropertyInfo]); #count] = [#(#rows),*];
    };
    file(imports, &table)
}
