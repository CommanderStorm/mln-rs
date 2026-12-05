//! Schema-driven Showcase & Tools core shared by the web (React/Tailwind/Radix)
//! and desktop (`egui`) apps.
//!
//! Each showcase declares its controls through [`ControlKind`]. Hosts render
//! [`LabSnapshot`] generically and forward user actions back into [`Lab`].

mod overlays;
mod probes;
mod schema;

use mln_engine::camera::{CameraUpdate, CameraUpdateMode};
use mln_engine::geo::{EdgeInsets, ScreenCoordinate};
use mln_engine::gestures::{GestureAnchor, GestureOptions};
use mln_engine::map::CameraChange;
use mln_runtime::Map;
use mln_style::error::Error;
use mln_style::geo::LatLngBounds;

pub use self::overlays::apply_tool_overlays;
pub use self::schema::{
    ActiveProbeSnapshot, CameraField, Control, ControlKind, ControlValue, HostState, LabSnapshot, LiveCamera, MapPopup,
    PlaceItem, ProbeListItem, ProbeMeta, QueryHit, SegmentOption, SegmentStyle, TapEvent, ToolState, popup_from_hits,
};

/// Host-level side effects emitted by [`Lab`] methods.
#[derive(Clone, Debug)]
pub enum LabEffect {
    /// Load a showcase-owned standalone style JSON.
    LoadStyleJson { json: String, dark: bool },
    /// Load a named style from `examples/styles.json` (e.g. `"liberty-3d"`).
    LoadCatalogStyle(&'static str),
    /// Restore the user's selected catalog style after leaving a style-owning showcase.
    RestoreCatalogStyle,
    /// Move the map camera programmatically (`CameraChangeSource::Command`).
    Camera(Box<CameraUpdate>),
    /// Fit camera to geographic bounds with padding, motion mode, and optional animation duration.
    FitBounds { bounds: LatLngBounds, padding: EdgeInsets, mode: CameraUpdateMode, duration_ms: Option<u64> },
    /// Override the map projection (`None` reverts to the style's own).
    SetProjection(Option<String>),
    /// Toggle globe free bearing.
    SetFreeBearing(bool),
    /// Toggle center-anchored zoom/rotation gestures (used while following a live puck).
    SetCenterAnchoredZoom(bool),
    /// Sync `OpeningHoursClock` across map + tile workers and invalidate `org.maplibre.is-open-now`.
    SyncOpeningHoursClock(i64),
    /// Run `RenderSession::query_rendered_features` and feed results back to [`Lab::on_query_result`].
    QueryRenderedFeatures { screen: ScreenCoordinate, layers: Option<Vec<String>> },
}

/// Context passed into `Probe` hooks to mutate the live map and queue [`LabEffect`]s.
pub(crate) struct ProbeCx<'a> {
    map: &'a Map,
    effects: &'a mut Vec<LabEffect>,
    popup: &'a mut Option<MapPopup>,
}

impl ProbeCx<'_> {
    pub(crate) fn emit(&mut self, effect: LabEffect) {
        self.effects.push(effect);
    }

    pub(crate) fn camera(&mut self, update: CameraUpdate) {
        self.effects.push(LabEffect::Camera(Box::new(update)));
    }

    pub(crate) fn set_popup(&mut self, popup: Option<MapPopup>) {
        *self.popup = popup;
    }

    pub(crate) fn add_source_json(&self, id: &str, json: &str) {
        log_sent(self.map.add_style_source_json(id, json));
    }

    pub(crate) fn remove_source(&self, id: &str) {
        log_sent(self.map.remove_style_source(id));
    }

    pub(crate) fn add_layer_json(&self, json: &str, before: Option<&str>) {
        log_sent(self.map.add_style_layer_json(json, before.map(str::to_owned)));
    }

    pub(crate) fn remove_layer(&self, id: &str) {
        log_sent(self.map.remove_style_layer(id));
    }

    pub(crate) fn set_layer_property(&self, layer_id: &str, property: &str, value_json: &str) {
        log_sent(self.map.set_style_layer_property(layer_id, property, value_json));
    }
}

pub(super) fn log_sent<T: Send + 'static>(result: Result<mln_runtime::Completion<T>, Error>) {
    if let Err(err) = result {
        tracing::debug!(target: "mln_example::lab", error = %err.message, "map command rejected");
    }
}

/// One self-contained interactive showcase.
pub(crate) trait Probe: Send {
    fn meta(&self) -> ProbeMeta;
    fn controls(&self, host: &HostState) -> Vec<Control>;

    /// Called when the showcase becomes active.
    fn activate(&mut self, cx: &mut ProbeCx<'_>);

    /// Called whenever a style finishes loading while this showcase is active.
    fn on_style_loaded(&mut self, _cx: &mut ProbeCx<'_>) {}

    /// Called when the user changes one of this showcase's controls.
    fn on_control(&mut self, id: &str, value: ControlValue, cx: &mut ProbeCx<'_>);

    /// Called when the user taps the map and `meta().needs_tap` is true.
    fn on_tap(&mut self, _tap: TapEvent, _cx: &mut ProbeCx<'_>) {}

    /// Called when a `QueryRenderedFeatures` effect initiated by this showcase finishes.
    fn on_query_result(&mut self, _tap: TapEvent, _hits: &[QueryHit], _cx: &mut ProbeCx<'_>) {}

    /// Returns true while this showcase wants periodic [`tick`](Self::tick) calls.
    fn needs_tick(&self) -> bool {
        false
    }

    /// Periodic update for animated showcases. Returns `true` if UI controls changed.
    fn tick(&mut self, _dt_ms: f64, _cx: &mut ProbeCx<'_>) -> bool {
        false
    }

    /// Called when the map reports a camera change (e.g. a user pan gesture).
    /// Returns `true` if UI controls changed.
    fn on_camera_change(&mut self, _change: CameraChange, _cx: &mut ProbeCx<'_>) -> bool {
        false
    }

    /// Called when switching away from this showcase.
    fn deactivate(&mut self, _cx: &mut ProbeCx<'_>) {}
}

/// Top-level Showcase & Tools controller owned by both web and desktop hosts.
pub struct Lab {
    probes: Vec<Box<dyn Probe>>,
    active: Option<usize>,
    tools: ToolState,
    host: HostState,
    popup: Option<MapPopup>,
    last_tap: Option<TapEvent>,
    /// Camera update deferred until a restored catalog style finishes loading
    /// (e.g. leaving a custom planar projection for Mercator).
    pending_camera: Option<Box<CameraUpdate>>,
    /// Incremented whenever UI-visible state changes so hosts can diff cheaply.
    revision: u64,
}

impl Default for Lab {
    fn default() -> Self {
        Self::new()
    }
}

impl Lab {
    #[must_use]
    pub fn new() -> Self {
        Self {
            probes: probes::all_probes(),
            active: None,
            tools: ToolState::default(),
            host: HostState::default(),
            popup: None,
            last_tap: None,
            pending_camera: None,
            revision: 1,
        }
    }

    /// Monotonically increasing revision bumped on every UI-visible state change.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// ID of the active showcase, if any.
    #[must_use]
    pub fn active_probe_id(&self) -> Option<&'static str> {
        self.active.and_then(|idx| self.probes.get(idx)).map(|p| p.meta().id)
    }

    /// Whether the active showcase owns the style document (vs patching the catalog style).
    #[must_use]
    pub fn active_owns_style(&self) -> bool {
        self.active.and_then(|idx| self.probes.get(idx)).is_some_and(|p| p.meta().owns_style)
    }

    /// Whether any showcase wants periodic `tick()` calls right now.
    #[must_use]
    pub fn needs_tick(&self) -> bool {
        self.active.and_then(|idx| self.probes.get(idx)).is_some_and(|p| p.needs_tick())
    }

    /// Updates host-mirrored state (`free_bearing`).
    pub fn set_free_bearing(&mut self, free_bearing: bool) {
        if self.host.free_bearing != free_bearing {
            self.host.free_bearing = free_bearing;
            self.revision += 1;
        }
    }

    /// Updates the live camera without bumping snapshot revision on every drag
    /// frame; bumps revision only when `true-width` shows a scale readout that
    /// visibly changed.
    pub fn set_live_camera(&mut self, camera: LiveCamera) {
        let prev_zoom_tenth = (self.host.camera.zoom * 10.0).round() as i32;
        let next_zoom_tenth = (camera.zoom * 10.0).round() as i32;
        let prev_lat_deg = self.host.camera.latitude.round() as i32;
        let next_lat_deg = camera.latitude.round() as i32;
        self.host.camera = camera;
        if (prev_zoom_tenth != next_zoom_tenth || prev_lat_deg != next_lat_deg)
            && self.active_probe_id() == Some("true-width")
        {
            self.revision += 1;
        }
    }

    /// Dismisses the anchored map popup.
    pub fn clear_popup(&mut self) {
        if self.popup.take().is_some() {
            self.revision += 1;
        }
    }

    /// Returns a snapshot of the Showcase & Tools UI for rendering or JSON serialization.
    #[must_use]
    pub fn snapshot(&self) -> LabSnapshot {
        let showcases = self
            .probes
            .iter()
            .map(|probe| {
                let meta = probe.meta();
                ProbeListItem {
                    id: meta.id.to_owned(),
                    title: meta.title.to_owned(),
                    icon: meta.icon.to_owned(),
                    description: meta.description.to_owned(),
                }
            })
            .collect();
        let active = self.active.and_then(|idx| self.probes.get(idx)).map(|probe| {
            let meta = probe.meta();
            ActiveProbeSnapshot {
                id: meta.id.to_owned(),
                title: meta.title.to_owned(),
                icon: meta.icon.to_owned(),
                description: meta.description.to_owned(),
                controls: probe.controls(&self.host),
                needs_tap: meta.needs_tap,
                owns_style: meta.owns_style,
            }
        });
        LabSnapshot { showcases, active, tools: self.tools, popup: self.popup.clone() }
    }

    /// Activates the showcase with `id`, or stops the active showcase for `None`.
    pub fn select_probe(&mut self, id: Option<&str>, map: &Map) -> Vec<LabEffect> {
        let next = id.and_then(|target| self.probes.iter().position(|p| p.meta().id == target));
        if next == self.active {
            return Vec::new();
        }
        let mut effects = Vec::new();
        let prev_owned_style = self.active_owns_style();
        self.popup = None;
        self.pending_camera = None;
        let mut deactivate_effects = Vec::new();
        if let Some(prev) = self.active.take()
            && let Some(probe) = self.probes.get_mut(prev)
        {
            let mut cx = ProbeCx { map, effects: &mut deactivate_effects, popup: &mut self.popup };
            probe.deactivate(&mut cx);
        }

        self.active = next;
        let next_owns_style = self.active_owns_style();
        if prev_owned_style && !next_owns_style {
            // Defer deactivate camera jumps until the catalog style's projection
            // replaces the outgoing showcase's custom projection (e.g. planar).
            for effect in deactivate_effects {
                if let LabEffect::Camera(update) = effect {
                    if self.active.is_none() {
                        self.pending_camera = Some(update);
                    }
                } else {
                    effects.push(effect);
                }
            }
            effects.push(LabEffect::RestoreCatalogStyle);
        } else {
            effects.extend(deactivate_effects);
        }

        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
        {
            let mut activate_effects = Vec::new();
            let mut cx = ProbeCx { map, effects: &mut activate_effects, popup: &mut self.popup };
            probe.activate(&mut cx);
            if prev_owned_style && !next_owns_style {
                for effect in activate_effects {
                    if let LabEffect::Camera(update) = effect {
                        self.pending_camera = Some(update);
                    } else {
                        effects.push(effect);
                    }
                }
            } else {
                effects.extend(activate_effects);
            }
        }

        self.revision += 1;
        effects
    }

    /// Stops a style-owning showcase because the host is loading a different
    /// style directly. Drops the outgoing showcase's `RestoreCatalogStyle` and
    /// deactivate camera reset, and optionally defers `next_camera` until the
    /// replacement style loads (so a planar showcase projection cannot clamp it).
    pub fn dismiss_style_probe(&mut self, map: &Map, next_camera: Option<CameraUpdate>) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        self.popup = None;
        self.pending_camera = next_camera.map(Box::new);
        let mut deactivate_effects = Vec::new();
        if let Some(prev) = self.active.take()
            && let Some(probe) = self.probes.get_mut(prev)
        {
            let mut cx = ProbeCx { map, effects: &mut deactivate_effects, popup: &mut self.popup };
            probe.deactivate(&mut cx);
        }
        for effect in deactivate_effects {
            if !matches!(effect, LabEffect::Camera(_) | LabEffect::RestoreCatalogStyle) {
                effects.push(effect);
            }
        }
        self.revision += 1;
        effects
    }

    /// Forwards a control change to the active showcase.
    pub fn set_control(&mut self, id: &str, value: ControlValue, map: &Map) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
        {
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            probe.on_control(id, value, &mut cx);
            self.revision += 1;
        }
        effects
    }

    /// Toggles one of the developer tools (`tile-grid`, `label-boxes`, `inspect`).
    pub fn set_tool(&mut self, id: &str, on: bool, map: &Map) -> Vec<LabEffect> {
        let changed = match id {
            "tile-grid" if self.tools.tile_grid != on => {
                self.tools.tile_grid = on;
                true
            }
            "label-boxes" if self.tools.label_boxes != on => {
                self.tools.label_boxes = on;
                true
            }
            "inspect" if self.tools.inspect != on => {
                self.tools.inspect = on;
                if !on {
                    self.popup = None;
                }
                true
            }
            _ => false,
        };
        if changed {
            apply_tool_overlays(map, self.tools);
            self.revision += 1;
        }
        Vec::new()
    }

    /// Must be called whenever a style finishes loading (`MapEvent::StyleLoaded`).
    pub fn on_style_loaded(&mut self, map: &Map) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        if let Some(update) = self.pending_camera.take() {
            effects.push(LabEffect::Camera(update));
        }
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
        {
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            probe.on_style_loaded(&mut cx);
        }
        apply_tool_overlays(map, self.tools);
        effects
    }

    /// Must be called when the user single-taps the map canvas.
    pub fn on_tap(&mut self, tap: TapEvent, map: &Map) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        self.last_tap = Some(tap);
        let mut handled_by_probe = false;
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
            && probe.meta().needs_tap
        {
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            probe.on_tap(tap, &mut cx);
            handled_by_probe = true;
            self.revision += 1;
        }
        if self.tools.inspect {
            effects.push(LabEffect::QueryRenderedFeatures { screen: tap.screen, layers: None });
        } else if !handled_by_probe && self.popup.take().is_some() {
            self.revision += 1;
        }
        effects
    }

    /// Delivers the result of a [`LabEffect::QueryRenderedFeatures`] back into the Lab.
    pub fn on_query_result(&mut self, screen: ScreenCoordinate, hits: &[QueryHit], map: &Map) -> Vec<LabEffect> {
        let tap = self.last_tap.filter(|t| t.screen == screen).unwrap_or(TapEvent { screen, lng_lat: None });
        let mut effects = Vec::new();
        let mut probe_set_popup = false;
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
            && probe.meta().needs_tap
        {
            let before = self.popup.clone();
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            probe.on_query_result(tap, hits, &mut cx);
            probe_set_popup = self.popup != before && self.popup.is_some();
        }
        if self.tools.inspect && !probe_set_popup {
            let filtered: Vec<QueryHit> =
                hits.iter().filter(|h| !overlays::is_tool_overlay_layer(&h.layer)).cloned().collect();
            self.popup = Some(popup_from_hits(tap, &filtered));
        }
        self.revision += 1;
        effects
    }

    /// Periodic tick for animated showcases (call only while [`needs_tick`](Self::needs_tick) is true).
    pub fn tick(&mut self, dt_ms: f64, map: &Map) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
            && probe.needs_tick()
        {
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            if probe.tick(dt_ms, &mut cx) {
                self.revision += 1;
            }
        }
        effects
    }

    /// Forwards a map camera-change notification so active showcases can react
    /// to user gestures (such as disengaging Follow mode on a pan).
    pub fn on_camera_change(&mut self, change: CameraChange, map: &Map) -> Vec<LabEffect> {
        let mut effects = Vec::new();
        if let Some(idx) = self.active
            && let Some(probe) = self.probes.get_mut(idx)
        {
            let mut cx = ProbeCx { map, effects: &mut effects, popup: &mut self.popup };
            if probe.on_camera_change(change, &mut cx) {
                self.revision += 1;
            }
        }
        effects
    }
}

/// Builds [`GestureOptions`] for normal browsing (`center_anchored = false`)
/// or live-location following (`center_anchored = true`), where zoom and
/// rotation gestures hold the padded camera center instead of the cursor or
/// pinch midpoint.
#[must_use]
pub fn gesture_options_for_follow(center_anchored: bool) -> GestureOptions {
    let mut options = GestureOptions::default();
    if center_anchored {
        options.gestures.pinch.zoom_anchor = GestureAnchor::CameraCenter;
        options.gestures.pinch.rotate_anchor = GestureAnchor::CameraCenter;
        options.gestures.double_tap.anchor = GestureAnchor::CameraCenter;
        options.gestures.two_finger_tap.anchor = GestureAnchor::CameraCenter;
        options.gestures.tap_drag.anchor = GestureAnchor::CameraCenter;
        options.gestures.drag.rotate_anchor = GestureAnchor::CameraCenter;
    }
    options
}
