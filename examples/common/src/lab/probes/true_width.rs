//! Showcase: "True-width streets" (`mln-rs-camera-scale`).
//!
//! Compares real OpenFreeMap (OpenStreetMap) road widths rendered with
//! `["/", width_m, ["org.maplibre.camera-scale"]]` against an honest
//! zoom-only exponential expression calibrated at 45° N. In Web Mercator,
//! ground meters per pixel scales with `cos(latitude)`, so a zoom-only
//! approximation is accurate near 45° N, +41% too wide near the Equator, and
//! −51% too narrow near the Arctic Circle, while `camera-scale` stays exact
//! everywhere.

use mln_camera_scale::CAMERA_SCALE_EXPRESSION;
use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_engine::geo::projection::Projection;
use mln_style::geo::LatLng;

use crate::lab::{Control, ControlValue, HostState, LabEffect, Probe, ProbeCx, ProbeMeta, SegmentOption};

/// Reference latitude for the honest zoom-only baseline expression.
const CALIBRATION_LAT_DEG: f64 = 45.0;

struct RoadClass {
    layer_id: &'static str,
    classes: &'static [&'static str],
    width_m: f64,
    color: &'static str,
}

/// Real OpenMapTiles `transportation` classes mapped to representative
/// curb-to-curb widths in meters.
const ROAD_CLASSES: &[RoadClass] = &[
    RoadClass { layer_id: "tw-service", classes: &["service", "path", "track"], width_m: 3.5, color: "#cbd5e1" },
    RoadClass { layer_id: "tw-minor", classes: &["minor"], width_m: 7.5, color: "#94a3b8" },
    RoadClass { layer_id: "tw-tertiary", classes: &["tertiary"], width_m: 11.0, color: "#f59e0b" },
    RoadClass { layer_id: "tw-secondary", classes: &["secondary"], width_m: 15.0, color: "#14b8a6" },
    RoadClass { layer_id: "tw-primary", classes: &["primary"], width_m: 20.0, color: "#0284c7" },
    RoadClass { layer_id: "tw-major", classes: &["motorway", "trunk"], width_m: 26.0, color: "#1d4ed8" },
];

struct CityPreset {
    id: &'static str,
    label: &'static str,
    lat: f64,
    lng: f64,
    zoom: f64,
}

/// Three real cities spanning Equator -> mid-latitude -> Arctic Circle.
const CITIES: &[CityPreset] = &[
    CityPreset { id: "singapore", label: "Singapore 1°", lat: 1.2838, lng: 103.8515, zoom: 16.0 },
    CityPreset { id: "turin", label: "Turin 45°", lat: 45.0703, lng: 7.6869, zoom: 16.0 },
    CityPreset { id: "tromso", label: "Tromsø 70°", lat: 69.6492, lng: 18.9553, zoom: 16.0 },
];

pub(crate) struct TrueWidthProbe {
    mode: String,
    city: String,
    scale_factor: f64,
}

impl Default for TrueWidthProbe {
    fn default() -> Self {
        Self { mode: "real".to_owned(), city: "singapore".to_owned(), scale_factor: 1.0 }
    }
}

impl TrueWidthProbe {
    fn width_expr(&self, road: &RoadClass) -> serde_json::Value {
        let meters = road.width_m * self.scale_factor;
        if self.mode == "zoom" {
            // Best-effort standard MapLibre expression without camera-scale:
            // exact at 45° N across zooms 10..20, distorted at other latitudes.
            let px_z10 = meters / Projection::meters_per_pixel_at_latitude(CALIBRATION_LAT_DEG, 10.0);
            let px_z20 = meters / Projection::meters_per_pixel_at_latitude(CALIBRATION_LAT_DEG, 20.0);
            serde_json::json!(["interpolate", ["exponential", 2], ["zoom"], 10, px_z10, 20, px_z20])
        } else {
            serde_json::json!(["/", meters, [CAMERA_SCALE_EXPRESSION]])
        }
    }

    pub(crate) fn build_style_json(&self) -> String {
        let mut layers = vec![
            serde_json::json!({
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#f4f5f7" }
            }),
            serde_json::json!({
                "id": "parks",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "park",
                "paint": { "fill-color": "#dcecd8" }
            }),
            serde_json::json!({
                "id": "water",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "water",
                "paint": { "fill-color": "#cfe2f3" }
            }),
            serde_json::json!({
                "id": "buildings-fill",
                "type": "fill",
                "source": "openmaptiles",
                "source-layer": "building",
                "paint": { "fill-color": "#e2e6ec" }
            }),
        ];

        // Opaque road fills avoid alpha-blending dark dots at vector segment joints.
        for road in ROAD_CLASSES {
            layers.push(serde_json::json!({
                "id": road.layer_id,
                "type": "line",
                "source": "openmaptiles",
                "source-layer": "transportation",
                "filter": ["in", ["get", "class"], ["literal", road.classes]],
                "layout": { "line-cap": "round", "line-join": "round" },
                "paint": {
                    "line-width": self.width_expr(road),
                    "line-color": road.color
                }
            }));
        }

        // Draw crisp building outlines above roads so oversized zoom-only roads
        // visibly spill past building footprints near the Equator.
        layers.push(serde_json::json!({
            "id": "buildings-outline",
            "type": "line",
            "source": "openmaptiles",
            "source-layer": "building",
            "paint": { "line-color": "#64748b", "line-width": 0.9, "line-opacity": 0.7 }
        }));

        layers.push(serde_json::json!({
            "id": "street-labels",
            "type": "symbol",
            "source": "openmaptiles",
            "source-layer": "transportation_name",
            "layout": {
                "symbol-placement": "line",
                "text-field": ["get", "name"],
                "text-font": ["Noto Sans Regular"],
                "text-size": 11,
                "text-max-angle": 30
            },
            "paint": {
                "text-color": "#141b24",
                "text-halo-color": "#f4f5f7",
                "text-halo-width": 1.6
            }
        }));

        serde_json::json!({
            "version": 8,
            "name": "OpenFreeMap · True-width",
            "glyphs": "https://tiles.openfreemap.org/fonts/{fontstack}/{range}.pbf",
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

    fn sync_widths(&self, cx: &ProbeCx<'_>) {
        for road in ROAD_CLASSES {
            cx.set_layer_property(road.layer_id, "line-width", &self.width_expr(road).to_string());
        }
    }

    fn jump_to_city(&self, cx: &mut ProbeCx<'_>) {
        let preset = CITIES.iter().find(|c| c.id == self.city).unwrap_or(&CITIES[0]);
        if let Ok(center) = LatLng::new(preset.lat, preset.lng) {
            cx.camera(CameraUpdate {
                mode: CameraUpdateMode::Jump,
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(preset.zoom),
                    pitch: Some(0.0),
                    bearing: Some(0.0),
                    ..Default::default()
                },
                animation: AnimationOptions::default(),
                phase: GesturePhase::None,
            });
        }
    }
}

impl Probe for TrueWidthProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "true-width",
            title: "True-width streets",
            icon: "ruler",
            description: "Real roads in physical meters vs a 45° N zoom approximation.",
            needs_tap: false,
            owns_style: true,
        }
    }

    fn controls(&self, host: &HostState) -> Vec<Control> {
        let lat = host.camera.latitude;
        let zoom = host.camera.zoom;
        let mpp = Projection::meters_per_pixel_at_latitude(lat, zoom);
        let ref_mpp = Projection::meters_per_pixel_at_latitude(CALIBRATION_LAT_DEG, zoom);
        // Zoom-only width in ground meters divided by true width in ground meters:
        // (width_m / ref_mpp) * mpp / width_m = mpp / ref_mpp.
        let zoom_err_pct = ((mpp / ref_mpp) - 1.0) * 100.0;
        let err_rounded = zoom_err_pct.round() as i32;
        let err_label = match err_rounded.cmp(&0) {
            std::cmp::Ordering::Greater => format!("+{err_rounded}% wide"),
            std::cmp::Ordering::Less => format!("{err_rounded}% narrow"),
            std::cmp::Ordering::Equal => "exact".to_owned(),
        };
        let hemi = if lat >= 0.0 { "N" } else { "S" };
        let mpp_str = if mpp >= 10.0 { format!("{mpp:.0}") } else { format!("{mpp:.2}") };

        vec![
            Control::segmented(
                "mode",
                "Road widths",
                &self.mode,
                vec![SegmentOption::new("real", "True meters"), SegmentOption::new("zoom", "Zoom (45° N)")],
            ),
            Control::segmented(
                "city",
                "Latitude",
                &self.city,
                CITIES.iter().map(|c| SegmentOption::new(c.id, c.label)).collect(),
            ),
            Control::slider_display(
                "scale",
                "Width multiplier",
                self.scale_factor,
                0.5,
                2.0,
                0.1,
                format!("{:.1}×", self.scale_factor),
            ),
            Control::stat(
                "scale-stat",
                format!(
                    "Live OpenFreeMap · {:.1}° {hemi} · 1 px = {mpp_str} m · Zoom (45° N) is {err_label}",
                    lat.abs()
                ),
            ),
        ]
    }

    fn activate(&mut self, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::LoadStyleJson { json: self.build_style_json(), dark: false });
        self.jump_to_city(cx);
    }

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        match (id, value) {
            ("mode", ControlValue::String(v)) => {
                self.mode = v;
                self.sync_widths(cx);
            }
            ("city", ControlValue::String(v)) => {
                self.city = v;
                self.jump_to_city(cx);
            }
            ("scale", ControlValue::Number(v)) => {
                self.scale_factor = v;
                self.sync_widths(cx);
            }
            _ => {}
        }
    }
}
