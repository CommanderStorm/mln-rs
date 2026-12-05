//! Showcase: "Floor plan" (`mln-rs-projections`: `org.maplibre.planar`).
//!
//! A 200 × 100 m multi-floor museum & transit hall plan drawn in flat meters.

use mln_engine::camera::{CameraOptions, CameraUpdate, CameraUpdateMode};
use mln_plugin::{CrsPoint, LatLng as PluginLatLng, ProjectionPlugin as _};
use mln_projections::{PLANAR_NAME, PlanarPlugin};
use mln_style::geo::LatLng;

use crate::lab::{
    Control, ControlValue, HostState, LabEffect, MapPopup, Probe, ProbeCx, ProbeMeta, SegmentOption, TapEvent,
};
use crate::{PLANAR_HEIGHT_METERS, PLANAR_WIDTH_METERS};

struct Room {
    name: &'static str,
    color: &'static str,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

const FLOORS: [(&str, &str); 4] = [("b1", "B1"), ("g", "G"), ("1", "1"), ("2", "2")];

fn floor_rooms(floor: &str) -> &'static [Room] {
    match floor {
        "b1" => &[
            Room { name: "Platform A (Eastbound)", color: "#dbeafe", x0: 14.0, y0: 14.0, x1: 186.0, y1: 36.0 },
            Room { name: "Transfer Concourse", color: "#f1f5f9", x0: 14.0, y0: 40.0, x1: 186.0, y1: 60.0 },
            Room { name: "Platform B (Westbound)", color: "#dbeafe", x0: 14.0, y0: 64.0, x1: 186.0, y1: 86.0 },
        ],
        "1" => &[
            Room { name: "Cartography Gallery", color: "#e0f2fe", x0: 14.0, y0: 14.0, x1: 86.0, y1: 56.0 },
            Room { name: "Maritime Charts", color: "#ede9fe", x0: 90.0, y0: 14.0, x1: 144.0, y1: 56.0 },
            Room { name: "Reading Room", color: "#fef3c7", x0: 148.0, y0: 14.0, x1: 186.0, y1: 56.0 },
            Room { name: "Mezzanine Walk", color: "#f1f5f9", x0: 14.0, y0: 60.0, x1: 186.0, y1: 86.0 },
        ],
        "2" => &[
            Room { name: "Roof Terrace", color: "#dcfce7", x0: 14.0, y0: 14.0, x1: 120.0, y1: 86.0 },
            Room { name: "Sky Café", color: "#fef3c7", x0: 124.0, y0: 14.0, x1: 186.0, y1: 52.0 },
            Room { name: "Observatory Deck", color: "#e0e7ff", x0: 124.0, y0: 56.0, x1: 186.0, y1: 86.0 },
        ],
        _ => &[
            Room { name: "Main Atrium", color: "#dbeafe", x0: 14.0, y0: 14.0, x1: 96.0, y1: 62.0 },
            Room { name: "Ticket Hall", color: "#fef3c7", x0: 100.0, y0: 14.0, x1: 186.0, y1: 42.0 },
            Room { name: "Museum Shop", color: "#dcfce7", x0: 100.0, y0: 46.0, x1: 148.0, y1: 86.0 },
            Room { name: "Café", color: "#fce7f3", x0: 152.0, y0: 46.0, x1: 186.0, y1: 86.0 },
            Room { name: "South Courtyard", color: "#e2e8f0", x0: 14.0, y0: 66.0, x1: 96.0, y1: 86.0 },
        ],
    }
}

pub(crate) struct FloorPlanProbe {
    floor: String,
    planar: PlanarPlugin,
}

impl Default for FloorPlanProbe {
    fn default() -> Self {
        Self { floor: "g".to_owned(), planar: PlanarPlugin::new(PLANAR_WIDTH_METERS, PLANAR_HEIGHT_METERS) }
    }
}

impl FloorPlanProbe {
    fn meter_to_lnglat(&self, x: f64, y: f64) -> [f64; 2] {
        let ll = self.planar.inverse(CrsPoint { x, y }).unwrap_or(PluginLatLng { latitude: 0.0, longitude: 0.0 });
        [ll.longitude, ll.latitude]
    }

    pub(crate) fn build_style_json(&self) -> String {
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![
                self.meter_to_lnglat(x0, y0),
                self.meter_to_lnglat(x1, y0),
                self.meter_to_lnglat(x1, y1),
                self.meter_to_lnglat(x0, y1),
                self.meter_to_lnglat(x0, y0),
            ]
        };

        let rooms = floor_rooms(&self.floor);
        let room_features: Vec<serde_json::Value> = rooms
            .iter()
            .map(|r| {
                serde_json::json!({
                    "type": "Feature",
                    "geometry": { "type": "Polygon", "coordinates": [rect(r.x0, r.y0, r.x1, r.y1)] },
                    "properties": { "name": r.name, "color": r.color }
                })
            })
            .collect();

        let label_features: Vec<serde_json::Value> = rooms
            .iter()
            .map(|r| {
                let cx = f64::midpoint(r.x0, r.x1);
                let cy = f64::midpoint(r.y0, r.y1);
                serde_json::json!({
                    "type": "Feature",
                    "geometry": { "type": "Point", "coordinates": self.meter_to_lnglat(cx, cy) },
                    "properties": { "name": r.name }
                })
            })
            .collect();

        let mut grid_features = Vec::new();
        for x in (0..=200).step_by(20) {
            grid_features.push(serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "LineString", "coordinates": [self.meter_to_lnglat(f64::from(x), 0.0), self.meter_to_lnglat(f64::from(x), 100.0)] },
                "properties": {}
            }));
        }
        for y in (0..=100).step_by(20) {
            grid_features.push(serde_json::json!({
                "type": "Feature",
                "geometry": { "type": "LineString", "coordinates": [self.meter_to_lnglat(0.0, f64::from(y)), self.meter_to_lnglat(200.0, f64::from(y))] },
                "properties": {}
            }));
        }

        serde_json::json!({
            "version": 8,
            "name": "Planar · 200 × 100 m",
            "glyphs": "https://tiles.openfreemap.org/fonts/{fontstack}/{range}.pbf",
            "projection": { "type": PLANAR_NAME },
            "sources": {
                "shell": {
                    "type": "geojson",
                    "data": {
                        "type": "Feature",
                        "geometry": { "type": "Polygon", "coordinates": [rect(6.0, 6.0, 194.0, 94.0)] },
                        "properties": {}
                    }
                },
                "grid": { "type": "geojson", "data": { "type": "FeatureCollection", "features": grid_features } },
                "rooms": { "type": "geojson", "data": { "type": "FeatureCollection", "features": room_features } },
                "labels": { "type": "geojson", "data": { "type": "FeatureCollection", "features": label_features } }
            },
            "layers": [
                { "id": "bg", "type": "background", "paint": { "background-color": "#f8fafc" } },
                { "id": "grid", "type": "line", "source": "grid", "paint": { "line-color": "#e2e8f0", "line-width": 1 } },
                { "id": "shell-fill", "type": "fill", "source": "shell", "paint": { "fill-color": "#ffffff" } },
                { "id": "shell-wall", "type": "line", "source": "shell", "paint": { "line-color": "#1e293b", "line-width": 3 } },
                { "id": "rooms-fill", "type": "fill", "source": "rooms", "paint": { "fill-color": ["get", "color"] } },
                { "id": "rooms-outline", "type": "line", "source": "rooms", "paint": { "line-color": "#475569", "line-width": 1.6 } },
                {
                    "id": "room-labels",
                    "type": "symbol",
                    "source": "labels",
                    "layout": {
                        "text-field": ["get", "name"],
                        "text-font": ["Noto Sans Regular"],
                        "text-size": 12.5,
                        "text-allow-overlap": true
                    },
                    "paint": { "text-color": "#0f172a", "text-halo-color": "#ffffff", "text-halo-width": 1.6 }
                }
            ]
        })
        .to_string()
    }

    fn reload(&self, cx: &mut ProbeCx<'_>, reset_camera: bool) {
        cx.emit(LabEffect::SetProjection(None));
        cx.emit(LabEffect::LoadStyleJson { json: self.build_style_json(), dark: false });
        if reset_camera {
            // Frame the entire 200 × 100 m plan cleanly in the open canvas to the right of the Sheet.
            let center = self.meter_to_lnglat(PLANAR_WIDTH_METERS * 0.28, PLANAR_HEIGHT_METERS * 0.5);
            if let Ok(lat_lng) = LatLng::new(center[1], center[0]) {
                cx.camera(CameraUpdate {
                    mode: CameraUpdateMode::Jump,
                    camera: CameraOptions {
                        center: Some(lat_lng),
                        zoom: Some(0.85),
                        bearing: Some(0.0),
                        pitch: Some(0.0),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            }
        }
    }
}

impl Probe for FloorPlanProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "floor-plan",
            title: "Floor plan",
            icon: "building-2",
            description: "A 200 × 100 m indoor building plan in flat meters.",
            needs_tap: true,
            owns_style: true,
        }
    }

    fn controls(&self, _host: &HostState) -> Vec<Control> {
        vec![
            Control::segmented_compact(
                "floor",
                "Level",
                &self.floor,
                FLOORS.iter().map(|(v, l)| SegmentOption::new(*v, *l)).collect(),
            ),
            Control::stat("hint", "Sample indoor plan · 20 m grid · Tap any room"),
        ]
    }

    fn activate(&mut self, cx: &mut ProbeCx<'_>) {
        self.reload(cx, true);
    }

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        if let ("floor", ControlValue::String(v)) = (id, value) {
            self.floor = v;
            cx.set_popup(None);
            self.reload(cx, false);
        }
    }

    fn on_tap(&mut self, tap: TapEvent, cx: &mut ProbeCx<'_>) {
        let Some(pos) = tap.lng_lat else { return };
        if let Some(pt) = self.planar.forward(PluginLatLng { latitude: pos.latitude(), longitude: pos.longitude() }) {
            let room = floor_rooms(&self.floor)
                .iter()
                .find(|r| pt.x >= r.x0 && pt.x <= r.x1 && pt.y >= r.y0 && pt.y <= r.y1)
                .map_or("Corridor / outside", |r| r.name);
            let floor_label = FLOORS.iter().find(|(k, _)| *k == self.floor).map_or("G", |(_, l)| *l);
            cx.set_popup(Some(MapPopup {
                screen_x: tap.screen.x,
                screen_y: tap.screen.y,
                title: room.to_owned(),
                subtitle: format!("Level {floor_label}"),
                rows: vec![("Position".to_owned(), format!("x = {:.1} m, y = {:.1} m", pt.x, pt.y))],
            }));
        }
    }

    fn deactivate(&mut self, cx: &mut ProbeCx<'_>) {
        // Return to Amsterdam so closing the non-geographic planar showcase
        // doesn't leave the map stranded at (0°, 0°) in the Atlantic.
        if let Ok(center) = LatLng::new(52.37, 4.89) {
            cx.camera(CameraUpdate {
                mode: CameraUpdateMode::Jump,
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(13.0),
                    bearing: Some(0.0),
                    pitch: Some(0.0),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
    }
}
