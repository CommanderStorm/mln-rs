//! Showcase: "Open now" (`mln-rs-opening-hours`).
//!
//! Real Amsterdam venues with authentic OpenStreetMap `opening_hours` rules.

use std::time::Duration;

use mln_engine::camera::{AnimationOptions, CameraOptions, CameraUpdate, CameraUpdateMode, GesturePhase};
use mln_opening_hours::IS_OPEN_NOW_EXPRESSION;
use mln_style::geo::LatLng;

use crate::lab::{
    Control, ControlValue, HostState, LabEffect, MapPopup, Probe, ProbeCx, ProbeMeta, QueryHit, SegmentOption, TapEvent,
};

const SOURCE_ID: &str = "lab-open-now-venues";
const CIRCLE_LAYER: &str = "lab-open-now-circles";
const LABEL_LAYER: &str = "lab-open-now-labels";

/// Monday 2024-01-08 00:00:00 UTC (a normal non-holiday week).
const MONDAY_MIDNIGHT_UNIX: i64 = 1_704_672_000;

const DAYS: [(&str, &str); 7] = [("0", "M"), ("1", "T"), ("2", "W"), ("3", "T"), ("4", "F"), ("5", "S"), ("6", "S")];

const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

struct Venue {
    name: &'static str,
    category: &'static str,
    hours: &'static str,
    lon: f64,
    lat: f64,
}

/// Frozen OpenStreetMap-derived sample of real Amsterdam venues (`ODbL`).
const VENUES: &[Venue] = &[
    Venue { name: "Rijksmuseum", category: "Museum", hours: "Mo-Su 09:00-17:00", lon: 4.8852, lat: 52.3600 },
    Venue {
        name: "Van Gogh Museum",
        category: "Museum",
        hours: "Mo-Th,Sa-Su 09:00-18:00; Fr 09:00-21:00",
        lon: 4.8811,
        lat: 52.3584,
    },
    Venue { name: "Anne Frank House", category: "Museum", hours: "Mo-Su 09:00-22:00", lon: 4.8840, lat: 52.3752 },
    Venue { name: "NEMO Science Museum", category: "Museum", hours: "Tu-Su 10:00-17:30", lon: 4.9123, lat: 52.3742 },
    Venue { name: "Eye Filmmuseum", category: "Cinema", hours: "Mo-Su 10:00-22:00", lon: 4.9009, lat: 52.3843 },
    Venue {
        name: "Winkel 43",
        category: "Café",
        hours: "Mo 07:00-01:00; Tu-Th 08:00-01:00; Fr 08:00-03:00; Sa 07:00-03:00; Su 10:00-01:00",
        lon: 4.8860,
        lat: 52.3795,
    },
    Venue {
        name: "Café Hoppe",
        category: "Bar",
        hours: "Mo-Th 08:00-01:00; Fr-Sa 08:00-02:00; Su 09:00-01:00",
        lon: 4.8898,
        lat: 52.3688,
    },
    Venue {
        name: "Bakkerij Wolf",
        category: "Bakery",
        hours: "Mo-Fr 07:30-16:00; Sa-Su 08:00-16:00",
        lon: 4.8856,
        lat: 52.3712,
    },
    Venue { name: "Fort Negen", category: "Bakery", hours: "We-Su 08:00-17:00", lon: 4.8648, lat: 52.3708 },
    Venue {
        name: "Noordermarkt",
        category: "Market",
        hours: "Mo 09:00-14:00; Sa 09:00-16:00",
        lon: 4.8865,
        lat: 52.3792,
    },
    Venue { name: "Albert Cuyp Market", category: "Market", hours: "Mo-Sa 09:00-17:00", lon: 4.8950, lat: 52.3558 },
    Venue {
        name: "Scheltema Books",
        category: "Bookshop",
        hours: "Mo-Sa 09:30-18:00; Th 09:30-21:00; Su 11:00-18:00",
        lon: 4.8925,
        lat: 52.3711,
    },
    Venue {
        name: "Foodhallen",
        category: "Food hall",
        hours: "Su-Th 12:00-23:00; Fr-Sa 12:00-00:00",
        lon: 4.8680,
        lat: 52.3670,
    },
    Venue { name: "Brouwerij 't IJ", category: "Brewery", hours: "Mo-Su 14:00-20:00", lon: 4.9264, lat: 52.3667 },
    Venue { name: "Paradiso", category: "Venue", hours: "Mo-Su 19:00-04:00", lon: 4.8839, lat: 52.3622 },
    Venue { name: "OLVG Apotheek", category: "Pharmacy", hours: "24/7", lon: 4.9209, lat: 52.3578 },
];

pub(crate) struct OpenNowProbe {
    /// 0 = Monday .. 6 = Sunday.
    day_index: u32,
    /// Minutes past midnight, 0..=1425 in 15-minute steps.
    minute_of_day: u32,
    playing: bool,
    elapsed_ms: f64,
}

impl Default for OpenNowProbe {
    fn default() -> Self {
        Self { day_index: 2, minute_of_day: 14 * 60 + 30, playing: false, elapsed_ms: 0.0 }
    }
}

impl OpenNowProbe {
    #[must_use]
    pub(crate) fn unix_seconds(&self) -> i64 {
        MONDAY_MIDNIGHT_UNIX + i64::from(self.day_index) * 86_400 + i64::from(self.minute_of_day) * 60
    }

    fn formatted_time(&self) -> String {
        format!("{:02}:{:02}", self.minute_of_day / 60, self.minute_of_day % 60)
    }

    fn day_name(&self) -> &'static str {
        DAY_NAMES.get(self.day_index as usize).copied().unwrap_or("Monday")
    }

    fn source_json() -> String {
        let features: Vec<serde_json::Value> = VENUES
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                serde_json::json!({
                    "type": "Feature",
                    "id": idx + 1,
                    "geometry": { "type": "Point", "coordinates": [v.lon, v.lat] },
                    "properties": {
                        "name": v.name,
                        "category": v.category,
                        "opening_hours": v.hours,
                    }
                })
            })
            .collect();
        serde_json::json!({
            "type": "geojson",
            "data": { "type": "FeatureCollection", "features": features }
        })
        .to_string()
    }

    fn attach(cx: &ProbeCx<'_>) {
        cx.remove_layer(LABEL_LAYER);
        cx.remove_layer(CIRCLE_LAYER);
        cx.remove_source(SOURCE_ID);

        cx.add_source_json(SOURCE_ID, &Self::source_json());

        let is_open = serde_json::json!([IS_OPEN_NOW_EXPRESSION, ["get", "opening_hours"]]);
        let circles = serde_json::json!({
            "id": CIRCLE_LAYER,
            "type": "circle",
            "source": SOURCE_ID,
            "paint": {
                "circle-radius": ["case", is_open, 8.5, 5.5],
                "circle-color": ["case", is_open, "#10b981", "#64748b"],
                "circle-opacity": ["case", is_open, 0.95, 0.45],
                "circle-stroke-width": ["case", is_open, 2.2, 1.2],
                "circle-stroke-color": "#ffffff"
            }
        })
        .to_string();
        cx.add_layer_json(&circles, None);

        let labels = serde_json::json!({
            "id": LABEL_LAYER,
            "type": "symbol",
            "source": SOURCE_ID,
            "layout": {
                "text-field": ["get", "name"],
                "text-font": ["Noto Sans Regular"],
                "text-size": ["case", is_open, 12, 10.5],
                "text-offset": [0, 1.35],
                "text-anchor": "top",
                "text-optional": true
            },
            "paint": {
                "text-color": ["case", is_open, "#065f46", "#64748b"],
                "text-opacity": ["case", is_open, 1.0, 0.55],
                "text-halo-color": "#ffffff",
                "text-halo-width": 1.6
            }
        })
        .to_string();
        cx.add_layer_json(&labels, None);
    }

    fn sync_clock(&self, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::SyncOpeningHoursClock(self.unix_seconds()));
    }
}

impl Probe for OpenNowProbe {
    fn meta(&self) -> ProbeMeta {
        ProbeMeta {
            id: "open-now",
            title: "Open now",
            icon: "clock",
            description: "Cafés, markets, and museums in Amsterdam at any hour.",
            needs_tap: true,
            owns_style: false,
        }
    }

    fn controls(&self, _host: &HostState) -> Vec<Control> {
        let status = format!(
            "Sampled OpenStreetMap hours · {} {} · {} places",
            self.day_name(),
            self.formatted_time(),
            VENUES.len()
        );
        vec![
            Control::segmented_compact(
                "day",
                "Day",
                self.day_index.to_string(),
                DAYS.iter().map(|(v, l)| SegmentOption::new(*v, *l)).collect(),
            ),
            Control::slider_display(
                "time",
                "Local time",
                f64::from(self.minute_of_day),
                0.0,
                1425.0,
                15.0,
                self.formatted_time(),
            ),
            Control::play("play", "Play time-lapse", "Pause time-lapse", self.playing),
            Control::stat("summary", status),
        ]
    }

    fn activate(&mut self, cx: &mut ProbeCx<'_>) {
        self.sync_clock(cx);
        Self::attach(cx);
        if let Ok(center) = LatLng::new(52.3695, 4.8920) {
            cx.camera(CameraUpdate {
                mode: CameraUpdateMode::Ease,
                camera: CameraOptions {
                    center: Some(center),
                    zoom: Some(13.2),
                    pitch: Some(0.0),
                    bearing: Some(0.0),
                    ..Default::default()
                },
                animation: AnimationOptions::new(Duration::from_millis(550)),
                phase: GesturePhase::None,
            });
        }
    }

    fn on_style_loaded(&mut self, cx: &mut ProbeCx<'_>) {
        self.sync_clock(cx);
        Self::attach(cx);
    }

    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>) {
        match (id, value) {
            ("day", ControlValue::String(v)) => {
                if let Ok(day) = v.parse::<u32>() {
                    self.day_index = day.min(6);
                    self.sync_clock(cx);
                }
            }
            ("time", ControlValue::Number(v)) => {
                self.minute_of_day = ((v / 15.0).round() as u32 * 15).min(1425);
                self.sync_clock(cx);
            }
            ("play", ControlValue::Trigger | ControlValue::Bool(_)) => {
                self.playing = !self.playing;
                self.elapsed_ms = 0.0;
            }
            _ => {}
        }
    }

    fn on_tap(&mut self, tap: TapEvent, cx: &mut ProbeCx<'_>) {
        cx.emit(LabEffect::QueryRenderedFeatures {
            screen: tap.screen,
            layers: Some(vec![CIRCLE_LAYER.to_owned(), LABEL_LAYER.to_owned()]),
        });
    }

    fn on_query_result(&mut self, tap: TapEvent, hits: &[QueryHit], cx: &mut ProbeCx<'_>) {
        let Some(hit) = hits.iter().find(|h| h.layer == CIRCLE_LAYER || h.layer == LABEL_LAYER) else {
            cx.set_popup(None);
            return;
        };
        let title = hit.prop("name").unwrap_or("Place").to_owned();
        let subtitle = hit.prop("category").unwrap_or("Venue").to_owned();
        let hours = hit.prop("opening_hours").unwrap_or("Unknown").to_owned();
        cx.set_popup(Some(MapPopup {
            screen_x: tap.screen.x,
            screen_y: tap.screen.y,
            title,
            subtitle,
            rows: vec![
                ("Hours".to_owned(), hours),
                ("Checked at".to_owned(), format!("{} {}", self.day_name(), self.formatted_time())),
            ],
        }));
    }

    fn needs_tick(&self) -> bool {
        self.playing
    }

    fn tick(&mut self, dt_ms: f64, cx: &mut ProbeCx<'_>) -> bool {
        self.elapsed_ms += dt_ms;
        if self.elapsed_ms >= 300.0 {
            self.elapsed_ms = 0.0;
            self.minute_of_day += 15;
            if self.minute_of_day >= 1440 {
                self.minute_of_day = 0;
                self.day_index = (self.day_index + 1) % 7;
            }
            self.sync_clock(cx);
            return true;
        }
        false
    }

    fn deactivate(&mut self, cx: &mut ProbeCx<'_>) {
        self.playing = false;
        cx.remove_layer(LABEL_LAYER);
        cx.remove_layer(CIRCLE_LAYER);
        cx.remove_source(SOURCE_ID);
    }
}
