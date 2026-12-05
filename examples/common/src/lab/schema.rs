//! Serializable UI schema shared between the Rust showcase state machine and
//! the web (React/Radix) and desktop (`egui`) hosts.

use std::fmt::Write as _;

use geo_types::Geometry;
use mln_engine::geo::ScreenCoordinate;
use mln_engine::tile::feature::Feature;
use mln_style::feature::{Identifier, Value};
use mln_style::geo::LatLng;
use serde::{Deserialize, Serialize};

/// Live camera state mirrored from the host so camera sliders and scale stats
/// stay synchronized with user drags, tilts, and zooms.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveCamera {
    pub latitude: f64,
    pub longitude: f64,
    pub zoom: f64,
    pub pitch: f64,
    pub bearing: f64,
    pub roll: f64,
    pub fov: f64,
}

impl Default for LiveCamera {
    fn default() -> Self {
        Self { latitude: 0.0, longitude: 0.0, zoom: 2.0, pitch: 0.0, bearing: 0.0, roll: 0.0, fov: 36.87 }
    }
}

/// Host-owned state mirrored into [`super::Lab`] so controls stay in sync with
/// user gestures and host toggles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostState {
    pub free_bearing: bool,
    pub camera: LiveCamera,
}

/// Static metadata describing one showcase.
#[derive(Clone, Copy, Debug)]
pub struct ProbeMeta {
    pub id: &'static str,
    pub title: &'static str,
    /// Lucide icon name (e.g. `"clock"`, `"sparkles"`, `"compass"`).
    pub icon: &'static str,
    /// Plain-English one-line description (<= 70 characters, zero jargon).
    pub description: &'static str,
    /// When true, tapping the map forwards [`TapEvent`] to this showcase even
    /// if global Tap inspect is off.
    pub needs_tap: bool,
    /// When true, this showcase loads its own standalone style JSON and leaves
    /// the user's catalog style untouched until deactivation.
    pub owns_style: bool,
}

/// One option inside a segmented pill bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentOption {
    pub value: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl SegmentOption {
    #[must_use]
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self { value: value.into(), label: label.into(), icon: None }
    }

    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }
}

/// Visual layout for a segmented control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SegmentStyle {
    #[default]
    Pills,
    Compact,
}

/// Camera field tracked live on the host so camera sliders move smoothly with
/// user drags without re-serializing the full snapshot on every animation frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CameraField {
    Pitch,
    Bearing,
    Roll,
    Fov,
}

/// One destination row in a [`ControlKind::Places`] list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceItem {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
}

impl PlaceItem {
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, subtitle: impl Into<String>) -> Self {
        let subtitle = subtitle.into();
        Self { id: id.into(), name: name.into(), subtitle: (!subtitle.is_empty()).then_some(subtitle) }
    }
}

/// Control primitives rendered identically by the web and desktop shells.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ControlKind {
    Segmented {
        value: String,
        options: Vec<SegmentOption>,
        #[serde(default)]
        style: SegmentStyle,
    },
    Slider {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        #[serde(default)]
        unit: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        live: Option<CameraField>,
    },
    Switch {
        value: bool,
    },
    Swatches {
        value: String,
        presets: Vec<String>,
    },
    Search {
        value: String,
        #[serde(default)]
        placeholder: String,
    },
    Places {
        items: Vec<PlaceItem>,
        #[serde(skip_serializing_if = "Option::is_none")]
        active: Option<String>,
    },
    Play {
        playing: bool,
        play_label: String,
        pause_label: String,
    },
    Stat {
        text: String,
    },
}

/// One control row in a showcase's sheet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Control {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: ControlKind,
}

impl Control {
    #[must_use]
    pub fn segmented(id: &str, label: &str, value: impl Into<String>, options: Vec<SegmentOption>) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Segmented { value: value.into(), options, style: SegmentStyle::Pills },
        }
    }

    #[must_use]
    pub fn segmented_compact(id: &str, label: &str, value: impl Into<String>, options: Vec<SegmentOption>) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Segmented { value: value.into(), options, style: SegmentStyle::Compact },
        }
    }

    #[must_use]
    pub fn slider(id: &str, label: &str, value: f64, min: f64, max: f64, step: f64, unit: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Slider { value, min, max, step, unit: unit.to_owned(), display: None, live: None },
        }
    }

    #[must_use]
    pub fn with_live(mut self, field: CameraField) -> Self {
        if let ControlKind::Slider { live, .. } = &mut self.kind {
            *live = Some(field);
        }
        self
    }

    #[must_use]
    pub fn slider_display(
        id: &str,
        label: &str,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        display: impl Into<String>,
    ) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Slider {
                value,
                min,
                max,
                step,
                unit: String::new(),
                display: Some(display.into()),
                live: None,
            },
        }
    }

    #[must_use]
    pub fn switch(id: &str, label: &str, value: bool) -> Self {
        Self { id: id.to_owned(), label: label.to_owned(), kind: ControlKind::Switch { value } }
    }

    #[must_use]
    pub fn swatches(id: &str, label: &str, value: impl Into<String>, presets: &[&str]) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Swatches {
                value: value.into(),
                presets: presets.iter().map(|s| (*s).to_owned()).collect(),
            },
        }
    }

    #[must_use]
    pub fn search(id: &str, label: &str, value: impl Into<String>, placeholder: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            kind: ControlKind::Search { value: value.into(), placeholder: placeholder.to_owned() },
        }
    }

    #[must_use]
    pub fn places(id: &str, label: &str, items: Vec<PlaceItem>, active: Option<String>) -> Self {
        Self { id: id.to_owned(), label: label.to_owned(), kind: ControlKind::Places { items, active } }
    }

    #[must_use]
    pub fn play(id: &str, play_label: &str, pause_label: &str, playing: bool) -> Self {
        Self {
            id: id.to_owned(),
            label: String::new(),
            kind: ControlKind::Play { playing, play_label: play_label.to_owned(), pause_label: pause_label.to_owned() },
        }
    }

    #[must_use]
    pub fn stat(id: &str, text: impl Into<String>) -> Self {
        Self { id: id.to_owned(), label: String::new(), kind: ControlKind::Stat { text: text.into() } }
    }
}

/// User interaction value sent from a host back to [`super::Lab::set_control`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum ControlValue {
    Bool(bool),
    Number(f64),
    String(String),
    Trigger,
}

/// Developer overlay toggles in the top-right Tools popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolState {
    /// Draws tile borders (`org.maplibre.tile-boundaries`) and a faint tile tint.
    pub tile_grid: bool,
    /// Draws symbol placement collision boxes (`org.maplibre.collision-boxes`).
    pub label_boxes: bool,
    /// Tap anywhere on the map to inspect rendered features in an anchored popup.
    pub inspect: bool,
}

/// Anchored map popup displayed for Tap Inspect or showcase feature taps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapPopup {
    pub screen_x: f64,
    pub screen_y: f64,
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<(String, String)>,
}

/// Summary row for the showcase gallery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeListItem {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub description: String,
}

/// Full UI state for the currently active showcase.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveProbeSnapshot {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub description: String,
    pub controls: Vec<Control>,
    pub needs_tap: bool,
    pub owns_style: bool,
}

/// Complete serializable snapshot of the Showcase & Tools UI state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LabSnapshot {
    pub showcases: Vec<ProbeListItem>,
    pub active: Option<ActiveProbeSnapshot>,
    pub tools: ToolState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup: Option<MapPopup>,
}

/// A single tap on the map canvas, in logical pixels and (when projectable)
/// geographic coordinates.
#[derive(Clone, Copy, Debug)]
pub struct TapEvent {
    pub screen: ScreenCoordinate,
    pub lng_lat: Option<LatLng>,
}

/// Summarized feature returned by `RenderSession::query_rendered_features`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryHit {
    pub layer: String,
    pub id: Option<String>,
    pub geometry: &'static str,
    pub properties: Vec<(String, String)>,
}

impl QueryHit {
    #[must_use]
    pub fn from_feature(feature: &Feature) -> Self {
        let id = match &feature.id {
            Identifier::Null => None,
            Identifier::Uint(v) => Some(v.to_string()),
            Identifier::Int(v) => Some(v.to_string()),
            Identifier::Double(v) => Some(format!("{v}")),
            Identifier::String(s) => Some(s.clone()),
        };
        let geometry = match &feature.geometry {
            Some(Geometry::Point(_)) => "Point",
            Some(Geometry::MultiPoint(_)) => "MultiPoint",
            Some(Geometry::LineString(_) | Geometry::Line(_)) => "Line",
            Some(Geometry::MultiLineString(_)) => "MultiLine",
            Some(Geometry::Polygon(_)) => "Polygon",
            Some(Geometry::MultiPolygon(_)) => "MultiPolygon",
            Some(Geometry::GeometryCollection(_)) => "Collection",
            Some(Geometry::Rect(_)) => "Rect",
            Some(Geometry::Triangle(_)) => "Triangle",
            None => "Feature",
        };
        let mut properties: Vec<(String, String)> =
            feature.properties.iter().take(10).map(|(k, v)| (k.clone(), format_value(v))).collect();
        properties.sort_by(|a, b| a.0.cmp(&b.0));
        Self { layer: feature.layer.clone(), id, geometry, properties }
    }

    #[must_use]
    pub fn prop(&self, key: &str) -> Option<&str> {
        self.properties.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

fn format_value(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Uint(u) => u.to_string(),
        Value::Double(d) => format!("{d:.4}").trim_end_matches('0').trim_end_matches('.').to_owned(),
        Value::String(s) => s.clone(),
        Value::Array(items) => format!("{} items", items.len()),
        Value::Object(map) => format!("{} fields", map.len()),
    }
}

/// Builds a structured [`MapPopup`] from generic rendered-feature query hits.
#[must_use]
pub fn popup_from_hits(tap: TapEvent, hits: &[QueryHit]) -> MapPopup {
    if let Some(first) = hits.first() {
        let title = first.prop("name").or_else(|| first.prop("name:en")).or_else(|| first.prop("title")).map_or_else(
            || if first.layer.is_empty() { first.geometry.to_owned() } else { first.layer.clone() },
            str::to_owned,
        );
        let mut subtitle = if first.layer.is_empty() {
            first.geometry.to_owned()
        } else {
            format!("{} in {}", first.geometry, first.layer)
        };
        if hits.len() > 1 {
            let _ = write!(subtitle, " (+{} more)", hits.len() - 1);
        }
        let mut rows: Vec<(String, String)> =
            first.properties.iter().filter(|(k, _)| k != "name").take(6).cloned().collect();
        if let Some(pos) = tap.lng_lat {
            rows.push(("Location".to_owned(), format!("{:.5}, {:.5}", pos.latitude(), pos.longitude())));
        }
        MapPopup { screen_x: tap.screen.x, screen_y: tap.screen.y, title, subtitle, rows }
    } else {
        let rows = tap
            .lng_lat
            .map(|pos| vec![("Location".to_owned(), format!("{:.5}, {:.5}", pos.latitude(), pos.longitude()))])
            .unwrap_or_default();
        MapPopup {
            screen_x: tap.screen.x,
            screen_y: tap.screen.y,
            title: "No feature here".to_owned(),
            subtitle: "Try tapping a label, road, or marker".to_owned(),
            rows,
        }
    }
}
