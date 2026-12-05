//! Showcase: "Street names" (`mln-rs-regex`).
//!
//! Real OpenFreeMap (OpenStreetMap) street labels rewritten live with
//! `org.maplibre.regex-replace` and highlighted with `org.maplibre.regex-match`
//! anywhere on Earth.

use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_regex::{REGEX_MATCH_EXPRESSION, REGEX_REPLACE_EXPRESSION};
use mln_style::geo::LatLng;

use crate::lab::{Control, ControlValue, HostState, LabEffect, Probe, ProbeCx, ProbeMeta, SegmentOption};

const HIGHLIGHT_LAYER: &str = "sn-match-lines";
const LABEL_LAYER: &str = "sn-street-labels";

pub(crate) struct StreetNamesProbe {
    naming: String,
    query: String,
}

impl Default for StreetNamesProbe {
    fn default() -> Self {
        Self { naming: "short".to_owned(), query: "Avenue|Boulevard".to_owned() }
    }
}

impl StreetNamesProbe {
    fn active_pattern(&self) -> String {
        let trimmed = self.query.trim();
        if trimmed.is_empty() { "^$".to_owned() } else { format!("(?i){trimmed}") }
    }

    fn label_expr(&self) -> serde_json::Value {
        let base = serde_json::json!(["coalesce", ["get", "name"], ""]);
        if self.naming == "short" {
            serde_json::json!([
                REGEX_REPLACE_EXPRESSION,
                [
                    REGEX_REPLACE_EXPRESSION,
                    [
                        REGEX_REPLACE_EXPRESSION,
                        [
                            REGEX_REPLACE_EXPRESSION,
                            [REGEX_REPLACE_EXPRESSION, base, "\\bStreet$", "St"],
                            "\\bAvenue$",
                            "Ave"
                        ],
                        "\\bBoulevard$",
                        "Blvd"
                    ],
                    "\\bRoad$",
                    "Rd"
                ],
                "\\bDrive$",
                "Dr"
            ])
        } else {
            base
        }
    }

    fn match_expr(&self) -> serde_json::Value {
        serde_json::json!([REGEX_MATCH_EXPRESSION, ["coalesce", ["get", "name"], ""], self.active_pattern()])
    }

    fn line_color_expr(&self) -> serde_json::Value {
        serde_json::json!(["case", self.match_expr(), "#0F5C99", "rgba(100, 116, 139, 0.0)"])
    }

    fn line_width_expr(&self) -> serde_json::Value {
        serde_json::json!(["case", self.match_expr(), 5.5, 0.0])
    }

    fn text_color_expr(&self) -> serde_json::Value {
        serde_json::json!(["case", self.match_expr(), "#0F5C99", "#526071"])
    }

    fn text_size_expr(&self) -> serde_json::Value {
        serde_json::json!(["case", self.match_expr(), 13.0, 11.0])
    }

    pub(crate) fn build_style_json(&self) -> String {
        serde_json::json!({
            "version": 8,
            "name": "OpenFreeMap · Streets",
            "glyphs": "https://tiles.openfreemap.org/fonts/{fontstack}/{range}.pbf",
            "sources": {
                "openmaptiles": {
                    "type": "vector",
                    "url": "https://tiles.openfreemap.org/planet"
                }
            },
            "layers": [
                {
                    "id": "bg",
                    "type": "background",
                    "paint": { "background-color": "#f4f5f7" }
                },
                {
                    "id": "parks",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "park",
                    "paint": { "fill-color": "#e2efe0" }
                },
                {
                    "id": "water",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "water",
                    "paint": { "fill-color": "#cfe2f3" }
                },
                {
                    "id": "buildings",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "building",
                    "paint": { "fill-color": "#e7ebf0" }
                },
                {
                    "id": "roads-base",
                    "type": "line",
                    "source": "openmaptiles",
                    "source-layer": "transportation",
                    "layout": { "line-cap": "round", "line-join": "round" },
                    "paint": {
                        "line-color": "#ffffff",
                        "line-width": ["interpolate", ["linear"], ["zoom"], 12, 1.5, 16, 7.5]
                    }
                },
                {
                    "id": HIGHLIGHT_LAYER,
                    "type": "line",
                    "source": "openmaptiles",
                    "source-layer": "transportation_name",
                    "layout": { "line-cap": "round", "line-join": "round" },
                    "paint": {
                        "line-color": self.line_color_expr(),
                        "line-width": self.line_width_expr(),
                        "line-opacity": 0.72
                    }
                },
                {
                    "id": LABEL_LAYER,
                    "type": "symbol",
                    "source": "openmaptiles",
                    "source-layer": "transportation_name",
                    "layout": {
                        "symbol-placement": "line",
                        "text-field": self.label_expr(),
                        "text-font": ["Noto Sans Bold"],
                        "text-size": self.text_size_expr(),
                        "text-max-angle": 30
                    },
                    "paint": {
                        "text-color": self.text_color_expr(),
                        "text-halo-color": "#ffffff",
                        "text-halo-width": 2.0
                    }
                }
            ]
        })
        .to_string()
    }

    fn update_styles(&self, cx: &ProbeCx<'_>) {
        cx.set_layer_property(HIGHLIGHT_LAYER, "line-color", &self.line_color_expr().to_string());
        cx.set_layer_property(HIGHLIGHT_LAYER, "line-width", &self.line_width_expr().to_string());
        cx.set_layer_property(LABEL_LAYER, "text-field", &self.label_expr().to_string());
        cx.set_layer_property(LABEL_LAYER, "text-color", &self.text_color_expr().to_string());
        cx.set_layer_property(LABEL_LAYER, "text-size", &self.text_size_expr().to_string());
    }
}

impl Probe for StreetNamesProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "street-names",
            title: "Street names",
            icon: "search",
            description: "Abbreviate real street labels or highlight by search.",
            needs_tap: false,
            owns_style: true,
        }
    }

    fn controls(&self, _host: &HostState) -> Vec<Control> {
        let stat = if self.query.trim().is_empty() {
            "Live OpenFreeMap street labels · Type to highlight".to_owned()
        } else {
            format!("Live OpenFreeMap streets · matching \"{}\"", self.query.trim())
        };
        vec![
            Control::segmented(
                "naming",
                "Label style",
                &self.naming,
                vec![SegmentOption::new("full", "Market Street"), SegmentOption::new("short", "Market St")],
            ),
            Control::search("query", "Find streets", &self.query, "e.g. Avenue|Boulevard or ^M"),
            Control::stat("status", stat),
        ]
    }

    fn activate(&mut self, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::LoadStyleJson { json: self.build_style_json(), dark: false });
        if let Ok(center) = LatLng::new(37.7885, -122.4085) {
            cx.camera(CameraUpdate {
                mode: CameraUpdateMode::Jump,
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(14.5),
                    pitch: Some(0.0),
                    bearing: Some(0.0),
                    ..Default::default()
                },
                animation: AnimationOptions::default(),
                phase: GesturePhase::None,
            });
        }
    }

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        match (id, value) {
            ("naming", ControlValue::String(v)) => {
                self.naming = v;
                self.update_styles(cx);
            }
            ("query", ControlValue::String(v)) => {
                self.query = v;
                self.update_styles(cx);
            }
            _ => {}
        }
    }
}
