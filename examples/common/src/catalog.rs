//! The shared style catalog (`examples/styles.json`) and projection overrides
//! used by the desktop and web Lab apps.

use mln_engine::camera::CameraOptions;
use mln_style::error::Error;
use mln_style::geo::LatLng;

use crate::style::{Terrain, set_projection};

const STYLES_JSON: &str = include_str!("../../styles.json");

/// Where a style loads from: a URL or an inline style document's JSON text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleSource {
    Url(String),
    Json(String),
}

/// A style from the shared catalog or a custom URL / path.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleEntry {
    /// Catalog key (used with `--style <key>` or `?style=<key>`), or `None` for
    /// a custom URL or local path.
    pub key: Option<String>,
    pub name: String,
    pub provider: String,
    pub source: StyleSource,
    /// Dark styles switch the host chrome into its dark theme.
    pub dark: bool,
    /// Optional 3D terrain added once the style loads.
    pub terrain: Option<Terrain>,
    /// Optional initial camera for styles with a dedicated region (e.g. Arctic).
    pub camera: Option<StyleCamera>,
}

/// A catalog entry's initial center and zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleCamera {
    pub center: LatLng,
    pub zoom: f64,
}

impl StyleCamera {
    fn parse(entry: &serde_json::Value) -> Option<Self> {
        let [longitude, latitude] = entry.get("center")?.as_array()?.as_slice() else {
            return None;
        };
        Some(Self {
            center: LatLng::new(latitude.as_f64()?, longitude.as_f64()?).ok()?,
            zoom: entry.get("zoom")?.as_f64()?,
        })
    }

    /// Converts this entry into [`CameraOptions`], leaving bearing and pitch untouched.
    #[must_use]
    pub fn options(self) -> CameraOptions {
        CameraOptions { center: Some(self.center), zoom: Some(self.zoom), ..CameraOptions::default() }
    }
}

fn parse_catalog() -> (String, Vec<StyleEntry>) {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(STYLES_JSON) else {
        return (String::new(), Vec::new());
    };
    let default = root.get("default").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let styles = root
        .get("styles")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let key = entry.get("key")?.as_str()?.to_owned();
            let name = entry.get("name")?.as_str()?.to_owned();
            let provider = entry.get("provider")?.as_str()?.to_owned();
            let source = if let Some(url) = entry.get("url").and_then(serde_json::Value::as_str) {
                StyleSource::Url(url.to_owned())
            } else {
                StyleSource::Json(entry.get("json")?.to_string())
            };
            let dark = entry.get("dark").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let terrain = match entry.get("terrain") {
                Some(terrain) => Some(Terrain::parse(&terrain.to_string()).ok()?),
                None => None,
            };
            let camera = match entry.get("camera") {
                Some(camera) => Some(StyleCamera::parse(camera)?),
                None => None,
            };
            Some(StyleEntry { key: Some(key), name, provider, source, dark, terrain, camera })
        })
        .collect();
    (default, styles)
}

/// All catalog styles in `examples/styles.json` order.
#[must_use]
pub fn styles() -> Vec<StyleEntry> {
    parse_catalog().1
}

/// The default style from `examples/styles.json`.
#[must_use]
pub fn default_style() -> StyleEntry {
    let (default_key, list) = parse_catalog();
    list.iter()
        .find(|style| style.key.as_deref() == Some(default_key.as_str()))
        .or_else(|| list.first())
        .cloned()
        .unwrap_or_else(|| StyleEntry {
            key: None,
            name: String::new(),
            provider: String::new(),
            source: StyleSource::Json("{}".to_owned()),
            dark: false,
            terrain: None,
            camera: None,
        })
}

/// Resolves a style key from `examples/styles.json`, a matching catalog URL, or
/// an arbitrary URL / local file path.
#[must_use]
pub fn style_for(spec: &str) -> StyleEntry {
    if let Some(known) = styles().into_iter().find(|style| {
        style.key.as_deref() == Some(spec) || matches!(&style.source, StyleSource::Url(url) if url == spec)
    }) {
        return known;
    }
    let url = if spec.contains("://") { spec.to_owned() } else { format!("file://{spec}") };
    let provider = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .filter(|host| !host.is_empty())
        .unwrap_or("local file")
        .to_owned();
    StyleEntry {
        key: None,
        name: String::new(),
        provider,
        source: StyleSource::Url(url),
        dark: false,
        terrain: None,
        camera: None,
    }
}

/// Projection override applied on top of a loaded style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectionOverride {
    /// Use the projection declared by the style document.
    #[default]
    Style,
    /// Web Mercator (`mercator`).
    Flat,
    /// Sphere at every zoom (`vertical-perspective`).
    Globe,
    /// Sphere handing over to Web Mercator between zoom 11 and 12 (`globe`).
    Handoff,
}

impl ProjectionOverride {
    pub const ALL: [Self; 4] = [Self::Style, Self::Flat, Self::Globe, Self::Handoff];

    /// Stable key used in controls and URL parameters.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Style => "style",
            Self::Flat => "flat",
            Self::Globe => "globe",
            Self::Handoff => "handoff",
        }
    }

    /// Parses a key or style-spec projection type.
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "flat" | "mercator" => Self::Flat,
            "globe" | "vertical-perspective" => Self::Globe,
            "handoff" => Self::Handoff,
            _ => Self::Style,
        }
    }

    /// Maps to the style spec's `projection.type`, or `None` for the style's own.
    #[must_use]
    pub const fn spec_type(self) -> Option<&'static str> {
        match self {
            Self::Style => None,
            Self::Flat => Some("mercator"),
            Self::Globe => Some("vertical-perspective"),
            Self::Handoff => Some("globe"),
        }
    }

    /// Applies this override to a loaded engine [`mln_engine::map::Map`].
    pub fn apply(self, map: &mut mln_engine::map::Map) -> Result<(), Error> {
        set_projection(map, self.spec_type())
    }
}

#[cfg(test)]
mod tests {
    use mln_style::hash::HashSet;

    use super::*;

    #[test]
    fn shared_catalog_is_valid() {
        let catalog = styles();
        assert!(!catalog.is_empty(), "examples/styles.json must list at least one style");

        let mut keys = HashSet::default();
        for style in &catalog {
            let key = style.key.as_deref().expect("catalog styles have keys");
            assert_ne!(key, "");
            assert!(keys.insert(key), "duplicate style key: {key}");
            assert!(!style.name.is_empty(), "style {key} missing name");
            assert!(!style.provider.is_empty(), "style {key} missing provider");
            match &style.source {
                StyleSource::Url(url) => assert!(url.starts_with("https://"), "style {key} url: {url}"),
                StyleSource::Json(json) => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(json).unwrap_or_else(|e| panic!("style {key} has invalid JSON: {e}"));
                    assert_eq!(parsed["version"], 8, "style {key} must be style spec v8");
                }
            }
        }

        let default = default_style();
        assert_eq!(default.key.as_deref(), Some("liberty"));
        assert_eq!(style_for("americana").key.as_deref(), Some("americana"));
        assert_eq!(style_for("osm-carto").key.as_deref(), Some("osm-carto"));
        assert!(matches!(style_for("osm-carto").source, StyleSource::Json(_)));
        assert_eq!(style_for("https://tiles.openfreemap.org/styles/liberty"), default);
        assert_eq!(style_for("/tmp/custom.json").source, StyleSource::Url("file:///tmp/custom.json".to_owned()));

        let satellite_3d = style_for("satellite-3d");
        assert!(satellite_3d.terrain.is_some());
        assert_eq!(satellite_3d.source, style_for("satellite").source);

        let liberty_3d = style_for("liberty-3d").terrain.expect("Liberty 3D's terrain");
        assert_eq!(liberty_3d.hillshade.expect("Liberty 3D's hillshade").before.as_deref(), Some("building"));
        assert!(liberty_3d.sky.is_some());

        let arctic = StyleCamera { center: LatLng::new(78.0, -40.0).unwrap(), zoom: 1.2 };
        assert_eq!(style_for("arctic").camera, Some(arctic));
        assert_eq!(default.camera, None);
    }

    #[test]
    fn camera_takes_a_center_and_a_zoom() {
        let parse = |json: &str| StyleCamera::parse(&serde_json::from_str(json).unwrap());
        let camera = parse(r#"{"center":[-40,78],"zoom":1.2}"#).unwrap();
        assert_eq!(camera, StyleCamera { center: LatLng::new(78.0, -40.0).unwrap(), zoom: 1.2 });
        assert_eq!(camera.options().center, Some(camera.center));
        assert_eq!(camera.options().zoom, Some(1.2));
        assert_eq!(camera.options().bearing, None);
        assert_eq!(parse(r#"{"center":[-40,78]}"#), None);
        assert_eq!(parse(r#"{"center":[-40],"zoom":1}"#), None);
        assert_eq!(parse(r#"{"center":[0,91],"zoom":1}"#), None);
    }
}
