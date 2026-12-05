//! Showcase: "Neon & watercolor" (`mln-rs-image-process`).
//!
//! Real OpenFreeMap vector tiles routed through scaled offscreen targets for
//! two stylized looks:
//! - **Neon (Shinjuku, Tokyo)**: multi-color roads and railways routed into a
//!   half-resolution `lights` target for wide bloom and tight halo beneath
//!   white-hot cores, cyan coastline (`dilate` minus `erode`), Laplacian
//!   building outlines, subtle scanlines, radial vignette, and neon-haloed
//!   place and station labels.
//! - **Watercolor (London)**: warm cotton paper with streets carved out as
//!   wandering bare paper (`combine: subtract`), multi-octave sienna/ochre/rose
//!   land wash with dried sepia edges, off-register building glazes, wet-in-wet
//!   park greens, deep teal Thames with dark pooled banks and tide bands, paper
//!   tooth, horizon dissolve, and warm sepia/deep-blue typography.

use std::time::Duration;

use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_image_process::LAYER_TYPE;
use mln_style::geo::LatLng;
use serde_json::{Value, json};

use crate::lab::{Control, ControlValue, HostState, LabEffect, Probe, ProbeCx, ProbeMeta, SegmentOption};

const OPENFREEMAP_TILES: &str = "https://tiles.openfreemap.org/planet";
const OPENFREEMAP_GLYPHS: &str = "https://tiles.openfreemap.org/fonts/{fontstack}/{range}.pbf";

pub(crate) struct ImageEffectsProbe {
    pub(crate) look: String,
    spread: f64,
    atmosphere: bool,
}

impl Default for ImageEffectsProbe {
    fn default() -> Self {
        Self { look: "neon".to_owned(), spread: 11.0, atmosphere: true }
    }
}

impl ImageEffectsProbe {
    pub(crate) fn build_style_json(&self) -> String {
        if self.look == "watercolor" { self.build_watercolor_style() } else { self.build_neon_style() }
    }

    fn build_neon_style(&self) -> String {
        let spread = self.spread.clamp(4.0, 20.0);
        let wide_lo = (spread * 0.55).max(2.0);
        let wide_hi = (spread * 1.25).max(4.0);
        let tight_lo = (spread * 0.14).max(1.0);
        let tight_hi = (spread * 0.28).max(1.5);
        let coast_lo = (spread * 0.36).max(2.0);
        let coast_hi = (spread * 0.82).max(4.0);

        let mut targets = vec![
            json!({ "id": "lights", "max-scale": 0.5 }),
            json!({ "id": "water", "max-scale": 1 }),
            json!({ "id": "water-in", "max-scale": 1 }),
            json!({ "id": "coast", "max-scale": 1 }),
        ];
        if self.atmosphere {
            targets.push(json!({ "id": "blocks", "max-scale": 1 }));
            targets.push(json!({ "id": "outlines", "max-scale": 1 }));
        }

        let road_layer = |id: &str,
                          classes: &[&str],
                          minzoom: f64,
                          color: &str,
                          z_lo: f64,
                          w_lo: f64,
                          w_mid: f64,
                          w_hi: f64,
                          dest: Option<&str>,
                          opacity: Option<f64>|
         -> Value {
            let mut paint = serde_json::Map::new();
            paint.insert("line-color".to_owned(), json!(color));
            paint.insert(
                "line-width".to_owned(),
                json!(["interpolate", ["exponential", 1.5], ["zoom"], z_lo, w_lo, 14, w_mid, 18, w_hi]),
            );
            if let Some(op) = opacity {
                paint.insert("line-opacity".to_owned(), json!(op));
            }
            let mut layer = serde_json::Map::new();
            layer.insert("id".to_owned(), json!(id));
            layer.insert("type".to_owned(), json!("line"));
            layer.insert("source".to_owned(), json!("openmaptiles"));
            layer.insert("source-layer".to_owned(), json!("transportation"));
            layer.insert(
                "filter".to_owned(),
                json!(["all", ["==", ["geometry-type"], "LineString"], ["in", ["get", "class"], ["literal", classes]]]),
            );
            layer.insert("minzoom".to_owned(), json!(minzoom));
            layer.insert("layout".to_owned(), json!({ "line-cap": "round", "line-join": "round" }));
            layer.insert("paint".to_owned(), Value::Object(paint));
            if let Some(target) = dest {
                layer.insert("org.maplibre:destination-target".to_owned(), json!(target));
            }
            Value::Object(layer)
        };

        let mut layers: Vec<Value> = vec![
            json!({ "id": "night", "type": "background", "paint": { "background-color": "#06051a" } }),
            json!({
                "id": "parks",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "park",
                "paint": { "fill-color": "#08201e", "fill-opacity": 0.9 }
            }),
            json!({
                "id": "water-base",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "water",
                "paint": { "fill-color": "#030c1e" }
            }),
            json!({
                "id": "draw-water",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "water",
                "org.maplibre:destination-target": "water",
                "paint": { "fill-color": "#ffffff", "fill-antialias": false }
            }),
            json!({
                "id": "water-shrunk",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water",
                "org.maplibre:destination-target": "water-in",
                "org.maplibre:operations": [
                    { "type": "erode", "size": ["interpolate", ["linear"], ["zoom"], 10, 1.0, 16, 2.0] }
                ]
            }),
            json!({
                "id": "coastline",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water",
                "org.maplibre:destination-target": "coast",
                "org.maplibre:operations": [
                    { "type": "dilate", "size": ["interpolate", ["linear"], ["zoom"], 10, 1.0, 16, 2.0] },
                    { "type": "combine", "target": "water-in", "mode": "subtract" }
                ]
            }),
            json!({
                "id": "coast-bloom",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "coast",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 10, coast_lo, 16, coast_hi] },
                    { "type": "color", "color": "#00c8ff" },
                    { "type": "opacity", "value": 0.9 }
                ]
            }),
            json!({
                "id": "coast-rim",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "coast",
                "org.maplibre:operations": [
                    { "type": "color", "color": "#9ff8ff" },
                    { "type": "opacity", "value": 0.95 }
                ]
            }),
            json!({
                "id": "buildings",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "building",
                "minzoom": 13,
                "paint": {
                    "fill-color": "#0f0c2c",
                    "fill-opacity": ["interpolate", ["linear"], ["zoom"], 13, 0, 14, 1]
                }
            }),
        ];

        if self.atmosphere {
            layers.extend([
                json!({
                    "id": "draw-blocks",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "building",
                    "org.maplibre:destination-target": "blocks",
                    "minzoom": 13.5,
                    "paint": { "fill-color": "#ffffff", "fill-antialias": false }
                }),
                json!({
                    "id": "block-edges",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "blocks",
                    "org.maplibre:destination-target": "outlines",
                    "minzoom": 13.5,
                    "org.maplibre:operations": [
                        { "type": "convolve", "kernel": [-1, -1, -1, -1, 8, -1, -1, -1, -1] },
                        { "type": "luminance" },
                        {
                            "type": "ramp",
                            "stops": [
                                [0.08, "rgba(0, 0, 0, 0)"],
                                [0.32, "rgba(196, 140, 255, 0.78)"],
                                [0.85, "rgba(235, 212, 255, 1)"]
                            ]
                        }
                    ]
                }),
                json!({
                    "id": "block-glow",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "outlines",
                    "minzoom": 13.5,
                    "org.maplibre:operations": [
                        { "type": "blur", "size": 2.6 },
                        { "type": "opacity", "value": ["interpolate", ["linear"], ["zoom"], 13.5, 0.0, 14.5, 0.48, 17, 0.72] }
                    ]
                }),
                json!({
                    "id": "block-lines",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "outlines",
                    "minzoom": 13.5,
                    "org.maplibre:operations": [
                        { "type": "opacity", "value": ["interpolate", ["linear"], ["zoom"], 13.5, 0.0, 14.5, 0.34, 17, 0.55] }
                    ]
                }),
            ]);
        }

        // Multi-color neon streets & railways routed into `lights` (max-scale: 0.5).
        layers.extend([
            road_layer(
                "paint-minor",
                &["minor", "service"],
                13.0,
                "#3b3bd6",
                12.0,
                0.45,
                1.0,
                6.0,
                Some("lights"),
                None,
            ),
            road_layer(
                "paint-mid",
                &["secondary", "tertiary"],
                10.0,
                "#a35cff",
                10.0,
                0.55,
                1.8,
                10.0,
                Some("lights"),
                None,
            ),
            road_layer(
                "paint-primary",
                &["primary", "trunk"],
                8.0,
                "#ff7a2e",
                8.0,
                0.65,
                2.5,
                14.0,
                Some("lights"),
                None,
            ),
            road_layer("paint-motorway", &["motorway"], 6.0, "#ff2fa8", 6.0, 0.7, 3.4, 18.0, Some("lights"), None),
            road_layer("paint-rail", &["rail", "transit"], 10.0, "#ffd23f", 10.0, 0.55, 1.8, 6.5, Some("lights"), None),
            // Wide atmospheric bloom + tight intense halo + crisp color pass.
            json!({
                "id": "glow-wide",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "lights",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 10, wide_lo, 16, wide_hi] },
                    { "type": "opacity", "value": 0.9 }
                ]
            }),
            json!({
                "id": "glow-tight",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "lights",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 10, tight_lo, 16, tight_hi] }
                ]
            }),
            json!({
                "id": "lights-sharp",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "lights",
                "org.maplibre:operations": []
            }),
            // White-hot incandescent cores drawn directly at full device resolution.
            road_layer("core-primary", &["primary", "trunk"], 8.0, "#ffe8f6", 8.0, 0.25, 0.9, 5.6, None, Some(0.92)),
            road_layer("core-motorway", &["motorway"], 6.0, "#ffffff", 6.0, 0.28, 1.25, 7.2, None, Some(0.95)),
            road_layer("core-rail", &["rail", "transit"], 10.0, "#fff8d6", 10.0, 0.2, 0.65, 2.8, None, Some(0.85)),
        ]);

        // Neon-haloed place & station typography.
        layers.extend([
            json!({
                "id": "place-names",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "place",
                "filter": ["in", ["get", "class"], ["literal", ["city", "town", "suburb"]]],
                "layout": {
                    "text-field": ["coalesce", ["get", "name:latin"], ["get", "name"]],
                    "text-font": ["Noto Sans Bold"],
                    "text-size": ["interpolate", ["linear"], ["zoom"], 10, 12, 16, 18],
                    "text-letter-spacing": 0.2,
                    "text-transform": "uppercase",
                    "text-max-width": 8,
                    "text-padding": 12
                },
                "paint": {
                    "text-color": "#ffd6f0",
                    "text-halo-color": "rgba(255, 47, 168, 0.58)",
                    "text-halo-width": 2.0,
                    "text-halo-blur": 2.0
                }
            }),
            json!({
                "id": "stations",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "poi",
                "filter": ["all", ["==", ["get", "class"], "railway"], ["has", "name"]],
                "minzoom": 13,
                "layout": {
                    "text-field": ["coalesce", ["get", "name:latin"], ["get", "name"]],
                    "text-font": ["Noto Sans Regular"],
                    "text-size": 11,
                    "text-letter-spacing": 0.1
                },
                "paint": {
                    "text-color": "#fff4c2",
                    "text-halo-color": "rgba(255, 210, 63, 0.52)",
                    "text-halo-width": 1.6,
                    "text-halo-blur": 1.5
                }
            }),
        ]);

        if self.atmosphere {
            layers.extend([
                // Standalone scanlines (no dummy target needed).
                json!({
                    "id": "scanlines",
                    "type": LAYER_TYPE,
                    "org.maplibre:operations": [
                        { "type": "gradient", "kind": "linear", "angle": 0 },
                        { "type": "bands", "count": 240, "width": 0.42 },
                        { "type": "color", "color": "#000000" },
                        { "type": "opacity", "value": 0.12 }
                    ]
                }),
                // Standalone radial vignette.
                json!({
                    "id": "vignette",
                    "type": LAYER_TYPE,
                    "org.maplibre:operations": [
                        { "type": "gradient", "kind": "radial" },
                        {
                            "type": "ramp",
                            "stops": [
                                [0.0, "rgba(0, 0, 0, 0)"],
                                [0.54, "rgba(0, 0, 0, 0)"],
                                [1.0, "rgba(6, 0, 22, 0.78)"]
                            ]
                        }
                    ]
                }),
            ]);
        }

        // Shinjuku Station neon beacon.
        layers.extend([
            json!({
                "id": "marker-glow",
                "type": "circle",
                "source": "marker",
                "paint": { "circle-radius": 16, "circle-color": "#ff2fa8", "circle-blur": 1.0, "circle-opacity": 0.82 }
            }),
            json!({
                "id": "marker",
                "type": "circle",
                "source": "marker",
                "paint": {
                    "circle-radius": 6.5,
                    "circle-color": "#ffffff",
                    "circle-stroke-color": "#ff2fa8",
                    "circle-stroke-width": 2.5
                }
            }),
            json!({
                "id": "marker-label",
                "type": "symbol",
                "source": "marker",
                "layout": {
                    "text-field": "Shinjuku Station",
                    "text-font": ["Noto Sans Bold"],
                    "text-size": 13,
                    "text-anchor": "bottom",
                    "text-offset": [0, -0.9],
                    "text-allow-overlap": true
                },
                "paint": {
                    "text-color": "#ffffff",
                    "text-halo-color": "rgba(255, 47, 168, 0.85)",
                    "text-halo-width": 1.8
                }
            }),
        ]);

        json!({
            "version": 8,
            "name": "OpenFreeMap · Neon (Shinjuku)",
            "glyphs": OPENFREEMAP_GLYPHS,
            "center": [139.7005, 35.6905],
            "zoom": 14.2,
            "pitch": 55,
            "bearing": -25,
            "sky": {
                "sky-color": "#0b0630",
                "horizon-color": "#40104a",
                "fog-color": "#1a0a35",
                "fog-ground-blend": 0.4,
                "horizon-fog-blend": 0.6,
                "sky-horizon-blend": 0.6
            },
            "org.maplibre:targets": targets,
            "sources": {
                "openmaptiles": { "type": "vector", "url": OPENFREEMAP_TILES },
                "marker": {
                    "type": "geojson",
                    "data": {
                        "type": "Feature",
                        "properties": {},
                        "geometry": { "type": "Point", "coordinates": [139.7005, 35.6905] }
                    }
                }
            },
            "layers": layers
        })
        .to_string()
    }

    fn build_watercolor_style(&self) -> String {
        let spread = self.spread.clamp(4.0, 20.0);
        let soften = spread / 11.0;

        let pitch_widen = |base: f64| -> Value {
            json!(["*", base, ["interpolate", ["linear"], ["pitch"], 0, 1.0, 30, 1.04, 60, 1.18]])
        };

        let street_reserve = |id: &str, classes: &[&str], minzoom: f64, width: Value| -> Value {
            json!({
                "id": id,
                "type": "line",
                "source": "openmaptiles",
                "source-layer": "transportation",
                "org.maplibre:destination-target": "roads",
                "filter": ["all", ["==", ["geometry-type"], "LineString"], ["in", ["get", "class"], ["literal", classes]]],
                "minzoom": minzoom,
                "layout": { "line-cap": "butt", "line-join": "round" },
                "paint": { "line-color": "#ffffff", "line-width": width }
            })
        };

        let mut targets = vec![
            json!({ "id": "roads", "max-scale": 1 }),
            json!({ "id": "reserve", "max-scale": 1 }),
            json!({ "id": "water-raw", "max-scale": 1 }),
            json!({ "id": "water", "max-scale": 1, "precision": "high" }),
            json!({ "id": "water-blur", "max-scale": 0.5, "precision": "high" }),
            json!({ "id": "green-raw", "max-scale": 1 }),
            json!({ "id": "green", "max-scale": 1 }),
        ];
        if self.atmosphere {
            targets.push(json!({ "id": "blocks", "max-scale": 1 }));
        }

        let mut layers: Vec<Value> = vec![
            // 1. Source geometry routed into lean scaled targets.
            street_reserve(
                "streets-tertiary",
                &["tertiary"],
                13.9,
                json!([
                    "interpolate",
                    ["exponential", 1.2],
                    ["zoom"],
                    13.9,
                    pitch_widen(0.0),
                    14,
                    pitch_widen(1.6),
                    15,
                    pitch_widen(3.0),
                    16,
                    pitch_widen(4.8),
                    18,
                    pitch_widen(12.0)
                ]),
            ),
            street_reserve(
                "streets-secondary",
                &["secondary"],
                13.3,
                json!([
                    "interpolate",
                    ["exponential", 1.2],
                    ["zoom"],
                    13.3,
                    pitch_widen(0.0),
                    13.4,
                    pitch_widen(2.4),
                    14,
                    pitch_widen(3.2),
                    15,
                    pitch_widen(5.0),
                    16,
                    pitch_widen(7.5),
                    18,
                    pitch_widen(17.0)
                ]),
            ),
            street_reserve(
                "streets-primary",
                &["primary"],
                10.0,
                json!([
                    "interpolate",
                    ["exponential", 1.2],
                    ["zoom"],
                    10,
                    pitch_widen(1.6),
                    12,
                    pitch_widen(3.2),
                    14,
                    pitch_widen(6.2),
                    16,
                    pitch_widen(13.0),
                    18,
                    pitch_widen(26.0)
                ]),
            ),
            street_reserve(
                "streets-trunk",
                &["motorway", "trunk"],
                10.0,
                json!([
                    "interpolate",
                    ["exponential", 1.2],
                    ["zoom"],
                    10,
                    pitch_widen(3.0),
                    12,
                    pitch_widen(6.0),
                    14,
                    pitch_widen(11.0),
                    16,
                    pitch_widen(21.0),
                    18,
                    pitch_widen(40.0)
                ]),
            ),
            // Wandering bare-paper street reserve.
            json!({
                "id": "streets-reserve",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "roads",
                "org.maplibre:destination-target": "reserve",
                "org.maplibre:operations": [
                    { "type": "dilate", "size": 1.2 },
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 12, 1.8 * soften, 16, 3.0 * soften] },
                    { "type": "noise", "size": 72, "amount": 0.19, "anchor": "adaptive" },
                    { "type": "noise", "size": 20, "amount": 0.15, "anchor": "adaptive" },
                    { "type": "noise", "size": 7, "amount": 0.09, "anchor": "adaptive" },
                    { "type": "threshold", "cutoff": 0.44 }
                ]
            }),
            // Water polygons & rivers.
            json!({
                "id": "paint-water",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "water",
                "org.maplibre:destination-target": "water-raw",
                "paint": { "fill-color": "#ffffff", "fill-antialias": false }
            }),
            json!({
                "id": "paint-waterway",
                "type": "line",
                "source": "openmaptiles",
                "source-layer": "waterway",
                "org.maplibre:destination-target": "water-raw",
                "filter": ["all", ["in", ["get", "class"], ["literal", ["river", "canal"]]], ["!=", ["get", "brunnel"], "tunnel"]],
                "layout": { "line-cap": "round", "line-join": "round" },
                "paint": {
                    "line-color": "#ffffff",
                    "line-width": ["interpolate", ["exponential", 1.3], ["zoom"], 10, 0.8, 14, 3.0, 18, 10.0]
                }
            }),
            json!({
                "id": "water-mask",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water-raw",
                "org.maplibre:destination-target": "water",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 12, 2.4 * soften, 14, 3.2 * soften, 16, 4.6 * soften] },
                    { "type": "noise", "size": 58, "amount": 0.16, "anchor": "adaptive" },
                    { "type": "noise", "size": 14, "amount": 0.09, "anchor": "adaptive" },
                    { "type": "threshold", "cutoff": 0.38 },
                    { "type": "combine", "target": "reserve", "mode": "subtract" }
                ]
            }),
            json!({
                "id": "water-blur-mask",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water",
                "org.maplibre:destination-target": "water-blur",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 12, 5.0 * soften, 16, 10.0 * soften] }
                ]
            }),
            // Parks & green areas.
            json!({
                "id": "paint-park",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "park",
                "org.maplibre:destination-target": "green-raw",
                "paint": { "fill-color": "#ffffff", "fill-antialias": false }
            }),
            json!({
                "id": "paint-landcover",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "landcover",
                "org.maplibre:destination-target": "green-raw",
                "filter": ["in", ["get", "class"], ["literal", ["wood", "grass", "farmland"]]],
                "paint": { "fill-color": "#ffffff", "fill-antialias": false }
            }),
            json!({
                "id": "paint-landuse",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "landuse",
                "org.maplibre:destination-target": "green-raw",
                "filter": ["in", ["get", "class"], ["literal", ["cemetery", "stadium", "park", "recreation_ground"]]],
                "paint": { "fill-color": "#ffffff", "fill-antialias": false }
            }),
            json!({
                "id": "green-mask",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "green-raw",
                "org.maplibre:destination-target": "green",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 12, 2.8 * soften, 14, 3.6 * soften, 16, 5.0 * soften] },
                    { "type": "noise", "size": 58, "amount": 0.16, "anchor": "adaptive" },
                    { "type": "noise", "size": 14, "amount": 0.09, "anchor": "adaptive" },
                    { "type": "threshold", "cutoff": 0.64 },
                    { "type": "combine", "target": "reserve", "mode": "subtract" }
                ]
            }),
        ];

        if self.atmosphere {
            layers.push(json!({
                "id": "draw-blocks",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "building",
                "org.maplibre:destination-target": "blocks",
                "minzoom": 13,
                "paint": {
                    "fill-color": "#000000",
                    "fill-opacity": [
                        "match",
                        ["%", ["to-number", ["id"], 0], 4],
                        0, 0.7,
                        1, 0.85,
                        2, 1.0,
                        0.6
                    ]
                }
            }));
        }

        // 2. Visible watercolor composition on warm cotton paper.
        layers.extend([
            json!({ "id": "paper", "type": "background", "paint": { "background-color": "#f9f3e3" } }),
            // Multi-octave sienna / ochre / rose land wash with bare-paper roads carved out.
            json!({
                "id": "land-wash",
                "type": LAYER_TYPE,
                "org.maplibre:operations": [
                    { "type": "gradient", "kind": "linear", "length": 1_000_000_000.0 },
                    { "type": "noise", "size": 560, "amount": 0.45, "anchor": "adaptive" },
                    { "type": "noise", "size": 140, "amount": 0.25, "anchor": "adaptive" },
                    { "type": "noise", "size": 36, "amount": 0.10, "anchor": "adaptive" },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.14, "rgba(180, 166, 180, 0.62)"],
                            [0.28, "rgba(169, 164, 99, 0.55)"],
                            [0.40, "rgba(221, 182, 110, 0.55)"],
                            [0.50, "rgba(236, 217, 138, 0.42)"],
                            [0.60, "rgba(221, 182, 110, 0.62)"],
                            [0.72, "rgba(218, 154, 92, 0.66)"],
                            [0.84, "rgba(201, 122, 128, 0.62)"],
                            [0.95, "rgba(200, 116, 62, 0.75)"]
                        ]
                    },
                    { "type": "combine", "target": "reserve", "mode": "subtract" }
                ]
            }),
            // Wet-in-wet olive-gold bleed around park borders.
            json!({
                "id": "parks-bleed",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "green",
                "org.maplibre:operations": [
                    { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 12, 4.0 * soften, 16, 7.0 * soften] },
                    { "type": "noise", "size": 38, "amount": 0.14, "anchor": "adaptive" },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.10, "rgba(0, 0, 0, 0)"],
                            [0.18, "rgba(173, 173, 102, 0.52)"],
                            [0.48, "rgba(173, 173, 102, 0.28)"]
                        ]
                    },
                    { "type": "combine", "target": "green", "mode": "subtract" },
                    { "type": "combine", "target": "reserve", "mode": "subtract" }
                ]
            }),
        ]);

        if self.atmosphere {
            // Two translucent off-register building glazes + dried land wash edge.
            let glaze_opacity = |a: f64, b: f64, c: f64| -> Value {
                json!([
                    "interpolate",
                    ["linear"],
                    ["zoom"],
                    13,
                    ["*", a, ["interpolate", ["linear"], ["pitch"], 30, 1.0, 60, 0.58]],
                    15,
                    ["*", b, ["interpolate", ["linear"], ["pitch"], 30, 1.0, 60, 0.58]],
                    17,
                    ["*", c, ["interpolate", ["linear"], ["pitch"], 30, 1.0, 60, 0.58]]
                ])
            };
            layers.extend([
                json!({
                    "id": "glaze-warm",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "blocks",
                    "minzoom": 13,
                    "org.maplibre:operations": [
                        { "type": "offset", "translate": ["interpolate", ["linear"], ["zoom"], 13, ["literal", [1.0, 0.7]], 16, ["literal", [1.6, 1.1]]] },
                        { "type": "color", "color": "#8a5040" },
                        { "type": "opacity", "value": glaze_opacity(0.16, 0.34, 0.36) },
                        { "type": "combine", "target": "reserve", "mode": "subtract" }
                    ]
                }),
                json!({
                    "id": "glaze-cool",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "blocks",
                    "minzoom": 13,
                    "org.maplibre:operations": [
                        { "type": "blur", "size": ["interpolate", ["linear"], ["zoom"], 13, 0.8, 16, 1.3] },
                        { "type": "offset", "translate": ["interpolate", ["linear"], ["zoom"], 13, ["literal", [-1.2, -1.5]], 16, ["literal", [-2.0, -2.4]]] },
                        { "type": "color", "color": "#7a6478" },
                        { "type": "opacity", "value": glaze_opacity(0.14, 0.28, 0.32) },
                        { "type": "combine", "target": "reserve", "mode": "subtract" }
                    ]
                }),
                // Dried dark sepia rim along the borders of each land wash.
                json!({
                    "id": "land-dried-edge",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "reserve",
                    "org.maplibre:operations": [
                        { "type": "invert" },
                        { "type": "high-pass", "size": ["interpolate", ["linear"], ["zoom"], 12, 2.2, 16, 3.4] },
                        { "type": "noise", "size": 24, "amount": 0.16, "anchor": "adaptive" },
                        {
                            "type": "ramp",
                            "stops": [
                                [0.08, "rgba(0, 0, 0, 0)"],
                                [0.22, "rgba(110, 58, 28, 0.22)"],
                                [0.42, "rgba(110, 58, 28, 0.48)"]
                            ]
                        },
                        { "type": "combine", "target": "reserve", "mode": "subtract" }
                    ]
                }),
            ]);
        }

        // Deep teal Thames water wash + tide lines + dark pooled banks, and dual-green park wash.
        layers.extend([
            json!({
                "id": "water-wash",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water-blur",
                "org.maplibre:operations": [
                    { "type": "noise", "size": 80, "amount": 0.06, "anchor": "adaptive" },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.48, "rgba(42, 104, 120, 1)"],
                            [0.70, "rgba(79, 141, 152, 1)"],
                            [0.95, "rgba(122, 170, 168, 1)"]
                        ]
                    },
                    { "type": "combine", "target": "water", "mode": "multiply" }
                ]
            }),
            json!({
                "id": "green-wash",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "green",
                "org.maplibre:operations": [
                    { "type": "opacity", "value": 0.74 },
                    { "type": "noise", "size": 170, "amount": 0.42, "anchor": "adaptive" },
                    { "type": "noise", "size": 42, "amount": 0.20, "anchor": "adaptive" },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.18, "rgba(70, 105, 74, 1)"],
                            [0.34, "rgba(111, 152, 120, 1)"],
                            [0.55, "rgba(129, 160, 109, 1)"],
                            [0.72, "rgba(147, 168, 98, 1)"],
                            [0.90, "rgba(180, 183, 102, 1)"]
                        ]
                    },
                    { "type": "combine", "target": "green", "mode": "multiply" }
                ]
            }),
            json!({
                "id": "water-bank",
                "type": LAYER_TYPE,
                "org.maplibre:source-target": "water",
                "org.maplibre:operations": [
                    { "type": "high-pass", "size": ["interpolate", ["linear"], ["zoom"], 12, 1.5, 16, 2.4] },
                    { "type": "noise", "size": 20, "amount": 0.12, "anchor": "adaptive" },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.05, "rgba(0, 0, 0, 0)"],
                            [0.20, "rgba(29, 74, 88, 0.65)"],
                            [0.42, "rgba(29, 74, 88, 0.88)"]
                        ]
                    },
                    { "type": "combine", "target": "water", "mode": "multiply" }
                ]
            }),
        ]);

        if self.atmosphere {
            layers.extend([
                // Interior tide bands inside the Thames.
                json!({
                    "id": "water-tides",
                    "type": LAYER_TYPE,
                    "org.maplibre:source-target": "water-blur",
                    "org.maplibre:operations": [
                        { "type": "noise", "size": 40, "amount": 0.06, "anchor": "adaptive" },
                        { "type": "opacity", "value": 0.93 },
                        { "type": "bands", "count": 3, "width": 0.035 },
                        { "type": "color", "color": "#1d4a58" },
                        { "type": "opacity", "value": 0.42 },
                        { "type": "combine", "target": "water", "mode": "multiply" }
                    ]
                }),
                // Fine paper tooth & pigment granulation.
                json!({
                    "id": "paper-tooth",
                    "type": LAYER_TYPE,
                    "org.maplibre:operations": [
                        { "type": "gradient", "kind": "linear", "length": 1_000_000_000.0 },
                        { "type": "noise", "size": 4, "amount": 0.42, "anchor": "viewport" },
                        { "type": "noise", "size": 14, "amount": 0.18, "anchor": "viewport" },
                        {
                            "type": "ramp",
                            "stops": [
                                [0.55, "rgba(0, 0, 0, 0)"],
                                [0.82, "rgba(74, 56, 38, 0.14)"]
                            ]
                        },
                        { "type": "opacity", "value": ["interpolate", ["linear"], ["pitch"], 0, 1.0, 40, 0.72, 60, 0.45] }
                    ]
                }),
                // Warm tea-stained rim around the sheet.
                json!({
                    "id": "paper-rim",
                    "type": LAYER_TYPE,
                    "org.maplibre:operations": [
                        { "type": "gradient", "kind": "radial" },
                        { "type": "noise", "size": 180, "amount": 0.14, "anchor": "viewport" },
                        {
                            "type": "ramp",
                            "stops": [
                                [0.44, "rgba(0, 0, 0, 0)"],
                                [0.76, "rgba(138, 90, 46, 0.14)"],
                                [1.0, "rgba(138, 90, 46, 0.36)"]
                            ]
                        }
                    ]
                }),
            ]);
        }

        // Tilted-view horizon dissolve into cotton paper + warm sepia / deep blue typography.
        layers.extend([
            json!({
                "id": "horizon-dissolve",
                "type": LAYER_TYPE,
                "org.maplibre:operations": [
                    { "type": "gradient", "kind": "linear", "angle": 0 },
                    {
                        "type": "ramp",
                        "stops": [
                            [0.0, "rgba(249, 243, 227, 0.82)"],
                            [0.22, "rgba(249, 243, 227, 0.42)"],
                            [0.45, "rgba(249, 243, 227, 0)"]
                        ]
                    },
                    { "type": "opacity", "value": ["interpolate", ["linear"], ["pitch"], 25, 0.0, 50, 0.85, 70, 1.0] }
                ]
            }),
            json!({
                "id": "river-names",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "waterway",
                "filter": ["all", ["==", ["get", "class"], "river"], ["!=", ["get", "brunnel"], "tunnel"]],
                "minzoom": 12,
                "layout": {
                    "symbol-placement": "line",
                    "text-field": ["get", "name"],
                    "text-font": ["Noto Sans Italic"],
                    "text-size": ["interpolate", ["linear"], ["zoom"], 12, 13, 16, 18],
                    "text-letter-spacing": 0.4,
                    "symbol-spacing": ["interpolate", ["linear"], ["zoom"], 12, 520, 16, 900],
                    "text-max-angle": 25
                },
                "paint": {
                    "text-color": "#174a78",
                    "text-halo-color": "rgba(150, 190, 196, 0.6)",
                    "text-halo-width": 1.0
                }
            }),
            json!({
                "id": "district-names",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "place",
                "filter": [
                    "any",
                    ["==", ["get", "class"], "suburb"],
                    ["all", ["==", ["get", "class"], "quarter"], [">=", ["zoom"], 14]]
                ],
                "layout": {
                    "text-field": ["get", "name"],
                    "text-font": ["Noto Sans Bold"],
                    "text-transform": "uppercase",
                    "text-size": [
                        "interpolate", ["linear"], ["zoom"],
                        11, ["match", ["get", "class"], "suburb", 11, 10],
                        16, ["match", ["get", "class"], "suburb", 15, 12.5]
                    ],
                    "text-letter-spacing": 0.32,
                    "text-max-width": 9,
                    "text-padding": ["interpolate", ["linear"], ["zoom"], 12, 46, 16, 14]
                },
                "paint": {
                    "text-color": "#7b4a26",
                    "text-halo-color": "rgba(249, 243, 227, 0.85)",
                    "text-halo-width": 1.5,
                    "text-halo-blur": 0.5
                }
            }),
            json!({
                "id": "neighbourhood-names",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "place",
                "filter": ["==", ["get", "class"], "neighbourhood"],
                "minzoom": 15,
                "layout": {
                    "text-field": ["get", "name"],
                    "text-font": ["Noto Sans Italic"],
                    "text-size": ["interpolate", ["linear"], ["zoom"], 15, 12, 17, 14],
                    "text-letter-spacing": 0.08,
                    "text-max-width": 8,
                    "text-padding": 14
                },
                "paint": {
                    "text-color": "#7b4a26",
                    "text-halo-color": "rgba(249, 243, 227, 0.85)",
                    "text-halo-width": 1.3
                }
            }),
            json!({
                "id": "city-name",
                "type": "symbol",
                "source": "openmaptiles",
                "source-layer": "place",
                "filter": ["==", ["get", "class"], "city"],
                "maxzoom": 11.5,
                "layout": {
                    "text-field": ["get", "name"],
                    "text-font": ["Noto Sans Bold"],
                    "text-size": 20,
                    "text-letter-spacing": 0.45,
                    "text-transform": "uppercase"
                },
                "paint": {
                    "text-color": "#7b4a26",
                    "text-halo-color": "rgba(249, 243, 227, 0.85)",
                    "text-halo-width": 1.6
                }
            }),
        ]);

        json!({
            "version": 8,
            "name": "OpenFreeMap · Watercolor (London)",
            "glyphs": OPENFREEMAP_GLYPHS,
            "center": [-0.1122, 51.5063],
            "zoom": 14.2,
            "pitch": 55,
            "bearing": 75,
            "sky": {
                "sky-color": "#f9f3e3",
                "horizon-color": "#f9f3e3",
                "fog-color": "#f9f3e3",
                "fog-ground-blend": 0.5,
                "horizon-fog-blend": 0.8,
                "sky-horizon-blend": 0.8
            },
            "org.maplibre:targets": targets,
            "sources": {
                "openmaptiles": { "type": "vector", "url": OPENFREEMAP_TILES }
            },
            "layers": layers
        })
        .to_string()
    }

    fn reload(&self, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::LoadStyleJson { json: self.build_style_json(), dark: self.look != "watercolor" });
    }

    fn move_to_scene(&self, cx: &mut ProbeCx<'_>, animate: bool) {
        let (lat, lon, zoom, pitch, bearing) = if self.look == "watercolor" {
            (51.5063, -0.1122, 14.2, 55.0, 75.0) // London & River Thames
        } else {
            (35.6905, 139.7005, 14.2, 55.0, -25.0) // Shinjuku, Tokyo
        };
        if let Ok(center) = LatLng::new(lat, lon) {
            cx.camera(CameraUpdate {
                mode: if animate { CameraUpdateMode::Ease } else { CameraUpdateMode::Jump },
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(zoom),
                    pitch: Some(pitch),
                    bearing: Some(bearing),
                    ..Default::default()
                },
                animation: AnimationOptions::new(Duration::from_millis(if animate { 650 } else { 0 })),
                phase: GesturePhase::None,
            });
        }
    }
}

impl Probe for ImageEffectsProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "image-effects",
            title: "Neon & watercolor",
            icon: "sparkles",
            description: "Tokyo neon lights and London watercolor on live map tiles.",
            needs_tap: false,
            owns_style: true,
        }
    }

    fn controls(&self, _host: &HostState) -> Vec<Control> {
        let (spread_label, atmosphere_label) = if self.look == "watercolor" {
            ("Wash softness", "Paper & glazes")
        } else {
            ("Glow spread", "Outlines & vignette")
        };
        vec![
            Control::segmented(
                "look",
                "Look",
                &self.look,
                vec![SegmentOption::new("neon", "Neon"), SegmentOption::new("watercolor", "Watercolor")],
            ),
            Control::slider("spread", spread_label, self.spread, 4.0, 20.0, 1.0, " px"),
            Control::switch("atmosphere", atmosphere_label, self.atmosphere),
            Control::stat("source", "Live OpenFreeMap vector tiles (OpenStreetMap)"),
        ]
    }

    fn activate(&mut self, cx: &mut ProbeCx<'_>) {
        self.reload(cx);
        self.move_to_scene(cx, false);
    }

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        match (id, value) {
            ("look", ControlValue::String(v)) => {
                self.look = v;
                self.reload(cx);
                self.move_to_scene(cx, true);
            }
            ("spread", ControlValue::Number(v)) => {
                self.spread = v;
                self.reload(cx);
            }
            ("atmosphere", ControlValue::Bool(v)) => {
                self.atmosphere = v;
                self.reload(cx);
            }
            _ => {}
        }
    }
}
