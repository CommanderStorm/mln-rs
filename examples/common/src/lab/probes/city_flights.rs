//! Showcase: "City flights" (Camera API).
//!
//! Scenic flights between world landmarks with selectable camera motion
//! (Fly, Ease, Jump) and live-synced camera angle sliders.

use std::time::Duration;

use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_engine::geo::EdgeInsets;
use mln_style::geo::{LatLng, LatLngBounds};

use crate::lab::{
    CameraField, Control, ControlValue, HostState, LabEffect, PlaceItem, Probe, ProbeCx, ProbeMeta, SegmentOption,
};

pub(crate) struct CityFlightsProbe {
    motion: String,
    active_place: Option<String>,
}

impl Default for CityFlightsProbe {
    fn default() -> Self {
        Self { motion: "fly".to_owned(), active_place: None }
    }
}

impl CityFlightsProbe {
    fn jump_camera(cx: &mut ProbeCx<'_>, options: CameraOptions) {
        cx.camera(CameraUpdate {
            mode: CameraUpdateMode::Jump,
            camera: options,
            animation: AnimationOptions::default(),
            phase: GesturePhase::None,
        });
    }

    fn camera_mode(&self) -> (CameraUpdateMode, AnimationOptions, Option<u64>) {
        match self.motion.as_str() {
            "ease" => (CameraUpdateMode::Ease, AnimationOptions::new(Duration::from_millis(1200)), Some(1200)),
            "jump" => (CameraUpdateMode::Jump, AnimationOptions::default(), Some(0)),
            // Stock `fly_to`: lets the camera pick its own natural zoom-out arc and duration.
            _ => (CameraUpdateMode::Fly, AnimationOptions::default(), None),
        }
    }

    fn move_to(&self, cx: &mut ProbeCx<'_>, lat: f64, lon: f64, zoom: f64, pitch: f64, bearing: f64) {
        if let Ok(center) = LatLng::new(lat, lon) {
            let (mode, animation, _) = self.camera_mode();
            cx.camera(CameraUpdate {
                mode,
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(zoom),
                    pitch: Some(pitch),
                    bearing: Some(bearing),
                    roll: Some(0.0),
                    ..Default::default()
                },
                animation,
                phase: GesturePhase::None,
            });
        }
    }
}

impl Probe for CityFlightsProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "city-flights",
            title: "City flights",
            icon: "compass",
            description: "Fly between landmarks and adjust live camera angles.",
            needs_tap: false,
            owns_style: false,
        }
    }

    fn controls(&self, host: &HostState) -> Vec<Control> {
        let cam = host.camera;
        vec![
            Control::segmented(
                "motion",
                "Flight style",
                &self.motion,
                vec![
                    SegmentOption::new("fly", "Fly"),
                    SegmentOption::new("ease", "Ease"),
                    SegmentOption::new("jump", "Jump"),
                ],
            ),
            Control::places(
                "places",
                "Destinations",
                vec![
                    PlaceItem::new("manhattan", "Lower Manhattan", "New York · 3D skyline"),
                    PlaceItem::new("canyon", "Grand Canyon", "Arizona · 3D terrain"),
                    PlaceItem::new("tokyo", "Central Tokyo", "Japan · Urban skyline"),
                    PlaceItem::new("alps", "Matterhorn, Alps", "Switzerland · 3D ridges"),
                    PlaceItem::new("europe", "Western Europe", "Fit bounds"),
                ],
                self.active_place.clone(),
            ),
            Control::slider("pitch", "Tilt", cam.pitch, 0.0, 85.0, 1.0, "°").with_live(CameraField::Pitch),
            Control::slider("bearing", "Bearing", cam.bearing, -180.0, 180.0, 1.0, "°").with_live(CameraField::Bearing),
            Control::slider("roll", "Roll", cam.roll, -45.0, 45.0, 1.0, "°").with_live(CameraField::Roll),
            Control::slider("fov", "Field of view", cam.fov, 20.0, 70.0, 1.0, "°").with_live(CameraField::Fov),
            Control::switch("free-bearing", "Free bearing on globe", host.free_bearing),
        ]
    }

    fn activate(&mut self, _cx: &mut ProbeCx<'_>) {}

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        match (id, value) {
            ("motion", ControlValue::String(v)) => {
                self.motion = v;
            }
            ("places", ControlValue::String(place)) => {
                self.active_place = Some(place.clone());
                match place.as_str() {
                    "manhattan" => self.move_to(cx, 40.7082, -74.0112, 15.2, 62.0, 28.0),
                    "canyon" => {
                        cx.emit(LabEffect::LoadCatalogStyle("liberty-3d"));
                        self.move_to(cx, 36.1069, -112.1129, 12.2, 68.0, 35.0);
                    }
                    "tokyo" => self.move_to(cx, 35.6812, 139.7671, 13.6, 54.0, -22.0),
                    "alps" => {
                        cx.emit(LabEffect::LoadCatalogStyle("satellite-3d"));
                        self.move_to(cx, 45.9766, 7.6585, 12.5, 72.0, 210.0);
                    }
                    "europe" => {
                        if let (Ok(sw), Ok(ne)) = (LatLng::new(36.0, -10.0), LatLng::new(60.0, 26.0)) {
                            let (mode, _, duration_ms) = self.camera_mode();
                            cx.emit(LabEffect::FitBounds {
                                bounds: LatLngBounds::hull(sw, ne),
                                padding: EdgeInsets::new(48.0, 48.0, 48.0, 48.0),
                                mode,
                                duration_ms,
                            });
                        }
                    }
                    _ => {}
                }
            }
            ("pitch", ControlValue::Number(v)) => {
                Self::jump_camera(cx, CameraOptions { pitch: Some(v), ..Default::default() });
            }
            ("bearing", ControlValue::Number(v)) => {
                Self::jump_camera(cx, CameraOptions { bearing: Some(v), ..Default::default() });
            }
            ("roll", ControlValue::Number(v)) => {
                Self::jump_camera(cx, CameraOptions { roll: Some(v), ..Default::default() });
            }
            ("fov", ControlValue::Number(v)) => {
                Self::jump_camera(cx, CameraOptions { fov: Some(v), ..Default::default() });
            }
            ("free-bearing", ControlValue::Bool(on)) => {
                cx.emit(LabEffect::SetFreeBearing(on));
            }
            _ => {}
        }
    }
}
