// Survey Ink UI over the map, in egui, mirroring the web shell:
// - top-left: compact Dock growing into a 2-tab floating Sheet (Showcases | Styles)
// - top-right: 1-click Projection icons, Tools popover (overlays, telemetry,
//   renderer, native network & cache), Zoom +/-, and Compass
// - bottom-left: Renderer badge + adaptive performance telemetry strip
// - bottom-right: collapsible Attribution pill
// - floating anchored MapPopup on tap inspect or showcase feature taps

use std::collections::BTreeMap;

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Id, LayerId, Margin, Order, Rect, RichText, Sense, Shadow,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use mln_engine::geo::ScreenCoordinate;
use mln_example_common::catalog::{ProjectionOverride, StyleEntry};
use mln_example_common::lab::{
    ActiveProbeSnapshot, CameraField, Control, ControlKind, ControlValue, LabSnapshot, LiveCamera, MapPopup,
};
use mln_example_common::theme::{self, Rgba};

use crate::backend::Kind;
use crate::network::Network;
use crate::widgets::{
    ProjIcon, chevron_chip, compass_button, hairline, hairline_width, icon_chip, pill_switch, projection_button,
    render_attributions, segmented_bar, square_text_button, tool_tile,
};

/// What the controls ask of the map, Lab, or native runtime.
#[derive(Clone)]
pub(crate) enum Action {
    ZoomIn,
    ZoomOut,
    /// Ease the bearing and pitch back to zero.
    ResetNorth,
    /// Load the catalog style at this index of `Shown::styles`.
    PickStyle(usize),
    /// Override the map projection (`ProjectionOverride::Style` clears override).
    SetProjection(ProjectionOverride),
    /// Activate a showcase by ID, or `None` to stop the active showcase.
    SelectProbe(Option<String>),
    /// Update one control of the active showcase.
    SetProbeControl {
        id: String,
        value: ControlValue,
    },
    /// Toggle a developer tool (`tile-grid`, `label-boxes`, `inspect`).
    SetTool {
        id: &'static str,
        on: bool,
    },
    /// Dismiss the anchored map popup.
    ClearPopup,
    /// Switch the native network profile.
    SetNetwork(Network),
    /// Toggle whether the ambient SQLite cache is disabled.
    SetCacheDisabled(bool),
    /// Reset the ambient cache database and reload.
    ResetCache,
    /// Render with this backend from the next frame on.
    SetBackend(Kind),
}

/// What the controls show, as of this frame.
pub(crate) struct Shown<'a> {
    pub styles: &'a [StyleEntry],
    pub style: &'a StyleEntry,
    /// Whether the active style (catalog or showcase-owned) uses a dark theme.
    pub dark: bool,
    /// The loaded style's own name, for a custom URL or showcase style.
    pub style_name: &'a str,
    pub projection: ProjectionOverride,
    pub camera: LiveCamera,
    /// The sources' attributions, as HTML.
    pub attributions: &'a [String],
    /// The backend the map renders with.
    pub backend: Kind,
    /// Native network throttling profile.
    pub network: Network,
    /// Whether the ambient disk cache is bypassed.
    pub cache_disabled: bool,
    /// Renderer adapter name and latest frame timing line.
    pub adapter: &'a str,
    pub frame_report: &'a str,
    /// The box a box-zoom drag draws, corner to corner in logical pixels.
    pub box_zoom: Option<[ScreenCoordinate; 2]>,
    /// Current Showcase & Tools snapshot.
    pub lab: &'a LabSnapshot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SheetTab {
    #[default]
    Showcases,
    Styles,
}

/// The controls' own UI state.
pub(crate) struct Controls {
    pub(crate) sheet_open: bool,
    tab: SheetTab,
    browsing_list: bool,
    tools_open: bool,
    perf_open: bool,
    attribution_open: bool,
    /// Per-control local search buffers.
    search_buffers: BTreeMap<String, String>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            sheet_open: false,
            tab: SheetTab::Showcases,
            browsing_list: false,
            tools_open: false,
            perf_open: false,
            // OSM requires attribution to be visible initially without interaction;
            // users can collapse it after load.
            attribution_open: true,
            search_buffers: BTreeMap::new(),
        }
    }
}

impl Controls {
    pub(crate) fn open_lab(&mut self) {
        self.sheet_open = true;
        self.tab = SheetTab::Showcases;
        self.browsing_list = false;
    }

    pub(crate) fn toggle_lab(&mut self) {
        self.sheet_open = !self.sheet_open;
    }

    pub(crate) fn toggle_perf(&mut self) {
        self.perf_open = !self.perf_open;
    }

    /// Dismisses transient popovers on a normal primary click on the map
    /// (not on pans or right-click drags).
    pub(crate) fn dismiss_popovers(&mut self) {
        self.tools_open = false;
    }
}

const GUTTER: f32 = 12.0;
const SHEET_WIDTH: f32 = 336.0;
pub(crate) const TOOL_BTN: f32 = 36.0;

/// Survey Ink palette loaded from `examples/common/tokens.json`.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) paper: Color32,
    pub(crate) well: Color32,
    pub(crate) surface: Color32,
    pub(crate) ink: Color32,
    pub(crate) ink_muted: Color32,
    pub(crate) rule: Color32,
    pub(crate) accent: Color32,
    pub(crate) accent_text: Color32,
    pub(crate) signal: Color32,
    pub(crate) hover: Color32,
    pub(crate) shadow: Color32,
}

fn c32(c: Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

impl Palette {
    fn new(dark: bool) -> Self {
        let p = theme::tokens().for_dark(dark);
        let hover = if dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(14) };
        let shadow = if dark { Color32::from_black_alpha(90) } else { Color32::from_black_alpha(28) };
        Self {
            // egui has no backdrop blur, so translucent paper lets sharp map
            // labels bleed through panel text; keep desktop surfaces opaque.
            paper: c32(p.paper.with_alpha(255)),
            well: c32(p.well),
            surface: c32(p.surface),
            ink: c32(p.ink),
            ink_muted: c32(p.ink_muted),
            rule: c32(p.rule),
            accent: c32(p.accent),
            accent_text: c32(p.accent_text),
            signal: c32(p.signal),
            hover,
            shadow,
        }
    }

    fn apply(&self, ctx: &egui::Context, dark: bool) {
        let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        visuals.override_text_color = Some(self.ink);
        visuals.hyperlink_color = self.accent;
        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = Stroke::new(1.0, self.accent_text);
        visuals.window_fill = self.paper;
        visuals.window_stroke = Stroke::new(1.0, self.rule);
        visuals.widgets.hovered.weak_bg_fill = self.hover;
        visuals.widgets.hovered.bg_fill = self.hover;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_fill = self.well;
        visuals.widgets.active.bg_fill = self.accent;
        ctx.set_visuals(visuals);
    }

    fn shell_frame(&self) -> Frame {
        Frame::new()
            .fill(self.paper)
            .stroke(Stroke::new(1.0, self.rule))
            .corner_radius(CornerRadius::same(12))
            .shadow(Shadow { offset: [0, 4], blur: 18, spread: 0, color: self.shadow })
    }
}

impl Controls {
    /// Lays out the controls over the map and returns what the user asked for.
    pub(crate) fn show(&mut self, ctx: &egui::Context, shown: &Shown<'_>) -> Vec<Action> {
        let palette = Palette::new(shown.dark);
        palette.apply(ctx, shown.dark);
        let mut actions = Vec::new();

        if let Some(corners) = shown.box_zoom {
            paint_box_zoom(ctx, corners, &palette);
        }

        // Top-left: Dock + 2-tab Sheet (Showcases | Styles)
        egui::Area::new(Id::unique("dock_sheet"))
            .anchor(Align2::LEFT_TOP, vec2(GUTTER, GUTTER))
            .order(Order::Foreground)
            .constrain(true)
            .show(ctx, |ui| self.dock_and_sheet(ui, shown, &palette, &mut actions));

        // Top-right: 1-click Projection icons + Tools + Zoom + Compass
        egui::Area::new(Id::unique("instruments"))
            .anchor(Align2::RIGHT_TOP, vec2(-GUTTER, GUTTER))
            .order(Order::Foreground)
            .constrain(true)
            .show(ctx, |ui| self.instruments(ui, shown, &palette, &mut actions));

        // Tools popover (anchored just left of the top-right instrument column)
        if self.tools_open {
            egui::Area::new(Id::unique("tools_popover"))
                .anchor(Align2::RIGHT_TOP, vec2(-(GUTTER + TOOL_BTN + 18.0), GUTTER))
                .order(Order::Tooltip)
                .constrain(true)
                .show(ctx, |ui| self.tools_popover(ui, shown, &palette, &mut actions));
        }

        // Bottom-left: Renderer badge + adaptive telemetry strip
        egui::Area::new(Id::unique("telemetry_strip"))
            .anchor(Align2::LEFT_BOTTOM, vec2(GUTTER, -GUTTER))
            .order(Order::Foreground)
            .constrain(true)
            .show(ctx, |ui| self.telemetry_strip(ui, shown, &palette, &mut actions));

        // Bottom-right: Collapsible Attribution pill
        if !shown.attributions.is_empty() {
            egui::Area::new(Id::unique("attribution"))
                .anchor(Align2::RIGHT_BOTTOM, vec2(-GUTTER, -GUTTER))
                .order(Order::Foreground)
                .constrain(true)
                .show(ctx, |ui| self.attribution_pill(ui, shown, &palette));
        }

        // Anchored Map Popup (tap inspect or showcase feature tap)
        if let Some(popup) = &shown.lab.popup {
            paint_map_popup(ctx, popup, &palette, &mut actions);
        }

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if shown.lab.popup.is_some() {
                actions.push(Action::ClearPopup);
            } else if self.tools_open {
                self.tools_open = false;
            } else {
                self.sheet_open = false;
            }
        }

        actions
    }

    fn dock_and_sheet(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        let active = shown.lab.active.as_ref();
        let active_title = active.map_or("Showcases", |p| p.title.as_str());
        let style_subtitle = if shown.lab.active.as_ref().is_some_and(|p| p.owns_style) {
            if shown.style_name.is_empty() { active_title } else { shown.style_name }
        } else if !shown.style.name.is_empty() {
            shown.style.name.as_str()
        } else if !shown.style_name.is_empty() {
            shown.style_name
        } else {
            "Custom style"
        };

        let scroll_max = (ui.ctx().content_rect().height() - GUTTER * 2.0 - 156.0).max(200.0);

        palette.shell_frame().inner_margin(Margin::same(0)).show(ui, |ui| {
            ui.set_width(SHEET_WIDTH);

            // Compact Dock row: left title block toggles the sheet; right buttons
            // (`×` stop showcase, chevron) stay separate siblings so outer click
            // handlers never swallow button clicks.
            Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(SHEET_WIDTH - 24.0);
                ui.horizontal(|ui| {
                    let buttons_width = if active.is_some() { 60.0 } else { 30.0 };
                    let title_width = (SHEET_WIDTH - 24.0 - buttons_width - 8.0).max(120.0);
                    let title_resp = ui
                        .allocate_ui_with_layout(
                            vec2(title_width, 32.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.label(RichText::new(active_title).size(13.5).strong().color(palette.ink));
                                ui.label(RichText::new(style_subtitle).size(11.0).color(palette.ink_muted));
                            },
                        )
                        .response
                        .interact(Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if title_resp.clicked() {
                        self.sheet_open = !self.sheet_open;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if chevron_chip(ui, self.sheet_open, palette).clicked() {
                            self.sheet_open = !self.sheet_open;
                        }
                        if active.is_some()
                            && icon_chip(ui, "×", palette, false).on_hover_text("Stop showcase").clicked()
                        {
                            actions.push(Action::SelectProbe(None));
                            self.browsing_list = false;
                        }
                    });
                });
            });

            if !self.sheet_open {
                return;
            }

            hairline_width(ui, SHEET_WIDTH, palette.rule);

            // 2-tab bar: Showcases | Styles
            Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(SHEET_WIDTH - 24.0);
                if let Some(next) = segmented_bar(
                    ui,
                    &[("showcases", "Showcases"), ("styles", "Styles")],
                    match self.tab {
                        SheetTab::Showcases => "showcases",
                        SheetTab::Styles => "styles",
                    },
                    palette,
                ) {
                    self.tab = if next == "styles" { SheetTab::Styles } else { SheetTab::Showcases };
                }
            });

            // Scrollable sheet content with generous padding.
            // `min_scrolled_height` prevents `ScrollArea` from stalling at egui's
            // default 64 px minimum when the unified Dock/Sheet `Area` grows
            // from its collapsed height on the first expanded frame.
            egui::ScrollArea::vertical()
                .id_salt("sheet-scroll")
                .max_height(scroll_max)
                .min_scrolled_height(scroll_max)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    Frame::new().inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
                        ui.set_width(SHEET_WIDTH - 24.0);
                        match self.tab {
                            SheetTab::Showcases => {
                                if let Some(probe) = active
                                    && !self.browsing_list
                                {
                                    self.showcase_detail(ui, probe, shown.camera, palette, actions);
                                } else {
                                    self.showcase_list(ui, shown, palette, actions);
                                }
                            }
                            SheetTab::Styles => {
                                Self::style_list(ui, shown, palette, actions);
                            }
                        }
                    });
                });
        });
    }

    fn showcase_list(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        let active_id = shown.lab.active.as_ref().map(|a| a.id.as_str());
        ui.spacing_mut().item_spacing.y = 4.0;
        let inner_width = ui.available_width();
        for item in &shown.lab.showcases {
            let is_running = active_id == Some(item.id.as_str());
            let mut prepared = Frame::new()
                .fill(if is_running { palette.accent.gamma_multiply(0.14) } else { Color32::TRANSPARENT })
                .stroke(if is_running { Stroke::new(1.0, palette.accent) } else { Stroke::NONE })
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 8))
                .begin(ui);
            {
                let ui = &mut prepared.content_ui;
                ui.set_width((inner_width - 20.0).max(80.0));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(RichText::new(&item.title).size(13.0).strong().color(if is_running {
                            palette.accent
                        } else {
                            palette.ink
                        }))
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(&item.description).size(11.5).color(palette.ink_muted)).wrap(),
                    );
                });
            }
            let rect = prepared.allocate_space(ui).rect;
            let resp = ui
                .interact(rect, ui.scope_id().with(&item.id), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() && !is_running {
                prepared.frame.fill = palette.hover;
            }
            prepared.paint(ui);
            if resp.clicked() {
                self.browsing_list = false;
                actions.push(Action::SelectProbe(Some(item.id.clone())));
            }
        }
    }

    fn showcase_detail(
        &mut self,
        ui: &mut Ui,
        probe: &ActiveProbeSnapshot,
        camera: LiveCamera,
        palette: &Palette,
        actions: &mut Vec<Action>,
    ) {
        ui.horizontal(|ui| {
            let back = ui
                .add(
                    egui::Button::new(RichText::new("< All showcases").size(12.0).color(palette.ink_muted))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                )
                .on_hover_cursor(CursorIcon::PointingHand);
            if back.clicked() {
                self.browsing_list = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let stop = ui
                    .add(
                        egui::Button::new(RichText::new("Stop").size(11.5).color(palette.ink_muted))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0, palette.rule))
                            .corner_radius(CornerRadius::same(6)),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                if stop.clicked() {
                    actions.push(Action::SelectProbe(None));
                    self.browsing_list = false;
                }
            });
        });

        ui.add_space(4.0);
        ui.label(RichText::new(&probe.title).size(16.0).strong().color(palette.ink));
        ui.add_space(2.0);
        ui.label(RichText::new(&probe.description).size(12.0).color(palette.ink_muted));
        ui.add_space(10.0);
        hairline(ui, palette.rule);
        ui.add_space(10.0);

        for control in &probe.controls {
            self.render_control(ui, &probe.id, control, camera, palette, actions);
            ui.add_space(12.0);
        }
    }

    fn render_control(
        &mut self,
        ui: &mut Ui,
        probe_id: &str,
        control: &Control,
        camera: LiveCamera,
        palette: &Palette,
        actions: &mut Vec<Action>,
    ) {
        match &control.kind {
            ControlKind::Segmented { value, options, style } => {
                if !control.label.is_empty() {
                    ui.label(RichText::new(&control.label).size(12.0).color(palette.ink_muted));
                    ui.add_space(4.0);
                }
                let pairs: Vec<(&str, &str)> = options.iter().map(|o| (o.value.as_str(), o.label.as_str())).collect();
                let _ = style;
                if let Some(next) = segmented_bar(ui, &pairs, value, palette) {
                    actions.push(Action::SetProbeControl {
                        id: control.id.clone(),
                        value: ControlValue::String(next.to_owned()),
                    });
                }
            }
            ControlKind::Slider { value, min, max, step, unit, display, live } => {
                let current = live.map_or(*value, |field| live_camera_field(field, camera)).clamp(*min, *max);
                let formatted = display.clone().unwrap_or_else(|| {
                    let decimals = if *step < 0.1 { 2 } else { usize::from(*step < 1.0) };
                    format!("{current:.decimals$}{unit}")
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&control.label).size(13.0).color(palette.ink));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(formatted).monospace().size(11.5).color(palette.ink_muted));
                    });
                });
                ui.add_space(2.0);
                let mut v = current;
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
                let slider = egui::Slider::new(&mut v, *min..=*max).step_by(*step).show_value(false);
                if ui.add(slider).changed() {
                    actions.push(Action::SetProbeControl { id: control.id.clone(), value: ControlValue::Number(v) });
                }
            }
            ControlKind::Switch { value } => {
                let mut checked = *value;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&control.label).size(13.0).color(palette.ink));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if pill_switch(ui, &mut checked, palette).changed() {
                            actions.push(Action::SetProbeControl {
                                id: control.id.clone(),
                                value: ControlValue::Bool(checked),
                            });
                        }
                    });
                });
            }
            ControlKind::Swatches { value, presets } => {
                ui.label(RichText::new(&control.label).size(12.0).color(palette.ink_muted));
                ui.add_space(4.0);
                Frame::new().inner_margin(Margin::symmetric(4, 3)).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        for hex in presets {
                            let fill = Color32::from_hex(hex).unwrap_or(palette.accent);
                            let selected = hex.eq_ignore_ascii_case(value);
                            let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let p = ui.painter();
                            p.rect_filled(rect, CornerRadius::same(6), fill);
                            if selected {
                                p.rect_stroke(
                                    rect.expand(2.0),
                                    CornerRadius::same(8),
                                    Stroke::new(2.0, palette.accent),
                                    StrokeKind::Outside,
                                );
                            } else {
                                p.rect_stroke(
                                    rect,
                                    CornerRadius::same(6),
                                    Stroke::new(1.0, Color32::from_black_alpha(45)),
                                    StrokeKind::Inside,
                                );
                            }
                            if resp.clicked() {
                                actions.push(Action::SetProbeControl {
                                    id: control.id.clone(),
                                    value: ControlValue::String(hex.clone()),
                                });
                            }
                        }
                    });
                });
            }
            ControlKind::Search { value, placeholder } => {
                if !control.label.is_empty() {
                    ui.label(RichText::new(&control.label).size(12.0).color(palette.ink_muted));
                    ui.add_space(4.0);
                }
                let key = format!("{probe_id}:{}", control.id);
                let buf = self.search_buffers.entry(key).or_insert_with(|| value.clone());
                let edit = egui::TextEdit::singleline(buf)
                    .hint_text(placeholder)
                    .desired_width(ui.available_width())
                    .margin(Margin::symmetric(8, 6));
                if ui.add(edit).changed() {
                    actions.push(Action::SetProbeControl {
                        id: control.id.clone(),
                        value: ControlValue::String(buf.clone()),
                    });
                }
            }
            ControlKind::Places { items, active } => {
                if !control.label.is_empty() {
                    ui.label(RichText::new(&control.label).size(12.0).color(palette.ink_muted));
                    ui.add_space(4.0);
                }
                Frame::new()
                    .fill(palette.surface)
                    .stroke(Stroke::new(1.0, palette.rule))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(2))
                    .show(ui, |ui| {
                        for (idx, item) in items.iter().enumerate() {
                            if idx > 0 {
                                hairline(ui, palette.rule);
                            }
                            let selected = active.as_deref() == Some(item.id.as_str());
                            let resp = Frame::new()
                                .fill(if selected { palette.accent.gamma_multiply(0.12) } else { Color32::TRANSPARENT })
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&item.name).size(13.0).strong().color(if selected {
                                            palette.accent
                                        } else {
                                            palette.ink
                                        }));
                                        if let Some(sub) = &item.subtitle {
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                ui.label(RichText::new(sub).size(11.0).color(palette.ink_muted));
                                            });
                                        }
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if resp.clicked() {
                                actions.push(Action::SetProbeControl {
                                    id: control.id.clone(),
                                    value: ControlValue::String(item.id.clone()),
                                });
                            }
                        }
                    });
            }
            ControlKind::Play { playing, play_label, pause_label } => {
                let text = if *playing { pause_label } else { play_label };
                let (fill, fg, stroke) = if *playing {
                    (palette.surface, palette.ink, Stroke::new(1.0, palette.rule))
                } else {
                    (palette.accent, palette.accent_text, Stroke::NONE)
                };
                let btn = egui::Button::new(RichText::new(text).size(13.0).strong().color(fg))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(8));
                if ui.add_sized([ui.available_width(), 34.0], btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    actions.push(Action::SetProbeControl { id: control.id.clone(), value: ControlValue::Trigger });
                }
            }
            ControlKind::Stat { text } => {
                Frame::new()
                    .fill(palette.well)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(text).size(11.5).color(palette.ink_muted));
                    });
            }
        }
    }

    fn style_list(ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        if shown.lab.active.as_ref().is_some_and(|p| p.owns_style) {
            Frame::new()
                .fill(palette.well)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Choosing a style ends the current showcase.")
                            .size(11.5)
                            .color(palette.ink_muted),
                    );
                });
            ui.add_space(8.0);
        }

        let mut provider_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for s in shown.styles {
            *provider_counts.entry(s.provider.as_str()).or_default() += 1;
        }
        let mut grouped: Vec<(&str, Vec<(usize, &StyleEntry)>)> = Vec::new();
        for (idx, s) in shown.styles.iter().enumerate() {
            let heading = if provider_counts.get(s.provider.as_str()).copied().unwrap_or(0) > 1 {
                s.provider.as_str()
            } else {
                "Other"
            };
            if let Some((_, list)) = grouped.iter_mut().find(|(h, _)| *h == heading) {
                list.push((idx, s));
            } else {
                grouped.push((heading, vec![(idx, s)]));
            }
        }

        let owns_style = shown.lab.active.as_ref().is_some_and(|p| p.owns_style);
        for (heading, entries) in grouped {
            ui.label(RichText::new(heading).size(12.0).color(palette.ink_muted));
            ui.add_space(4.0);
            for (idx, entry) in entries {
                let selected = !owns_style && entry.key.is_some() && shown.style.key == entry.key;
                let resp = Frame::new()
                    .fill(if selected { palette.accent.gamma_multiply(0.14) } else { palette.surface })
                    .stroke(Stroke::new(1.0, if selected { palette.accent } else { palette.rule }))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let dot = if entry.dark {
                                Color32::from_rgb(30, 41, 59)
                            } else {
                                Color32::from_rgb(226, 232, 240)
                            };
                            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.5, dot);
                            ui.painter().circle_stroke(r.center(), 4.5, Stroke::new(1.0, palette.rule));
                            ui.label(RichText::new(&entry.name).size(13.0).strong().color(if selected {
                                palette.accent
                            } else {
                                palette.ink
                            }));
                        });
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.clicked() {
                    actions.push(Action::PickStyle(idx));
                }
                ui.add_space(4.0);
            }
            ui.add_space(6.0);
        }
    }

    fn instruments(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        ui.set_width(TOOL_BTN + 8.0);
        ui.spacing_mut().item_spacing.y = 8.0;

        // 1-click Projection icons (Flat / Globe / Auto)
        palette.shell_frame().inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.set_width(TOOL_BTN);
            ui.spacing_mut().item_spacing.y = 2.0;
            for (override_kind, tip, icon) in [
                (ProjectionOverride::Flat, "Flat map", ProjIcon::Flat),
                (ProjectionOverride::Globe, "Globe", ProjIcon::Globe),
                (ProjectionOverride::Handoff, "Auto (globe zoomed out, flat zoomed in)", ProjIcon::Auto),
            ] {
                let selected = shown.projection == override_kind;
                if projection_button(ui, icon, selected, palette).on_hover_text(tip).clicked() {
                    let next = if selected { ProjectionOverride::Style } else { override_kind };
                    actions.push(Action::SetProjection(next));
                }
            }
        });

        // Tools button (accent indicator dot when any tool active)
        let tools = shown.lab.tools;
        let any_active = tools.tile_grid
            || tools.label_boxes
            || tools.inspect
            || self.perf_open
            || shown.network != Network::Online
            || shown.cache_disabled;
        palette.shell_frame().inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.set_width(TOOL_BTN);
            let (rect, resp) = ui.allocate_exact_size(vec2(TOOL_BTN, TOOL_BTN), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Tools");
            let fill = if self.tools_open {
                palette.accent.gamma_multiply(0.16)
            } else if resp.hovered() {
                palette.hover
            } else {
                Color32::TRANSPARENT
            };
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(8), fill);
            // Draw three horizontal slider lines cleanly.
            let fg = if self.tools_open { palette.accent } else { palette.ink };
            let c = rect.center();
            for (dy, knob_x) in [(-5.0, -3.5), (0.0, 3.5), (5.0, -1.5)] {
                let y = c.y + dy;
                p.line_segment([pos2(c.x - 7.5, y), pos2(c.x + 7.5, y)], Stroke::new(1.5, fg));
                p.circle_filled(pos2(c.x + knob_x, y), 2.1, fg);
            }
            if any_active {
                p.circle_filled(pos2(rect.right() - 6.0, rect.top() + 6.0), 3.0, palette.accent);
            }
            if resp.clicked() {
                self.tools_open = !self.tools_open;
            }
        });

        // Zoom +/- and Compass
        palette.shell_frame().inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.set_width(TOOL_BTN);
            ui.spacing_mut().item_spacing.y = 2.0;
            if square_text_button(ui, "+", palette).on_hover_text("Zoom in").clicked() {
                actions.push(Action::ZoomIn);
            }
            hairline_width(ui, TOOL_BTN, palette.rule);
            if square_text_button(ui, "−", palette).on_hover_text("Zoom out").clicked() {
                actions.push(Action::ZoomOut);
            }
            hairline_width(ui, TOOL_BTN, palette.rule);
            if compass_button(ui, shown.camera.bearing, palette).on_hover_text("Reset north").clicked() {
                actions.push(Action::ResetNorth);
            }
        });
    }

    fn tools_popover(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        let tools = shown.lab.tools;
        palette.shell_frame().inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(256.0);
            ui.spacing_mut().item_spacing.y = 10.0;

            ui.columns(2, |cols| {
                if tool_tile(&mut cols[0], "Tile grid", tools.tile_grid, palette).clicked() {
                    actions.push(Action::SetTool { id: "tile-grid", on: !tools.tile_grid });
                }
                if tool_tile(&mut cols[1], "Label boxes", tools.label_boxes, palette).clicked() {
                    actions.push(Action::SetTool { id: "label-boxes", on: !tools.label_boxes });
                }
            });
            ui.columns(2, |cols| {
                if tool_tile(&mut cols[0], "Inspect", tools.inspect, palette).clicked() {
                    actions.push(Action::SetTool { id: "inspect", on: !tools.inspect });
                }
                if tool_tile(&mut cols[1], "Performance", self.perf_open, palette).clicked() {
                    self.perf_open = !self.perf_open;
                }
            });

            if Kind::ALL.len() > 1 {
                hairline(ui, palette.rule);
                ui.label(RichText::new("Renderer").size(12.0).color(palette.ink_muted));
                let pairs: Vec<(&str, &str)> = Kind::ALL.iter().map(|k| (k.name(), k.name())).collect();
                if let Some(chosen) = segmented_bar(ui, &pairs, shown.backend.name(), palette)
                    && let Some(&kind) = Kind::ALL.iter().find(|k| k.name() == chosen)
                {
                    actions.push(Action::SetBackend(kind));
                }
            }

            hairline(ui, palette.rule);
            ui.label(RichText::new("Network").size(12.0).color(palette.ink_muted));
            let net_pairs: Vec<(&str, &str)> = Network::ALL
                .iter()
                .map(|n| {
                    let short = match n {
                        Network::Online => "On",
                        Network::Fast4g => "4G",
                        Network::Slow4g => "Slow",
                        Network::ThreeG => "3G",
                        Network::Offline => "Off",
                    };
                    (n.key(), short)
                })
                .collect();
            if let Some(chosen) = segmented_bar(ui, &net_pairs, shown.network.key(), palette)
                && let Ok(net) = Network::parse(chosen)
            {
                actions.push(Action::SetNetwork(net));
            }

            let mut bypass = shown.cache_disabled;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bypass cache").size(12.5).color(palette.ink));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Clear").size(11.5).color(palette.ink))
                                .fill(palette.surface)
                                .stroke(Stroke::new(1.0, palette.rule))
                                .corner_radius(CornerRadius::same(6)),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked()
                    {
                        actions.push(Action::ResetCache);
                    }
                    if pill_switch(ui, &mut bypass, palette).changed() {
                        actions.push(Action::SetCacheDisabled(bypass));
                    }
                });
            });
        });
    }

    fn telemetry_strip(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette, actions: &mut Vec<Action>) {
        palette.shell_frame().corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(10, 6)).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let badge = ui
                        .label(RichText::new(shown.backend.name()).size(12.0).strong().color(palette.ink))
                        .interact(Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if badge.clicked() && Kind::ALL.len() > 1 {
                        actions.push(Action::SetBackend(shown.backend.next()));
                    }
                    if self.perf_open {
                        if !shown.frame_report.is_empty() {
                            ui.label(RichText::new("|").color(palette.rule));
                            ui.label(RichText::new(shown.frame_report).monospace().size(11.0).color(palette.ink));
                        }
                        if !shown.adapter.is_empty() {
                            ui.label(RichText::new("|").color(palette.rule));
                            ui.label(RichText::new(shown.adapter).size(11.0).color(palette.ink_muted));
                        }
                    }
                });
            },
        );
    }

    fn attribution_pill(&mut self, ui: &mut Ui, shown: &Shown<'_>, palette: &Palette) {
        palette.shell_frame().corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(8, 5)).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if self.attribution_open {
                        render_attributions(ui, shown.attributions, palette);
                    }
                    let tip = if self.attribution_open { "Hide attribution" } else { "Show attribution" };
                    if icon_chip(ui, "i", palette, self.attribution_open).on_hover_text(tip).clicked() {
                        self.attribution_open = !self.attribution_open;
                    }
                });
            },
        );
    }
}

fn live_camera_field(field: CameraField, camera: LiveCamera) -> f64 {
    match field {
        CameraField::Pitch => camera.pitch,
        CameraField::Bearing => ((camera.bearing + 180.0).rem_euclid(360.0)) - 180.0,
        CameraField::Roll => camera.roll,
        CameraField::Fov => camera.fov,
    }
}

fn paint_map_popup(ctx: &egui::Context, popup: &MapPopup, palette: &Palette, actions: &mut Vec<Action>) {
    let viewport = ctx.content_rect();
    let width = 264.0_f32;
    let x = (popup.screen_x as f32).clamp(GUTTER, (viewport.width() - width - GUTTER).max(GUTTER));
    let y = (popup.screen_y as f32 - 120.0).clamp(GUTTER, (viewport.height() - 160.0).max(GUTTER));
    egui::Area::new(Id::unique("map_popup")).fixed_pos(pos2(x, y)).order(Order::Tooltip).show(ctx, |ui| {
        palette.shell_frame().inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(&popup.title).size(13.0).strong().color(palette.ink));
                    if !popup.subtitle.is_empty() {
                        ui.label(RichText::new(&popup.subtitle).size(11.0).color(palette.ink_muted));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    if icon_chip(ui, "×", palette, false).clicked() {
                        actions.push(Action::ClearPopup);
                    }
                });
            });
            if !popup.rows.is_empty() {
                ui.add_space(6.0);
                hairline(ui, palette.rule);
                ui.add_space(6.0);
                for (k, v) in &popup.rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(k).size(11.0).color(palette.ink_muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(v).monospace().size(11.0).color(palette.ink));
                        });
                    });
                }
            }
        });
    });
}

fn paint_box_zoom(ctx: &egui::Context, [a, b]: [ScreenCoordinate; 2], palette: &Palette) {
    let rect = Rect::from_two_pos(pos2(a.x as f32, a.y as f32), pos2(b.x as f32, b.y as f32));
    let painter = ctx.layer_painter(LayerId::new(Order::Background, Id::unique("box_zoom")));
    painter.rect(
        rect,
        CornerRadius::ZERO,
        palette.accent.gamma_multiply(0.16),
        Stroke::new(1.5, palette.accent),
        StrokeKind::Inside,
    );
}

/// Whether `(x, y)`, in the window's points, is over a control layer above
/// egui's background.
pub(crate) fn over_controls(ctx: &egui::Context, x: f32, y: f32) -> bool {
    ctx.layer_id_at(pos2(x, y)).is_some_and(|layer| layer.order != Order::Background)
}

#[cfg(test)]
mod tests {
    use egui::Pos2;
    use mln_example_common::catalog::styles;
    use mln_example_common::lab::Lab;

    use super::*;

    fn run_frames(ctx: &egui::Context, controls: &mut Controls, shown: &Shown<'_>, count: usize) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        };
        for _ in 0..count {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                let _ = controls.show(ui.ctx(), shown);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn dock_sheet_expands_and_instruments_stay_compact_at_right_edge() {
        let styles = styles();
        let lab = Lab::new().snapshot();
        let attributions = vec!["<a href=\"https://openfreemap.org\">OpenFreeMap</a>".to_owned()];
        let shown = Shown {
            styles: &styles,
            style: &styles[0],
            dark: false,
            style_name: "Liberty",
            projection: ProjectionOverride::Style,
            camera: LiveCamera::default(),
            attributions: &attributions,
            backend: Kind::ALL[0],
            network: Network::Online,
            cache_disabled: false,
            adapter: "Test GPU",
            frame_report: "120 fps",
            box_zoom: None,
            lab: &lab,
        };

        let ctx = egui::Context::default();
        let mut controls = Controls::default();
        assert!(controls.attribution_open, "OSM attribution must be visible initially without interaction");

        // Start collapsed (as on launch), then expand Showcases and open Tools.
        run_frames(&ctx, &mut controls, &shown, 3);
        let collapsed = ctx.memory(|m| m.area_rect(Id::unique("dock_sheet"))).expect("dock_sheet rect");
        assert!(collapsed.height() < 80.0, "collapsed dock should be compact, got {collapsed:?}");
        assert!(collapsed.width() <= SHEET_WIDTH + 8.0, "dock width overflow: {collapsed:?}");

        controls.sheet_open = true;
        controls.tools_open = true;
        run_frames(&ctx, &mut controls, &shown, 3);

        let expanded = ctx.memory(|m| m.area_rect(Id::unique("dock_sheet"))).expect("expanded dock_sheet rect");
        assert!(
            expanded.height() > 450.0,
            "expanded showcase sheet should show multiple showcases, not stall at egui's 64px minimum: {expanded:?}"
        );
        assert!(expanded.width() <= SHEET_WIDTH + 8.0, "expanded sheet width overflow: {expanded:?}");

        let instruments = ctx.memory(|m| m.area_rect(Id::unique("instruments"))).expect("instruments rect");
        assert!(
            instruments.width() <= TOOL_BTN + 16.0,
            "instruments column must stay compact, not stretch across the screen: {instruments:?}"
        );
        assert!(
            instruments.right() >= 1280.0 - GUTTER - 2.0,
            "instruments column should stay anchored to the right edge: {instruments:?}"
        );

        let tools = ctx.memory(|m| m.area_rect(Id::unique("tools_popover"))).expect("tools_popover rect");
        assert!(tools.width() <= 300.0, "tools popover width overflow: {tools:?}");
        assert!(tools.right() <= instruments.left(), "tools popover should sit left of instruments");

        // Switch to Styles tab and verify it also stays tall and bounded.
        controls.tab = SheetTab::Styles;
        run_frames(&ctx, &mut controls, &shown, 3);
        let styles_sheet = ctx.memory(|m| m.area_rect(Id::unique("dock_sheet"))).expect("styles dock_sheet rect");
        assert!(styles_sheet.height() > 350.0, "styles tab should show catalog styles: {styles_sheet:?}");
        assert!(styles_sheet.width() <= SHEET_WIDTH + 8.0, "styles tab width overflow: {styles_sheet:?}");

        // Collapse again and verify the dock shrinks back cleanly.
        controls.sheet_open = false;
        run_frames(&ctx, &mut controls, &shown, 3);
        let recollapsed = ctx.memory(|m| m.area_rect(Id::unique("dock_sheet"))).expect("recollapsed dock_sheet rect");
        assert!(recollapsed.height() < 80.0, "recollapsed dock should shrink back: {recollapsed:?}");

        // Verify a short active showcase shrinks to its content rather than leaving blank scroll area.
        let mut short_lab = lab.clone();
        short_lab.active = Some(ActiveProbeSnapshot {
            id: "short".to_owned(),
            title: "Short".to_owned(),
            description: "Just one switch.".to_owned(),
            icon: "sparkles".to_owned(),
            owns_style: false,
            needs_tap: false,
            controls: vec![Control {
                id: "s".to_owned(),
                label: "Toggle".to_owned(),
                kind: ControlKind::Switch { value: true },
            }],
        });
        let short_shown = Shown { lab: &short_lab, ..shown };
        controls.tab = SheetTab::Showcases;
        controls.sheet_open = true;
        run_frames(&ctx, &mut controls, &short_shown, 3);
        let short_sheet = ctx.memory(|m| m.area_rect(Id::unique("dock_sheet"))).expect("short dock_sheet rect");
        assert!(
            short_sheet.height() < 350.0,
            "short showcase should shrink to fit its controls, not stay forced to scroll_max: {short_sheet:?}"
        );

        // Clicking the Dock `×` button on an active showcase must emit `Action::SelectProbe(None)`
        // rather than being swallowed by an outer header click handler.
        let close_pos = pos2(short_sheet.right() - 12.0 - 26.0 - 4.0 - 13.0, short_sheet.top() + 24.0);
        let mut emitted = Vec::new();
        for pressed in [true, false] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(close_pos));
            input.events.push(egui::Event::PointerButton {
                pos: close_pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut out = ctx.run_ui(input, |ui| {
                emitted.extend(controls.show(ui.ctx(), &short_shown));
            });
            out.textures_delta.clear();
        }
        assert!(
            emitted.iter().any(|a| matches!(a, Action::SelectProbe(None))),
            "clicking the Dock close button must emit Action::SelectProbe(None)"
        );
    }
}
