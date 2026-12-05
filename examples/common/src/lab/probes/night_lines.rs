//! Showcase: "Night lines" (`mln-rs-image-process`).
//!
//! Real OpenFreeMap vector tiles routed through offscreen image-processing
//! targets for glowing Tokyo transit/expressways and luminous Stockholm
//! archipelago shorelines.

use std::time::Duration;

use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_image_process::LAYER_TYPE;
use mln_style::geo::LatLng;

use crate::lab::{Control, ControlValue, HostState, LabEffect, Probe, ProbeCx, ProbeMeta, SegmentOption};

const ACCENT_PRESETS: &[&str] = &["#f59e0b", "#38bdf8", "#ec4899", "#22c55e", "#a78bfa"];

pub(crate) struct NightLinesProbe {
    pub(crate) look: String,
    glow: f64,
    accent: String,
}

impl Default for NightLinesProbe {
    fn default() -> Self {
        Self { look: "neon".to_owned(), glow: 10.0, accent: "#f59e0b".to_owned() }
    }
}

impl NightLinesProbe {
    pub(crate) fn build_style_json(&self) -> String {
        let (targets, layers) = if self.look == "shorelines" {
            (
                serde_json::json!([
                    { "id": "water-mask", "precision": "standard" },
                    { "id": "water-glow", "precision": "standard" }
                ]),
                serde_json::json!([
                    { "id": "bg", "type": "background", "paint": { "background-color": "#09131d" } },
                    {
                        "id": "land-base",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "landcover",
                        "paint": { "fill-color": "#0d1b28", "fill-opacity": 0.7 }
                    },
                    {
                        "id": "water-fill",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "water",
                        "paint": { "fill-color": "#050b12" }
                    },
                    {
                        "id": "water-to-mask",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "water",
                        "org.maplibre:destination-target": "water-mask",
                        "paint": { "fill-color": "#ffffff" }
                    },
                    {
                        "id": "water-to-glow",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "water",
                        "org.maplibre:destination-target": "water-glow",
                        "paint": { "fill-color": "#ffffff" }
                    },
                    {
                        "id": "shore-outer",
                        "type": LAYER_TYPE,
                        "org.maplibre:source-target": "water-glow",
                        "org.maplibre:operations": [
                            { "type": "blur", "size": self.glow },
                            { "type": "combine", "target": "water-mask", "mode": "subtract" },
                            { "type": "color", "value": self.accent },
                            { "type": "opacity", "value": 0.85 }
                        ]
                    },
                    {
                        "id": "shore-ripple",
                        "type": LAYER_TYPE,
                        "org.maplibre:source-target": "water-glow",
                        "org.maplibre:operations": [
                            { "type": "blur", "size": (self.glow * 0.45).max(1.5) },
                            { "type": "threshold", "cutoff": 90 },
                            { "type": "combine", "target": "water-mask", "mode": "subtract" },
                            { "type": "color", "value": self.accent },
                            { "type": "opacity", "value": 0.45 }
                        ]
                    },
                    {
                        "id": "roads-subtle",
                        "type": "line",
                        "source": "openmaptiles",
                        "source-layer": "transportation",
                        "filter": ["in", ["get", "class"], ["literal", ["motorway", "trunk", "primary"]]],
                        "paint": { "line-color": "#24374a", "line-width": 1.1 }
                    }
                ]),
            )
        } else {
            (
                serde_json::json!([{ "id": "transit", "precision": "standard" }]),
                serde_json::json!([
                    { "id": "bg", "type": "background", "paint": { "background-color": "#0b1019" } },
                    {
                        "id": "water",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "water",
                        "paint": { "fill-color": "#060a10" }
                    },
                    {
                        "id": "parks",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "park",
                        "paint": { "fill-color": "#0f1924" }
                    },
                    {
                        "id": "buildings",
                        "type": "fill",
                        "source": "openmaptiles",
                        "source-layer": "building",
                        "paint": { "fill-color": "#131c2b", "fill-opacity": 0.8 }
                    },
                    {
                        "id": "local-streets",
                        "type": "line",
                        "source": "openmaptiles",
                        "source-layer": "transportation",
                        "filter": ["in", ["get", "class"], ["literal", ["secondary", "tertiary", "minor"]]],
                        "paint": { "line-color": "#1e293b", "line-width": 0.9 }
                    },
                    {
                        "id": "glow-source",
                        "type": "line",
                        "source": "openmaptiles",
                        "source-layer": "transportation",
                        "filter": ["in", ["get", "class"], ["literal", ["motorway", "trunk", "primary", "rail", "transit"]]],
                        "layout": { "line-cap": "round", "line-join": "round" },
                        "org.maplibre:destination-target": "transit",
                        "paint": {
                            "line-color": "#ffffff",
                            "line-width": [
                                "interpolate", ["linear"], ["zoom"],
                                10, 2.5,
                                14, 5.5
                            ]
                        }
                    },
                    {
                        "id": "glow-pass",
                        "type": LAYER_TYPE,
                        "org.maplibre:source-target": "transit",
                        "org.maplibre:operations": [
                            { "type": "blur", "size": self.glow },
                            { "type": "color", "value": self.accent },
                            { "type": "opacity", "value": 0.92 }
                        ]
                    },
                    {
                        "id": "road-cores",
                        "type": "line",
                        "source": "openmaptiles",
                        "source-layer": "transportation",
                        "filter": ["in", ["get", "class"], ["literal", ["motorway", "trunk", "primary", "rail", "transit"]]],
                        "layout": { "line-cap": "round", "line-join": "round" },
                        "paint": {
                            "line-color": "#fff8e7",
                            "line-opacity": 0.9,
                            "line-width": [
                                "interpolate", ["linear"], ["zoom"],
                                10, 0.8,
                                14, 1.8
                            ]
                        }
                    }
                ]),
            )
        };

        serde_json::json!({
            "version": 8,
            "name": "OpenFreeMap · Dark",
            "org.maplibre:targets": targets,
            "sources": {
                "openmaptiles": {
                    "type": "vector",
                    "url": "https://tiles.openfreemap.org/planet"
                }
            },
            "layers": layers
        })
        .to_string()
    }

    fn reload(&self, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::LoadStyleJson { json: self.build_style_json(), dark: true });
    }

    fn move_to_scene(&self, cx: &mut ProbeCx<'_>, animate: bool) {
        let (lat, lon, zoom) = if self.look == "shorelines" {
            (59.3293, 18.0686, 11.4) // Stockholm archipelago
        } else {
            (35.6762, 139.7503, 12.2) // Central Tokyo rail & expressways
        };
        if let Ok(center) = LatLng::new(lat, lon) {
            cx.camera(CameraUpdate {
                mode: if animate { CameraUpdateMode::Ease } else { CameraUpdateMode::Jump },
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(zoom),
                    pitch: Some(0.0),
                    bearing: Some(0.0),
                    ..Default::default()
                },
                animation: AnimationOptions::new(Duration::from_millis(if animate { 650 } else { 0 })),
                phase: GesturePhase::None,
            });
        }
    }
}

impl Probe for NightLinesProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "night-lines",
            title: "Night lines",
            icon: "sparkles",
            description: "Tokyo railways and Stockholm shores with live glow.",
            needs_tap: false,
            owns_style: true,
        }
    }

    fn controls(&self, _host: &HostState) -> Vec<Control> {
        vec![
            Control::segmented(
                "look",
                "Look",
                &self.look,
                vec![SegmentOption::new("neon", "Neon roads"), SegmentOption::new("shorelines", "Shorelines")],
            ),
            Control::slider("glow", "Glow spread", self.glow, 2.0, 26.0, 1.0, " px"),
            Control::swatches("accent", "Glow color", &self.accent, ACCENT_PRESETS),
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
                if self.look == "shorelines" && self.accent == "#f59e0b" {
                    self.accent = "#38bdf8".to_owned();
                } else if self.look == "neon" && self.accent == "#38bdf8" {
                    self.accent = "#f59e0b".to_owned();
                }
                self.reload(cx);
                self.move_to_scene(cx, true);
            }
            ("glow", ControlValue::Number(v)) => {
                self.glow = v;
                self.reload(cx);
            }
            ("accent", ControlValue::String(v)) => {
                self.accent = v;
                self.reload(cx);
            }
            _ => {}
        }
    }
}
