// The styles the app offers, from the shared catalog (examples/styles.json)
// that the web demo reads too, the terrain it adds to some of them, and where
// some of them open. And the projections it draws them with.

use mln_engine::camera::CameraOptions;
pub(crate) use mln_example_common::style::{Terrain, add_terrain};
use mln_style::error::Error;
use mln_style::geo::LatLng;

const STYLES_JSON: &str = include_str!("../../styles.json");

/// Where a style loads from: a URL or a style document's JSON text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StyleSource {
    Url(String),
    Json(String),
}

/// A style the app can show.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Style {
    /// Names the style on the command line (`--style <key>`); `None` for a
    /// custom URL or path.
    pub key: Option<String>,
    pub name: String,
    pub provider: String,
    pub source: StyleSource,
    /// Dark: the controls turn dark with it.
    pub dark: bool,
    /// The terrain the app adds to the style once it loads.
    pub terrain: Option<Terrain>,
    /// Where the camera goes when the app opens the style or the picker
    /// picks it; without one, it stays where it is.
    pub camera: Option<Camera>,
}

/// A catalog entry's `camera`: a center and a zoom. The bearing and pitch
/// stay as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Camera {
    pub center: LatLng,
    pub zoom: f64,
}

impl Camera {
    /// A catalog entry's `camera`, whose `center` is a longitude and a
    /// latitude, as a style's is; `None` where it lacks a part.
    fn parse(entry: &serde_json::Value) -> Option<Camera> {
        let [longitude, latitude] = entry.get("center")?.as_array()?.as_slice() else {
            return None;
        };
        Some(Camera {
            center: LatLng::new(latitude.as_f64()?, longitude.as_f64()?).ok()?,
            zoom: entry.get("zoom")?.as_f64()?,
        })
    }

    /// The camera options that move the camera here.
    pub(crate) fn options(self) -> CameraOptions {
        CameraOptions { center: Some(self.center), zoom: Some(self.zoom), ..CameraOptions::default() }
    }
}

fn parse_catalog() -> (String, Vec<Style>) {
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
                Some(camera) => Some(Camera::parse(camera)?),
                None => None,
            };
            Some(Style { key: Some(key), name, provider, source, dark, terrain, camera })
        })
        .collect();
    (default, styles)
}

/// The styles of the picker, in `examples/styles.json`'s order.
pub(crate) fn styles() -> Vec<Style> {
    parse_catalog().1
}

/// The default style from `examples/styles.json`.
pub(crate) fn default_style() -> Style {
    let (default_key, list) = parse_catalog();
    list.iter()
        .find(|style| style.key.as_deref() == Some(default_key.as_str()))
        .or_else(|| list.first())
        .cloned()
        .unwrap_or_else(|| Style {
            key: None,
            name: String::new(),
            provider: String::new(),
            source: StyleSource::Json("{}".to_owned()),
            dark: false,
            terrain: None,
            camera: None,
        })
}

/// The style named by `spec`: a key from `examples/styles.json`, the first
/// style there with the URL `spec`, or another URL or local file path, which
/// the app names by the style's own name once it loads (`name` is empty until
/// then).
pub(crate) fn style_for(spec: &str) -> Style {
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
    Style {
        key: None,
        name: String::new(),
        provider,
        source: StyleSource::Url(url),
        dark: false,
        terrain: None,
        camera: None,
    }
}

/// The projection the app draws the map with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Projection {
    /// The style's own.
    #[default]
    Style,
    /// Web Mercator: `mercator`.
    Flat,
    /// The sphere at every zoom: `vertical-perspective`.
    Globe,
    /// The sphere, handing over to Web Mercator between zoom 11 and 12: the
    /// `globe` preset.
    Handoff,
}

impl Projection {
    pub(crate) const ALL: [Projection; 4] =
        [Projection::Style, Projection::Flat, Projection::Globe, Projection::Handoff];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Projection::Style => "Style",
            Projection::Flat => "Flat",
            Projection::Globe => "Globe",
            Projection::Handoff => "Handoff",
        }
    }

    pub(crate) fn hint(self) -> &'static str {
        match self {
            Projection::Style => "The projection the style declares",
            Projection::Flat => "Web Mercator at every zoom (mercator)",
            Projection::Globe => "The sphere at every zoom (vertical-perspective)",
            Projection::Handoff => "The sphere, handing over to Web Mercator between zoom 11 and 12 (globe)",
        }
    }

    /// Sets the style's `projection` to this one: for `Style`, back to the
    /// style document's own. Does nothing while no style is loaded; the app
    /// sets it again once one loads.
    pub(crate) fn apply(self, map: &mut mln_engine::map::Map) -> Result<(), Error> {
        let kind = match self {
            Projection::Style => None,
            Projection::Flat => Some("mercator"),
            Projection::Globe => Some("vertical-perspective"),
            Projection::Handoff => Some("globe"),
        };
        mln_example_common::style::set_projection(map, kind)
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
        // Satellite 3D shares Satellite's URL, which opens the plain style.
        let satellite_3d = style_for("satellite-3d");
        assert!(satellite_3d.terrain.is_some(), "Satellite 3D's terrain");
        assert_eq!(satellite_3d.source, style_for("satellite").source);
        let StyleSource::Url(url) = &satellite_3d.source else { panic!("Satellite 3D has a URL") };
        assert_eq!(style_for(url).key.as_deref(), Some("satellite"));
        // Liberty 3D shades the ground under Liberty's buildings.
        let liberty_3d = style_for("liberty-3d").terrain.expect("Liberty 3D's terrain");
        assert_eq!(liberty_3d.hillshade.expect("Liberty 3D's hillshade").before.as_deref(), Some("building"));
        assert!(liberty_3d.sky.is_some(), "Liberty 3D's sky");
        // The Arctic opens over Greenland; Liberty keeps the camera.
        let arctic = Camera { center: LatLng::new(78.0, -40.0).unwrap(), zoom: 1.2 };
        assert_eq!(style_for("arctic").camera, Some(arctic));
        assert_eq!(default.camera, None);
    }

    #[test]
    fn camera_takes_a_center_and_a_zoom() {
        let parse = |json: &str| Camera::parse(&serde_json::from_str(json).unwrap());
        let camera = parse(r#"{"center":[-40,78],"zoom":1.2}"#).unwrap();
        assert_eq!(camera, Camera { center: LatLng::new(78.0, -40.0).unwrap(), zoom: 1.2 });
        assert_eq!(camera.options().center, Some(camera.center));
        assert_eq!(camera.options().zoom, Some(1.2));
        assert_eq!(camera.options().bearing, None);
        // A camera without both parts, or with a latitude past a pole, is none.
        assert_eq!(parse(r#"{"center":[-40,78]}"#), None);
        assert_eq!(parse(r#"{"center":[-40],"zoom":1}"#), None);
        assert_eq!(parse(r#"{"center":[0,91],"zoom":1}"#), None);
    }
}
