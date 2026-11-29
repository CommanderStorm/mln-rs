// The runner reads JSON with serde_json, with `preserve_order`, so objects
// keep document order. serde_json keeps the last of duplicate object
// members, so the ignore files are read member by member
// (`read_json_object_members`).

use std::fmt::{self, Write};
use std::str::FromStr;
use std::sync::LazyLock;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use mln_style::error::ParseEnumError;
use mln_style::feature::Value;
use mln_style::geo::LatLng;
use mln_style::size::Size;
use regex::Regex;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};

use crate::file_source::ProxyFileSource;
use crate::filesystem;
use crate::metadata::{
    FileSizeProbe, GfxProbe, GfxProbeMemory, MapMode, MemoryProbe, NetworkProbe, TerrainSkirtLength, TestMetadata,
    TestMetrics, TestPaths, TestStatistics,
};
use crate::runner::{CameraOptions, MapError, TestContext, TestMap, TestOperation, TestOperations};

pub(crate) type ErrorMessage = String;

static NULL: serde_json::Value = serde_json::Value::Null;

const RESULTS_STYLE: &str = r#"
<meta charset="UTF-8">
<style>
    body { font: 18px/1.2 -apple-system, BlinkMacSystemFont, "Helvetica Neue", Helvetica, Arial, sans-serif; padding: 10px; }
    h1 { font-size: 32px; margin-bottom: 0; }
    button { vertical-align: middle; }
    h2 { font-size: 24px; font-weight: normal; margin: 10px 0 10px; line-height: 1; }
    img { margin: 0 10px 10px 0; border: 1px dotted #ccc; }
    .stats { margin-top: 10px; }
    .test { border-bottom: 1px dotted #bbb; padding-bottom: 5px; }
    .tests { border-top: 1px dotted #bbb; margin-top: 10px; }
    .diff { color: #777; }
    .test p, .test pre { margin: 0 0 10px; }
    .test pre { font-size: 14px; }
    .label { color: white; font-size: 18px; padding: 2px 6px 3px; border-radius: 3px; margin-right: 3px; vertical-align: bottom; display: inline-block; }
    .hide { display: none; }
</style>
"#;

const RESULTS_SCRIPT: &str = r"
<script>
document.addEventListener('mouseover', handleHover);
document.addEventListener('mouseout', handleHover);

function handleHover(e) {
    var el = e.target;
    if (el.tagName === 'IMG' && el.dataset.altSrc) {
        var tmp = el.src;
        el.src = el.dataset.altSrc;
        el.dataset.altSrc = tmp;
    }
}

document.getElementById('toggle-sequence').addEventListener('click', function (e) {
    document.getElementById('test-sequence').classList.toggle('hide');
});
</script>
";

const RESULTS_HEADER_BUTTON: &str = r"
    <button id='toggle-sequence'>Toggle test sequence</button>
</h1>
";

// A query's results are pretty-printed JSON, with a two-space indent. The
// text is only parsed back, written to actual.json and shown in the report.

/// `value` as a JSON value (object members sorted by key).
fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Uint(u) => serde_json::Value::from(*u),
        Value::Int(i) => serde_json::Value::from(*i),
        Value::Double(d) => serde_json::Number::from_f64(*d).map_or(serde_json::Value::Null, serde_json::Value::Number),
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Array(values) => serde_json::Value::Array(values.iter().map(value_to_json).collect()),
        Value::Object(map) => {
            serde_json::Value::Object(map.iter().map(|(k, v)| (k.clone(), value_to_json(v))).collect())
        }
    }
}

#[must_use]
pub(crate) fn to_json_value(value: &Value) -> String {
    serde_json::to_string_pretty(&value_to_json(value)).expect("JSON value serializes")
}

#[must_use]
pub(crate) fn to_json_features(features: &[mln_engine::tile::feature::Feature]) -> String {
    let mut array = Vec::with_capacity(features.len());
    for feature in features {
        // type, geometry, id, properties (the `geojson` crate's order), then
        // source, sourceLayer (when not empty) and state.
        let mut result = serde_json::Map::from(&geojson::Feature::from(&feature.to_geojson_feature()));
        result.insert("source".to_owned(), serde_json::Value::String(feature.source.clone()));
        if !feature.source_layer.is_empty() {
            result.insert("sourceLayer".to_owned(), serde_json::Value::String(feature.source_layer.clone()));
        }
        result.insert("state".to_owned(), value_to_json(&Value::Object(feature.state.clone())));
        array.push(serde_json::Value::Object(result));
    }
    serde_json::to_string_pretty(&serde_json::Value::Array(array)).expect("JSON value serializes")
}

pub(crate) fn read_json(json_path: &str) -> Result<serde_json::Value, ErrorMessage> {
    let bytes = std::fs::read(json_path).map_err(|_| format!("Unable to open file {json_path}"))?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// Reads the JSON document at `json_path`, keeping the text, for documents
/// the runner hands on unchanged (style.json).
pub(crate) fn read_json_with_text(json_path: &str) -> Result<(serde_json::Value, String), ErrorMessage> {
    let bytes = std::fs::read(json_path).map_err(|_| format!("Unable to open file {json_path}"))?;
    let value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    Ok((value, text))
}

/// The members of a JSON object in document order, duplicates kept.
struct ObjectMembers(Vec<(String, serde_json::Value)>);

impl<'de> Deserialize<'de> for ObjectMembers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MembersVisitor;
        impl<'de> Visitor<'de> for MembersVisitor {
            type Value = ObjectMembers;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ObjectMembers, A::Error> {
                let mut members = Vec::new();
                while let Some(entry) = map.next_entry::<String, serde_json::Value>()? {
                    members.push(entry);
                }
                Ok(ObjectMembers(members))
            }
        }
        deserializer.deserialize_map(MembersVisitor)
    }
}

/// Reads the JSON document at `json_path`, whose top level is an object, as
/// its members in document order.
pub(crate) fn read_json_object_members(json_path: &str) -> Result<Vec<(String, serde_json::Value)>, ErrorMessage> {
    let bytes = std::fs::read(json_path).map_err(|_| format!("Unable to open file {json_path}"))?;
    serde_json::from_slice::<ObjectMembers>(&bytes).map(|members| members.0).map_err(|e| e.to_string())
}

/// `value` as compact JSON.
#[must_use]
pub(crate) fn serialize_json_value(value: &serde_json::Value) -> String {
    serde_json::to_string(value).expect("serde_json::Value serializes")
}

fn read_expected_entries(regex: &Regex, base: &str) -> Vec<String> {
    let mut expected_entries = Vec::new();
    // An unreadable directory has no entries: callers only pass existing
    // directories.
    let Ok(entries) = filesystem::directory_entries(base) else {
        return expected_entries;
    };
    for path in entries {
        if filesystem::is_regular_file(&path) && regex.is_match(&path) {
            expected_entries.push(path);
        }
    }
    expected_entries
}

// Each matches a whole path.
static EXPECTED_IMAGE_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:.*[/\\]expected.*.png)$").unwrap());
static EXPECTED_METRIC_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:.*[/\\]metrics.json)$").unwrap());
static EXPECTED_JSON_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:.*[/\\]expected.*.json)$").unwrap());

#[must_use]
pub(crate) fn read_expected_image_entries(base: &str) -> Vec<String> {
    read_expected_entries(&EXPECTED_IMAGE_REGEX, base)
}

#[must_use]
pub(crate) fn read_expected_metric_entries(base: &str) -> Vec<String> {
    read_expected_entries(&EXPECTED_METRIC_REGEX, base)
}

#[must_use]
pub(crate) fn read_expected_json_entries(base: &str) -> Vec<String> {
    read_expected_entries(&EXPECTED_JSON_REGEX, base)
}

// Getters of a value of a known type. A value of another type is an error,
// as is the null that `index` and `member` read for an absent element or
// member.
fn type_error(expected: &str, v: &serde_json::Value) -> String {
    format!("expected {expected}, not {v}")
}
fn to_u64(v: &serde_json::Value) -> Result<u64, String> {
    v.as_u64().ok_or_else(|| type_error("a non-negative integer", v))
}
fn to_u32(v: &serde_json::Value) -> Result<u32, String> {
    v.as_u64().and_then(|u| u32::try_from(u).ok()).ok_or_else(|| type_error("a 32-bit unsigned integer", v))
}
fn to_i32(v: &serde_json::Value) -> Result<i32, String> {
    v.as_i64().and_then(|i| i32::try_from(i).ok()).ok_or_else(|| type_error("a 32-bit integer", v))
}
fn to_f64(v: &serde_json::Value) -> Result<f64, String> {
    v.as_f64().ok_or_else(|| type_error("a number", v))
}
fn to_f32(v: &serde_json::Value) -> Result<f32, String> {
    to_f64(v).map(|d| d as f32)
}
fn to_str(v: &serde_json::Value) -> Result<&str, String> {
    v.as_str().ok_or_else(|| type_error("a string", v))
}
fn to_bool(v: &serde_json::Value) -> Result<bool, String> {
    v.as_bool().ok_or_else(|| type_error("a boolean", v))
}
fn to_array(v: &serde_json::Value) -> Result<&[serde_json::Value], String> {
    v.as_array().map(Vec::as_slice).ok_or_else(|| type_error("an array", v))
}
fn index(v: &serde_json::Value, i: usize) -> &serde_json::Value {
    v.get(i).unwrap_or(&NULL)
}

/// The metrics of the `metrics.json` at `path`, or why it can't be read,
/// such as a probe of the wrong shape.
pub(crate) fn read_expected_metrics(path: &str) -> Result<TestMetrics, ErrorMessage> {
    // Reads each probe of `key` with `read`; an absent key has none.
    fn probes(
        document: &serde_json::Value,
        key: &str,
        mut read: impl FnMut(&serde_json::Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(value) = document.get(key) else {
            return Ok(());
        };
        for probe_value in to_array(value).map_err(|e| format!("{key}: {e}"))? {
            read(probe_value).map_err(|e| format!("{key} probe {probe_value}: {e}"))?;
        }
        Ok(())
    }

    let mut result = TestMetrics::default();
    let document = read_json(path)?;

    probes(&document, "file-size", |probe_value| {
        let mark = to_str(index(probe_value, 0))?.to_string();
        let file_path = to_str(index(probe_value, 1))?.to_string();
        let size = to_u64(index(probe_value, 2))?;
        result.file_size.entry(mark).or_insert(FileSizeProbe::new(file_path, size, 0.0));
        Ok(())
    })?;

    probes(&document, "memory", |probe_value| {
        let mark = to_str(index(probe_value, 0))?.to_string();
        let probe = MemoryProbe::new(to_u64(index(probe_value, 1))? as usize, to_u64(index(probe_value, 2))? as usize);
        result.memory.entry(mark).or_insert(probe);
        Ok(())
    })?;

    probes(&document, "network", |probe_value| {
        let mark = to_str(index(probe_value, 0))?.to_string();
        let probe = NetworkProbe::new(to_u64(index(probe_value, 1))? as usize, to_u64(index(probe_value, 2))? as usize);
        result.network.entry(mark).or_insert(probe);
        Ok(())
    })?;

    probes(&document, "fps", |probe_value| {
        let mark = to_str(index(probe_value, 0))?.to_string();
        let probe = crate::metadata::FpsProbe {
            average: to_f32(index(probe_value, 1))?,
            min_one_pc: to_f32(index(probe_value, 2))?,
            tolerance: to_f32(index(probe_value, 3))?,
        };
        result.fps.entry(mark).or_insert(probe);
        Ok(())
    })?;

    probes(&document, "gfx", |probe_value| {
        let mark = to_str(index(probe_value, 0))?.to_string();
        let memory = |i: usize| -> Result<GfxProbeMemory, String> {
            Ok(GfxProbeMemory {
                allocated: to_i32(index(index(probe_value, i), 0))?,
                peak: to_i32(index(index(probe_value, i), 1))?,
            })
        };
        let probe = GfxProbe {
            num_draw_calls: to_i32(index(probe_value, 1))?,
            num_textures: to_i32(index(probe_value, 2))?,
            num_buffers: to_i32(index(probe_value, 3))?,
            num_frame_buffers: to_i32(index(probe_value, 4))?,
            mem_textures: memory(5)?,
            mem_index_buffers: memory(6)?,
            mem_vertex_buffers: memory(7)?,
        };
        result.gfx.entry(mark).or_insert(probe);
        Ok(())
    })?;

    Ok(result)
}

/// The metadata of the test whose style is at `paths.style_path`. A
/// `metadata.test` member of the wrong type, or with a value the runner
/// doesn't know, errors the test.
#[must_use]
pub(crate) fn parse_test_metadata(paths: &TestPaths) -> TestMetadata {
    let mut metadata = TestMetadata { paths: paths.clone(), ..TestMetadata::default() };

    let Ok((document, text)) = read_json_with_text(&paths.style_path) else {
        metadata.error_message = format!("Unable to parse: {}", metadata.paths.style_path);
        return metadata;
    };
    metadata.document = document;
    metadata.document_json = text;

    let Some(metadata_value) = metadata.document.get("metadata") else {
        tracing::warn!(target: "render_test::parse_style", path = %paths.style_path, "Style has no 'metadata'");
        return metadata;
    };

    let Some(test_value) = metadata_value.get("test").cloned() else {
        tracing::warn!(target: "render_test::parse_style", path = %paths.style_path, "Style has no 'metadata.test'");
        return metadata;
    };

    if let Err(message) = parse_test_value(&test_value, &mut metadata) {
        metadata.error_message = format!("Invalid metadata.test: {message}");
        metadata.render_errored += 1;
    }
    metadata
}

/// Reads `metadata.test` into `metadata`.
fn parse_test_value(test_value: &serde_json::Value, metadata: &mut TestMetadata) -> Result<(), String> {
    // The member `key` read by `get`, or `None` if it is absent.
    fn field<'a, T>(
        test_value: &'a serde_json::Value,
        key: &str,
        get: impl FnOnce(&'a serde_json::Value) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        test_value.get(key).map(|v| get(v).map_err(|e| format!("{key}: {e}"))).transpose()
    }
    fn point(v: &serde_json::Value) -> Result<(f64, f64), String> {
        Ok((to_f64(index(v, 0))?, to_f64(index(v, 1))?))
    }

    if let Some(map_mode) = field(test_value, "mapMode", to_str)? {
        metadata.outputs_image = true;
        match map_mode {
            "tile" => {
                metadata.map_mode = MapMode::Tile;
                // In the tile mode, map is showing exactly one tile.
                let tile_size = mln_style::constants::TILE_SIZE as u32;
                metadata.size = Size::new(tile_size, tile_size);
            }
            "continuous" => {
                metadata.map_mode = MapMode::Continuous;
                metadata.outputs_image = false;
            }
            "static" => metadata.map_mode = MapMode::Static,
            _ => return Err(format!("mapMode: unknown map mode {map_mode}")),
        }
    }

    if let Some(width) = field(test_value, "width", to_u32)? {
        if metadata.map_mode == MapMode::Tile {
            tracing::warn!(target: "render_test::parse_style", "The 'width' metadata field is ignored in tile map mode");
        } else {
            metadata.size.width = width;
        }
    }

    if let Some(height) = field(test_value, "height", to_u32)? {
        if metadata.map_mode == MapMode::Tile {
            tracing::warn!(target: "render_test::parse_style", "The 'height' metadata field is ignored in tile map mode");
        } else {
            metadata.size.height = height;
        }
    }

    if let Some(max_pitch) = field(test_value, "maxPitch", to_f32)? {
        metadata.max_pitch = Some(max_pitch);
    }

    if let Some(pixel_ratio) = field(test_value, "pixelRatio", to_f32)? {
        metadata.pixel_ratio = pixel_ratio;
    }

    if let Some(allowed) = field(test_value, "allowed", to_f64)? {
        metadata.allowed = allowed;
    }

    if let Some(threshold) = field(test_value, "threshold", to_f64)? {
        metadata.threshold = threshold;
    }

    if let Some(description) = field(test_value, "description", to_str)? {
        metadata.description = description.to_string();
    }

    // The test's operations are parsed when it runs (`parse_test_operations`).

    if let Some(cross_source_collisions) = field(test_value, "crossSourceCollisions", to_bool)? {
        metadata.cross_source_collisions = cross_source_collisions;
    }

    if let Some(length) = field(test_value, "terrainSkirtLength", to_str)? {
        metadata.terrain_skirt_length = match length {
            "auto" => TerrainSkirtLength::Auto,
            "none" => TerrainSkirtLength::None,
            _ => return Err(format!("terrainSkirtLength: unknown terrain skirt length {length}")),
        };
    }

    if let Some(axonometric) = field(test_value, "axonometric", to_bool)? {
        metadata.axonometric = axonometric;
    }

    if let Some((x_skew, y_skew)) = field(test_value, "skew", point)? {
        metadata.x_skew = x_skew;
        metadata.y_skew = y_skew;
    }

    // A point, [x, y], or a box, [[x, y], [x, y]].
    let query_geometry = field(test_value, "queryGeometry", |geometry| {
        if index(geometry, 0).is_array() {
            Ok((None, Some((point(index(geometry, 0))?, point(index(geometry, 1))?))))
        } else {
            Ok((Some(point(geometry)?), None))
        }
    })?;
    if let Some((query_point, query_box)) = query_geometry {
        if let Some((x, y)) = query_point {
            metadata.query_geometry.x = x;
            metadata.query_geometry.y = y;
        }
        if let Some(((min_x, min_y), (max_x, max_y))) = query_box {
            metadata.query_geometry_box.min.x = min_x;
            metadata.query_geometry_box.min.y = min_y;
            metadata.query_geometry_box.max.x = max_x;
            metadata.query_geometry_box.max.y = max_y;
        }
        metadata.render_test = false;
    }

    if let Some(ignore_probing) = field(test_value, "ignoreProbing", to_bool)? {
        metadata.ignore_probing = ignore_probing;
    }

    if let Some(query_options) = test_value.get("queryOptions") {
        let layers = field(query_options, "layers", |layers| {
            to_array(layers)?.iter().map(|layer| to_str(layer).map(str::to_string)).collect()
        })
        .map_err(|e| format!("queryOptions.{e}"))?;
        if layers.is_some() {
            metadata.query_options.layer_ids = layers;
        }

        if let Some(filter) = query_options.get("filter") {
            metadata.query_options.filter = Some(filter.clone());
        }
    }

    // TODO: fadeDuration
    // TODO: addFakeCanvas

    Ok(())
}

/// The map's tile level-of-detail mode, by the names the setTileLodMode
/// operation gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileLodMode {
    Default,
    Distance,
}

impl FromStr for TileLodMode {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "default" => Ok(TileLodMode::Default),
            "distance" => Ok(TileLodMode::Distance),
            _ => Err(ParseEnumError),
        }
    }
}

pub(crate) mod test_operation_names {
    pub(crate) const WAIT_OP: &str = "wait";
    pub(crate) const IDLE_OP: &str = "idle";
    pub(crate) const SLEEP_OP: &str = "sleep";
    pub(crate) const ADD_IMAGE_OP: &str = "addImage";
    pub(crate) const UPDATE_IMAGE_OP: &str = "updateImage";
    pub(crate) const REMOVE_IMAGE_OP: &str = "removeImage";
    pub(crate) const SET_STYLE_OP: &str = "setStyle";
    pub(crate) const SET_CENTER_OP: &str = "setCenter";
    pub(crate) const SET_ZOOM_OP: &str = "setZoom";
    pub(crate) const SET_BEARING_OP: &str = "setBearing";
    pub(crate) const SET_PITCH_OP: &str = "setPitch";
    pub(crate) const SET_ROLL_OP: &str = "setRoll";
    pub(crate) const SET_CENTER_ALTITUDE_OP: &str = "setCenterElevation";
    pub(crate) const SET_FILTER_OP: &str = "setFilter";
    pub(crate) const SET_LAYER_ZOOM_RANGE_OP: &str = "setLayerZoomRange";
    pub(crate) const SET_LIGHT_OP: &str = "setLight";
    pub(crate) const SET_TERRAIN_OP: &str = "setTerrain";
    pub(crate) const SET_CENTER_CLAMPED_TO_GROUND_OP: &str = "setCenterClampedToGround";
    pub(crate) const ADD_LAYER_OP: &str = "addLayer";
    pub(crate) const REMOVE_LAYER_OP: &str = "removeLayer";
    pub(crate) const ADD_SOURCE_OP: &str = "addSource";
    pub(crate) const REMOVE_SOURCE_OP: &str = "removeSource";
    pub(crate) const SET_PAINT_PROPERTY_OP: &str = "setPaintProperty";
    pub(crate) const SET_LAYOUT_PROPERTY_OP: &str = "setLayoutProperty";
    pub(crate) const SET_GLOBAL_STATE_PROPERTY_OP: &str = "setGlobalStateProperty";
    pub(crate) const FILE_SIZE_PROBE_OP: &str = "probeFileSize";
    pub(crate) const MEMORY_PROBE_OP: &str = "probeMemory";
    pub(crate) const MEMORY_PROBE_START_OP: &str = "probeMemoryStart";
    pub(crate) const MEMORY_PROBE_END_OP: &str = "probeMemoryEnd";
    pub(crate) const NETWORK_PROBE_OP: &str = "probeNetwork";
    pub(crate) const NETWORK_PROBE_START_OP: &str = "probeNetworkStart";
    pub(crate) const NETWORK_PROBE_END_OP: &str = "probeNetworkEnd";
    pub(crate) const SET_FEATURE_STATE_OP: &str = "setFeatureState";
    pub(crate) const GET_FEATURE_STATE_OP: &str = "getFeatureState";
    pub(crate) const REMOVE_FEATURE_STATE_OP: &str = "removeFeatureState";
    pub(crate) const PAN_GESTURE_OP: &str = "panGesture";
    pub(crate) const GFX_PROBE_OP: &str = "probeGFX";
    pub(crate) const GFX_PROBE_START_OP: &str = "probeGFXStart";
    pub(crate) const GFX_PROBE_END_OP: &str = "probeGFXEnd";
    pub(crate) const SET_TILE_LOD_MIN_RADIUS_OP: &str = "setTileLodMinRadius";
    pub(crate) const SET_TILE_LOD_SCALE_OP: &str = "setTileLodScale";
    pub(crate) const SET_TILE_LOD_PITCH_THRESHOLD_OP: &str = "setTileLodPitchThreshold";
    pub(crate) const SET_TILE_LOD_ZOOM_SHIFT_OP: &str = "setTileLodZoomShift";
    pub(crate) const SET_TILE_LOD_MODE_OP: &str = "setTileLodMode";
}

use test_operation_names::{
    ADD_IMAGE_OP, ADD_LAYER_OP, ADD_SOURCE_OP, FILE_SIZE_PROBE_OP, GET_FEATURE_STATE_OP, GFX_PROBE_END_OP,
    GFX_PROBE_OP, GFX_PROBE_START_OP, IDLE_OP, MEMORY_PROBE_END_OP, MEMORY_PROBE_OP, MEMORY_PROBE_START_OP,
    NETWORK_PROBE_END_OP, NETWORK_PROBE_OP, NETWORK_PROBE_START_OP, PAN_GESTURE_OP, REMOVE_FEATURE_STATE_OP,
    REMOVE_IMAGE_OP, REMOVE_LAYER_OP, REMOVE_SOURCE_OP, SET_BEARING_OP, SET_CENTER_ALTITUDE_OP,
    SET_CENTER_CLAMPED_TO_GROUND_OP, SET_CENTER_OP, SET_FEATURE_STATE_OP, SET_FILTER_OP, SET_GLOBAL_STATE_PROPERTY_OP,
    SET_LAYER_ZOOM_RANGE_OP, SET_LAYOUT_PROPERTY_OP, SET_LIGHT_OP, SET_PAINT_PROPERTY_OP, SET_PITCH_OP, SET_ROLL_OP,
    SET_STYLE_OP, SET_TERRAIN_OP, SET_TILE_LOD_MIN_RADIUS_OP, SET_TILE_LOD_MODE_OP, SET_TILE_LOD_PITCH_THRESHOLD_OP,
    SET_TILE_LOD_SCALE_OP, SET_TILE_LOD_ZOOM_SHIFT_OP, SET_ZOOM_OP, SLEEP_OP, UPDATE_IMAGE_OP, WAIT_OP,
};

/// The state of the setFeatureState operation: an object, whose members
/// are the state's keys and values.
fn parse_feature_state(state: &serde_json::Value) -> Result<mln_style::feature::PropertyMap, String> {
    let members = state.as_object().ok_or_else(|| type_error("an object", state))?;
    Ok(members.iter().map(|(key, value)| (key.clone(), Value::from(value.clone()))).collect())
}

/// Operations the runner recognises but cannot run, each with what it
/// lacks. Each errors the test when it runs (`TestContext::fail_unsupported`),
/// so the test can't pass by skipping it; so do the `probeMemory` and
/// `probeGFX` manifest probes.
const UNSUPPORTED_OPERATIONS: [(&str, &str); 5] = [
    (MEMORY_PROBE_START_OP, "no allocation counting"),
    (MEMORY_PROBE_OP, "no allocation counting"),
    (MEMORY_PROBE_END_OP, "no allocation counting"),
    (PAN_GESTURE_OP, "no flyTo animation sampled at frame times"),
    (GFX_PROBE_OP, "no rendering stats from the frontend"),
];

/// The operation for `name` from [`UNSUPPORTED_OPERATIONS`]: it errors the
/// test, naming what the runner lacks.
pub(crate) fn unsupported_operation_entry(name: &str) -> TestOperation {
    let lacks = UNSUPPORTED_OPERATIONS.iter().find(|(operation, _)| *operation == name).map_or("", |(_, lacks)| lacks);
    let what = format!("{name} operation ({lacks})");
    Box::new(move |ctx: &mut TestContext<'_>| ctx.fail_unsupported(&what))
}

/// An operation that makes one `TestMap` call with `call` and errors
/// the test if it fails, naming the operation by `label`.
fn map_operation(label: String, call: impl Fn(&mut dyn TestMap) -> Result<(), MapError> + 'static) -> TestOperation {
    Box::new(move |ctx: &mut TestContext<'_>| match call(ctx.map_mut()) {
        Ok(()) => true,
        Err(error) => ctx.fail_operation(&label, error),
    })
}

/// The operations of the test's `metadata.test.operations`, in order, or
/// why one of them can't run: its name is unknown or its arguments are
/// invalid. A test whose operations fail to parse must error, as rendering
/// its starting state would test none of them.
pub(crate) fn parse_test_operations(metadata: &TestMetadata) -> Result<TestOperations, String> {
    let mut result: TestOperations = Vec::new();
    let Some(operations) = metadata.test_value().and_then(|t| t.get("operations")) else {
        return Ok(result);
    };
    let Some(operations_array) = operations.as_array() else {
        return Err(format!("Operations must be an array, not {operations}"));
    };
    for operation_array in operations_array {
        let name = to_str(index(operation_array, 0)).map_err(|e| format!("Invalid operation name: {e}"))?;
        match parse_operation(name, operation_array, metadata) {
            Ok(Some(operation)) => result.push(operation),
            Ok(None) => return Err(format!("Unsupported operation: {name}")),
            Err(e) => return Err(format!("Invalid {name} operation: {e}")),
        }
    }
    Ok(result)
}

/// The operation `operation_array`, whose name is `name`, or `None` if the
/// runner doesn't know the name.
fn parse_operation(
    name: &str,
    operation_array: &serde_json::Value,
    metadata: &TestMetadata,
) -> Result<Option<TestOperation>, String> {
    let arg = |i: usize| index(operation_array, i);
    let size = operation_array.as_array().map_or(0, Vec::len);
    // How a failure names the operation: with its first argument, such as
    // the layer it sets a property of, when that is a string.
    let label = match arg(1).as_str() {
        Some(first) => format!("{name} {first}"),
        None => name.to_string(),
    };

    let operation: TestOperation = if name == WAIT_OP || name == IDLE_OP {
        // wait; idle, GL JS's wait until the map is idle. A still image
        // renders once everything is loaded and placed, with no
        // transitions, so it is idle too.
        Box::new(|ctx: &mut TestContext<'_>| match ctx.map_mut().render() {
            Ok(_) => true,
            Err(e) => ctx.fail(format!("Rendering failed: {e}")),
        })
    } else if name == SLEEP_OP {
        // sleep
        let duration = if size >= 2 { Duration::from_millis(to_u64(arg(1))?) } else { Duration::from_secs(3) };
        map_operation(label, move |map| map.sleep(duration))
    } else if name == ADD_IMAGE_OP || name == UPDATE_IMAGE_OP {
        // addImage | updateImage
        let mut pixel_ratio = 1.0f32;
        let mut sdf = false;

        if size == 4 {
            let image_options = arg(3);
            if let Some(value) = image_options.get("pixelRatio") {
                pixel_ratio = to_f32(value)?;
            }
            if let Some(value) = image_options.get("sdf") {
                sdf = to_bool(value)?;
            }
        }

        let image_name: String = to_str(arg(1))?.chars().filter(|&c| c != '"').collect();
        let image_path = to_str(arg(2))?.to_string();
        Box::new(move |ctx: &mut TestContext<'_>| {
            match ctx.map_mut().add_image(&image_name, &image_path, pixel_ratio, sdf) {
                Ok(()) => true,
                Err(MapError::LoadFailed) => ctx.fail(format!("{label} failed: {image_path} didn't load")),
                Err(error) => ctx.fail_operation(&label, error),
            }
        })
    } else if name == REMOVE_IMAGE_OP {
        // removeImage
        let image_name = to_str(arg(1))?.to_string();
        map_operation(label, move |map| map.remove_image(&image_name))
    } else if name == SET_STYLE_OP {
        // setStyle: a URL or a style.
        if let Some(url) = arg(1).as_str() {
            let url = url.to_string();
            map_operation(label, move |map| map.load_style_url(&url))
        } else if arg(1).is_object() {
            let json = serialize_json_value(arg(1));
            map_operation(label, move |map| map.load_style_json(&json))
        } else {
            return Err(type_error("a URL or a style", arg(1)));
        }
    } else if name == SET_CENTER_OP {
        // setCenter
        let center_array = arg(1);
        let center =
            LatLng::new(to_f64(index(center_array, 1))?, to_f64(index(center_array, 0))?).map_err(|e| e.to_string())?;
        camera_operation(label, CameraOptions { center: Some(center), ..CameraOptions::default() })
    } else if name == SET_ZOOM_OP {
        // setZoom
        camera_operation(label, CameraOptions { zoom: Some(to_f64(arg(1))?), ..Default::default() })
    } else if name == SET_BEARING_OP {
        // setBearing
        camera_operation(label, CameraOptions { bearing: Some(to_f64(arg(1))?), ..Default::default() })
    } else if name == SET_PITCH_OP {
        // setPitch
        camera_operation(label, CameraOptions { pitch: Some(to_f64(arg(1))?), ..Default::default() })
    } else if name == SET_ROLL_OP {
        // setRoll
        camera_operation(label, CameraOptions { roll: Some(to_f64(arg(1))?), ..Default::default() })
    } else if name == SET_CENTER_ALTITUDE_OP {
        // setCenterAltitude
        camera_operation(label, CameraOptions { center_altitude: Some(to_f64(arg(1))?), ..Default::default() })
    } else if name == SET_CENTER_CLAMPED_TO_GROUND_OP {
        // setCenterClampedToGround
        let clamped = to_bool(arg(1))?;
        map_operation(label, move |map| map.set_center_clamped_to_ground(clamped))
    } else if name == SET_FILTER_OP {
        // setFilter: the TestMap converts the filter when the
        // operation runs.
        let layer_name = to_str(arg(1))?.to_string();
        let filter = arg(2).clone();
        map_operation(label, move |map| map.set_layer_filter(&layer_name, &filter))
    } else if name == SET_LAYER_ZOOM_RANGE_OP {
        // setLayerZoomRange
        let layer_name = to_str(arg(1))?.to_string();
        let min_zoom = to_f32(arg(2))?;
        let max_zoom = to_f32(arg(3))?;
        map_operation(label, move |map| map.set_layer_zoom_range(&layer_name, min_zoom, max_zoom))
    } else if name == SET_LIGHT_OP {
        // setLight: the light is converted when the operation runs.
        let json = serialize_json_value(arg(1));
        map_operation(label, move |map| map.set_light(&json))
    } else if name == SET_TERRAIN_OP {
        // setTerrain: no argument removes the terrain, as in GL JS.
        let json = if size >= 2 { serialize_json_value(arg(1)) } else { "null".to_string() };
        map_operation(label, move |map| map.set_terrain(&json))
    } else if name == ADD_LAYER_OP {
        // addLayer
        let json = serialize_json_value(arg(1));
        map_operation(label, move |map| map.add_layer(&json))
    } else if name == REMOVE_LAYER_OP {
        // removeLayer
        let layer_name = to_str(arg(1))?.to_string();
        map_operation(label, move |map| map.remove_layer(&layer_name))
    } else if name == ADD_SOURCE_OP {
        // addSource
        let source_name = to_str(arg(1))?.to_string();
        let json = serialize_json_value(arg(2));
        map_operation(label, move |map| map.add_source(&source_name, &json))
    } else if name == REMOVE_SOURCE_OP {
        // removeSource
        let source_name = to_str(arg(1))?.to_string();
        map_operation(label, move |map| map.remove_source(&source_name))
    } else if name == SET_LAYOUT_PROPERTY_OP || name == SET_PAINT_PROPERTY_OP {
        // set{Paint|Layout}Property
        let layer_name = to_str(arg(1))?.to_string();
        let property_name = to_str(arg(2))?.to_string();
        let value = arg(3).clone();
        map_operation(label, move |map| map.set_layer_property(&layer_name, &property_name, &value))
    } else if name == SET_GLOBAL_STATE_PROPERTY_OP {
        // setGlobalStateProperty
        let property_name = to_str(arg(1))?.to_string();
        let value = arg(2).clone();
        map_operation(label, move |map| map.set_global_state_property(&property_name, &value))
    } else if name == FILE_SIZE_PROBE_OP {
        // probeFileSize
        let mark = to_str(arg(1))?.to_string();
        let path = to_str(arg(2))?.to_string();
        let tolerance = to_f32(arg(3))?;

        let compressed = size == 5;

        let mut file_path = path.clone();
        if filesystem::is_relative(&file_path) {
            file_path = filesystem::join(metadata.paths.default_expectations(), &file_path);
        }
        Box::new(move |ctx: &mut TestContext<'_>| {
            let size = if compressed {
                std::fs::read(&file_path)
                    .map_err(|e| e.to_string())
                    .and_then(|raw| mln_engine::storage::compression::compress(&raw))
                    .map(|compressed| compressed.len() as u64)
            } else {
                std::fs::metadata(&file_path).map(|m| m.len()).map_err(|e| e.to_string())
            };
            let size = match size {
                Ok(size) => size,
                Err(e) => return ctx.fail(format!("{label} failed: {path}: {e}")),
            };

            ctx.metadata_mut().metrics.file_size.entry(mark.clone()).or_insert(FileSizeProbe::new(
                path.clone(),
                size,
                tolerance,
            ));
            true
        })
    } else if name == MEMORY_PROBE_START_OP || name == MEMORY_PROBE_OP || name == MEMORY_PROBE_END_OP {
        unsupported_operation_entry(name)
    } else if name == NETWORK_PROBE_START_OP {
        // probeNetworkStart
        Box::new(|_ctx: &mut TestContext<'_>| {
            ProxyFileSource::set_tracking_active(true);
            true
        })
    } else if name == NETWORK_PROBE_OP {
        // probeNetwork
        let mark = to_str(arg(1))?.to_string();
        Box::new(move |ctx: &mut TestContext<'_>| {
            ctx.metadata_mut()
                .metrics
                .network
                .entry(mark.clone())
                .or_insert(NetworkProbe::new(ProxyFileSource::request_count(), ProxyFileSource::transferred_size()));
            true
        })
    } else if name == NETWORK_PROBE_END_OP {
        // probeNetworkEnd
        Box::new(|_ctx: &mut TestContext<'_>| {
            ProxyFileSource::set_tracking_active(false);
            true
        })
    } else if name == SET_FEATURE_STATE_OP || name == GET_FEATURE_STATE_OP || name == REMOVE_FEATURE_STATE_OP {
        // The feature: its source, the source layer of a vector source, and
        // its id, which removeFeatureState may omit to select every feature
        // of the source.
        let feature_options = arg(1);
        let source_id = to_str(&feature_options["source"]).map_err(|e| format!("source: {e}"))?.to_string();
        let source_layer = match feature_options.get("sourceLayer") {
            Some(layer) => Some(to_str(layer).map_err(|e| format!("sourceLayer: {e}"))?.to_string()),
            None => None,
        };
        let feature_id = match feature_options.get("id") {
            Some(serde_json::Value::String(id)) => Some(id.clone()),
            Some(id) => Some(to_u64(id).map_err(|e| format!("id: {e}"))?.to_string()),
            None => None,
        };
        let required_id =
            || feature_id.clone().ok_or_else(|| "id: expected a string or a non-negative integer".to_string());
        if name == SET_FEATURE_STATE_OP {
            // setFeatureState
            let feature_id = required_id()?;
            let state = parse_feature_state(arg(2))?;
            map_operation(label, move |map| {
                map.set_feature_state(&source_id, source_layer.as_deref(), &feature_id, &state)
            })
        } else if name == GET_FEATURE_STATE_OP {
            // getFeatureState
            let feature_id = required_id()?;
            map_operation(label, move |map| map.get_feature_state(&source_id, source_layer.as_deref(), &feature_id))
        } else {
            // removeFeatureState
            let state_key = if size >= 3 { Some(to_str(arg(2))?.to_string()) } else { None };
            map_operation(label, move |map| {
                map.remove_feature_state(
                    &source_id,
                    source_layer.as_deref(),
                    feature_id.as_deref(),
                    state_key.as_deref(),
                )
            })
        }
    } else if name == PAN_GESTURE_OP {
        // benchmarkPanGesture
        if metadata.map_mode != MapMode::Continuous {
            return Err("the map mode must be continuous".to_string());
        }
        unsupported_operation_entry(name)
    } else if name == GFX_PROBE_START_OP {
        // probeGFXStart
        Box::new(|ctx: &mut TestContext<'_>| {
            ctx.gfx_probe_active = true;
            ctx.baseline_gfx_probe = ctx.active_gfx_probe;
            true
        })
    } else if name == GFX_PROBE_END_OP {
        // probeGFXEnd
        Box::new(|ctx: &mut TestContext<'_>| {
            debug_assert!(ctx.gfx_probe_active);
            ctx.gfx_probe_active = false;
            true
        })
    } else if name == GFX_PROBE_OP {
        unsupported_operation_entry(name)
    } else if name == SET_TILE_LOD_MIN_RADIUS_OP {
        // setTileLodMinRadius
        let min_radius = to_f64(arg(1))?;
        map_operation(label, move |map| map.set_tile_lod_min_radius(min_radius))
    } else if name == SET_TILE_LOD_SCALE_OP {
        // setTileLodScale
        let scale = to_f64(arg(1))?;
        map_operation(label, move |map| map.set_tile_lod_scale(scale))
    } else if name == SET_TILE_LOD_PITCH_THRESHOLD_OP {
        // setTileLodPitchThreshold
        let pitch_threshold = to_f64(arg(1))?;
        map_operation(label, move |map| map.set_tile_lod_pitch_threshold(pitch_threshold))
    } else if name == SET_TILE_LOD_ZOOM_SHIFT_OP {
        // setTileLodZoomShift
        let zoom_shift = to_f64(arg(1))?;
        map_operation(label, move |map| map.set_tile_lod_zoom_shift(zoom_shift))
    } else if name == SET_TILE_LOD_MODE_OP {
        // setTileLodMode
        let mode_name = to_str(arg(1))?;
        let mode = mode_name.parse::<TileLodMode>().map_err(|_| format!("unknown tile LOD mode {mode_name}"))?;
        map_operation(label, move |map| map.set_tile_lod_mode(mode))
    } else {
        return Ok(None);
    };
    Ok(Some(operation))
}

fn camera_operation(label: String, camera: CameraOptions) -> TestOperation {
    map_operation(label, move |map| map.jump_to(&camera))
}

fn to_string_u32(v: u32) -> String {
    v.to_string()
}

/// A test's entry in the report, with its images or its error message.
#[must_use]
pub(crate) fn create_result_item(metadata: &TestMetadata) -> String {
    let mut html = String::new();
    let _ = writeln!(html, "<div class=\"test {}\">", metadata.status);
    let _ = write!(
        html,
        r#"<h2><span class="label" style="background: {}">{}</span> {}</h2>"#,
        metadata.color, metadata.status, metadata.id
    );
    html.push('\n');

    if metadata.render_errored == 0 {
        if metadata.outputs_image {
            let width = to_string_u32(metadata.size.width);
            let height = to_string_u32(metadata.size.height);
            if metadata.render_test {
                let _ = write!(html, "<img width={width}");
                let _ = write!(html, " height={height}");
                let _ = write!(html, " src=\"data:image/png;base64,{}\"", BASE64_STANDARD.encode(&metadata.actual));
                let _ = writeln!(
                    html,
                    " data-alt-src=\"data:image/png;base64,{}\">",
                    BASE64_STANDARD.encode(&metadata.expected)
                );

                let _ = write!(html, "<img width={width}");
                let _ = write!(html, " height={height}");
                let _ = writeln!(html, " src=\"data:image/png;base64,{}\">", BASE64_STANDARD.encode(&metadata.diff));
            } else {
                let _ = write!(html, "<img width={width}");
                let _ = write!(html, " height={height}");
                let _ = writeln!(html, " src=\"data:image/png;base64,{}\">", BASE64_STANDARD.encode(&metadata.actual));
            }
        }
    } else {
        let _ = writeln!(html, "<p style=\"color: red\"><strong>Error:</strong> {}</p>", metadata.error_message);
    }

    if metadata.metrics_failed != 0 || metadata.metrics_errored != 0 {
        let _ = writeln!(
            html,
            "<p style=\"color: red\"><strong>Error:</strong> {}</p>",
            metadata.error_message.replace('\n', "<br>")
        );
    }

    if metadata.difference != 0.0 {
        if metadata.render_test {
            let _ = writeln!(
                html,
                "<p class=\"diff\"><strong>Diff:</strong> {}</p>",
                mln_style::string::to_string_double(metadata.difference)
            );
        } else {
            let _ = writeln!(
                html,
                "<p class=\"diff\"><strong>Diff:</strong> {}</p>",
                String::from_utf8_lossy(&metadata.diff)
            );
        }
    }
    html.push_str("</div>\n");

    html
}

/// The HTML report of a run, with entries for the failed and errored tests
/// only.
#[must_use]
pub(crate) fn create_result_page(
    stats: &TestStatistics,
    metadatas: &[TestMetadata],
    shuffle: bool,
    seed: u32,
) -> String {
    let failed_or_errored = |metadata: &&TestMetadata| metadata.status == "failed" || metadata.status == "errored";
    let unsuccessful = stats.errored_tests + stats.failed_tests;
    let mut results_page = String::new();

    // Style
    results_page.push_str(RESULTS_STYLE);

    // Header
    if unsuccessful != 0 {
        results_page.push_str(r#"<h1 style="color: red;">"#);
        let _ = write!(results_page, "{unsuccessful} tests failed.");
    } else {
        results_page.push_str(r#"<h1 style="color: green;">"#);
        results_page.push_str("All tests passed!");
    }
    results_page.push_str(RESULTS_HEADER_BUTTON);

    // stats
    results_page.push_str(r#"<p class="stats">"#);
    if stats.ignore_failed_tests != 0 {
        let _ = write!(results_page, "{} ignored failed, ", stats.ignore_failed_tests);
    }
    if stats.ignore_passed_tests != 0 {
        let _ = write!(results_page, "{} ignored passed, ", stats.ignore_passed_tests);
    }
    if stats.errored_tests != 0 {
        let _ = write!(results_page, "{} errored, ", stats.errored_tests);
    }
    if stats.failed_tests != 0 {
        let _ = write!(results_page, "{} failed, ", stats.failed_tests);
    }
    let _ = writeln!(results_page, "{} passed.", stats.passed_tests);
    results_page.push_str("</p>\n");

    // Test sequence
    {
        results_page.push_str("<div id='test-sequence' class='hide'>\n");

        // Failed tests
        if unsuccessful != 0 {
            results_page.push_str("<p><strong>Failed tests:</strong>");
            for metadata in metadatas.iter().filter(failed_or_errored) {
                let _ = write!(results_page, "{} ", metadata.id);
            }
            results_page.push_str("</p>\n");
        }

        // Test sequence
        results_page.push_str("<p><strong>Test sequence:</strong>");
        for metadata in metadatas {
            let _ = write!(results_page, "{} ", metadata.id);
        }
        results_page.push_str("</p>\n");

        // Shuffle
        if shuffle {
            let _ = writeln!(results_page, "<p><strong>Shuffle seed</strong>: {seed}</p>");
        }

        results_page.push_str("</div>\n");
    }

    // Script
    results_page.push_str(RESULTS_SCRIPT);

    // Tests
    results_page.push_str("<div class=\"tests\">\n");
    for metadata in metadatas.iter().filter(failed_or_errored) {
        results_page.push_str(&create_result_item(metadata));
    }
    results_page.push_str("</div>\n");

    results_page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_state_is_its_json() {
        let state = parse_feature_state(&serde_json::json!({
            "hover": null,
            "flags": [true, 1, "a", [2]],
            "nested": {"inner": {"deep": -1}, "other": 0.5},
            "empty": {},
        }))
        .unwrap();
        let object =
            |members: Vec<(&str, Value)>| Value::Object(members.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let expected: mln_style::feature::PropertyMap = [
            ("hover", Value::Null),
            (
                "flags",
                Value::Array(vec![
                    Value::Bool(true),
                    Value::Uint(1),
                    Value::String("a".to_string()),
                    Value::Array(vec![Value::Uint(2)]),
                ]),
            ),
            ("nested", object(vec![("inner", object(vec![("deep", Value::Int(-1))])), ("other", Value::Double(0.5))])),
            ("empty", object(vec![])),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(state, expected);
        assert!(parse_feature_state(&serde_json::json!([1])).is_err());
    }
}
