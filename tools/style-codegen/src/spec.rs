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
    pub(crate) fn type_(&self) -> &str {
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

    /// The spec's default, if it has one.
    #[must_use]
    pub(crate) fn default(&self) -> Option<&Value> {
        self.spec.get("default")
    }

    #[must_use]
    pub(crate) fn period(&self) -> Option<&Value> {
        self.spec.get("period")
    }

    pub(crate) fn units(&self) -> Option<&str> {
        self.spec.get("units").and_then(Value::as_str)
    }
}

/// A layer type's properties.
#[derive(Clone, Debug)]
pub(crate) struct LayerSpec {
    pub(crate) type_: String,
    /// Layout properties without `visibility`, sorted.
    pub(crate) layout_properties: Vec<Property>,
    /// Paint properties, sorted.
    pub(crate) paint_properties: Vec<Property>,
}

/// Parses the style spec and applies the generator's changes to it: narrows
/// the properties the renderer supports only in part, and adds the internal
/// `symbol-screen-space` property.
pub(crate) fn load(text: &str) -> Result<Value, String> {
    let mut spec: Value = serde_json::from_str(text).map_err(|e| format!("v8.json: {e}"))?;

    // Fills don't round their corners.
    remove(&mut spec, &["paint_fill"], "fill-rounded-corner-distance")?;

    // Symbol layout and drawing take one icon rotation alignment per layer.
    zoom_only(&mut spec, "layout_symbol", "icon-rotation-alignment", "data-constant")?;

    // internal use
    spec["layout_symbol"]["symbol-screen-space"] = json!({
        "type": "boolean",
        "default": false,
        "property-type": "data-constant",
        "doc": "Internal use only"
    });

    Ok(spec)
}

/// Removes the property `key` under `path`.
fn remove(spec: &mut Value, path: &[&str], key: &str) -> Result<(), String> {
    let mut node = &mut *spec;
    for p in path {
        node = node.get_mut(*p).ok_or_else(|| format!("spec has no {}", path.join(".")))?;
    }
    let object = node.as_object_mut().ok_or_else(|| format!("{} is not an object", path.join(".")))?;
    object.shift_remove(key).map(|_| ()).ok_or_else(|| format!("spec has no {}.{key}", path.join(".")))
}

/// Makes a data-driven property follow zoom (and global state) only, as
/// `property_type`.
fn zoom_only(spec: &mut Value, group: &str, property: &str, property_type: &str) -> Result<(), String> {
    let entry = spec
        .get_mut(group)
        .and_then(|g| g.get_mut(property))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("spec has no {group}.{property}"))?;
    entry.insert("property-type".to_owned(), json!(property_type));
    let parameters = entry
        .get_mut("expression")
        .and_then(|e| e.get_mut("parameters"))
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{group}.{property} has no expression parameters"))?;
    parameters.retain(|p| p != "feature" && p != "feature-state");
    Ok(())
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
    for type_ in types.keys() {
        result.push(LayerSpec {
            type_: type_.clone(),
            layout_properties: properties_of(spec, &format!("layout_{type_}"), true)?,
            paint_properties: properties_of(spec, &format!("paint_{type_}"), false)?,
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
