use serde_json::{Map, Value, json};

/// One layout, paint, light or sky property: the spec entry plus its name.
#[derive(Clone, Debug)]
pub(crate) struct Property {
    pub(crate) name: String,
    pub(crate) spec: Map<String, Value>,
    /// Whether this is a light property, whose enum types are named
    /// `Light...Type`.
    pub(crate) light: bool,
}

impl Property {
    pub(crate) fn kind(&self) -> &str {
        self.spec.get("type").and_then(Value::as_str).unwrap_or_else(|| panic!("{}: no type", self.name))
    }

    /// The element type of an array.
    pub(crate) fn value(&self) -> Option<&str> {
        self.spec.get("value").and_then(Value::as_str)
    }

    /// The length of a fixed-length array.
    pub(crate) fn length(&self) -> Option<usize> {
        self.spec.get("length").and_then(Value::as_u64).map(|n| n as usize)
    }

    /// How the property is evaluated: `data-driven`, `cross-faded`, ....
    pub(crate) fn property_type(&self) -> Option<&str> {
        self.spec.get("property-type").and_then(Value::as_str)
    }

    /// Whether the spec sets the boolean `key` true.
    #[must_use]
    pub(crate) fn flag(&self, key: &str) -> bool {
        self.spec.get(key).and_then(Value::as_bool) == Some(true)
    }

    /// Whether `expression.interpolated` is true in the spec.
    #[must_use]
    pub(crate) fn interpolated(&self) -> bool {
        self.spec.get("expression").and_then(|e| e.get("interpolated")).and_then(Value::as_bool) == Some(true)
    }

    /// The spec's default, if it has one.
    #[must_use]
    pub(crate) fn default(&self) -> Option<&Value> {
        self.spec.get("default")
    }

    #[must_use]
    pub(crate) fn period(&self) -> Option<&Value> {
        self.spec.get("period")
    }

    /// Whether the property's expressions may read `parameter`, one of the
    /// spec's `expression.parameters`.
    #[must_use]
    pub(crate) fn expression_parameter(&self, parameter: &str) -> bool {
        self.spec
            .get("expression")
            .and_then(|expression| expression.get("parameters"))
            .and_then(Value::as_array)
            .is_some_and(|parameters| parameters.iter().any(|p| p == parameter))
    }

    pub(crate) fn units(&self) -> Option<&str> {
        self.spec.get("units").and_then(Value::as_str)
    }
}

/// Whether a property is a paint or a layout property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Paint,
    Layout,
}

impl Scope {
    /// `paint` or `layout`, as `#[property_set(..)]` and `PropertyInfo` spell
    /// it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Scope::Paint => "paint",
            Scope::Layout => "layout",
        }
    }

    /// The stage that a set of the scope's properties defaults to.
    pub(crate) fn home_stage(self) -> &'static str {
        match self {
            Scope::Paint => "Transitionable",
            Scope::Layout => "Unevaluated",
        }
    }
}

/// A layer type's properties.
#[derive(Clone, Debug)]
pub(crate) struct LayerSpec {
    pub(crate) kind: String,
    /// Layout properties without `visibility`, sorted.
    pub(crate) layout_properties: Vec<Property>,
    /// Paint properties, sorted.
    pub(crate) paint_properties: Vec<Property>,
}

/// Parses the style spec and applies the generator's changes to it: removes
/// the properties the renderer doesn't support, and adds the internal
/// `symbol-screen-space` property.
pub(crate) fn load(text: &str) -> Result<Value, String> {
    let mut spec: Value = serde_json::from_str(text).map_err(|e| format!("v8.json: {e}"))?;

    // internal use
    spec["layout_symbol"]["symbol-screen-space"] = json!({
        "type": "boolean",
        "default": false,
        "property-type": "data-constant",
        "doc": "Internal use only"
    });

    Ok(spec)
}

/// Sorts properties by name, so that their order doesn't depend on the
/// spec's.
fn sort_by_name(properties: &mut [Property]) {
    properties.sort_by(|a, b| a.name.cmp(&b.name));
}

/// The properties under `key`, in the spec's order.
fn spec_properties(spec: &Value, key: &str, skip_visibility: bool) -> Result<Vec<Property>, String> {
    let object = spec[key].as_object().ok_or_else(|| format!("spec has no {key}"))?;
    let mut result = Vec::new();
    for (name, value) in object {
        if skip_visibility && name == "visibility" {
            continue;
        }
        let spec = value.as_object().ok_or_else(|| format!("{key}.{name} is not an object"))?.clone();
        result.push(Property { name: name.clone(), spec, light: false });
    }
    Ok(result)
}

fn properties_of(spec: &Value, key: &str, skip_visibility: bool) -> Result<Vec<Property>, String> {
    let mut result = spec_properties(spec, key, skip_visibility)?;
    sort_by_name(&mut result);
    Ok(result)
}

/// Each layer type's properties, in the spec's order of layer types.
pub(crate) fn layers(spec: &Value) -> Result<Vec<LayerSpec>, String> {
    let types = spec["layer"]["type"]["values"].as_object().ok_or("spec has no layer.type.values")?;
    let mut result = Vec::new();
    for kind in types.keys() {
        result.push(LayerSpec {
            kind: kind.clone(),
            layout_properties: properties_of(spec, &format!("layout_{kind}"), true)?,
            paint_properties: properties_of(spec, &format!("paint_{kind}"), false)?,
        });
    }
    Ok(result)
}

/// The light's properties, in the spec's order.
pub(crate) fn light_properties(spec: &Value) -> Result<Vec<Property>, String> {
    let mut result = spec_properties(spec, "light", false)?;
    for p in &mut result {
        p.light = true;
    }
    Ok(result)
}

/// The sky's properties, in the spec's order.
pub(crate) fn sky_properties(spec: &Value) -> Result<Vec<Property>, String> {
    spec_properties(spec, "sky", false)
}
