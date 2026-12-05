//! Reusable `egui` primitives and attribution rendering for the desktop shell.

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2, pos2, vec2,
};

use crate::ui::{Palette, TOOL_BTN};

pub(crate) fn hairline(ui: &mut Ui, color: Color32) {
    hairline_width(ui, ui.available_width(), color);
}

pub(crate) fn hairline_width(ui: &mut Ui, width: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(1.0), 1.0), Sense::hover());
    ui.painter().line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0, color));
}

pub(crate) fn chevron_chip(ui: &mut Ui, up: bool, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), palette.hover);
    }
    let c = rect.center();
    let dy = if up { -2.2 } else { 2.2 };
    let stroke = Stroke::new(1.6, palette.ink_muted);
    ui.painter().line_segment([pos2(c.x - 4.5, c.y - dy), pos2(c.x, c.y + dy)], stroke);
    ui.painter().line_segment([pos2(c.x, c.y + dy), pos2(c.x + 4.5, c.y - dy)], stroke);
    resp
}

pub(crate) fn icon_chip(ui: &mut Ui, label: &str, palette: &Palette, active: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if active {
        palette.accent.gamma_multiply(0.15)
    } else if resp.hovered() {
        palette.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(13.0),
        if active { palette.accent } else { palette.ink_muted },
    );
    resp
}

pub(crate) fn segmented_bar<'a>(
    ui: &mut Ui,
    options: &[(&'a str, &str)],
    current: &str,
    palette: &Palette,
) -> Option<&'a str> {
    let mut picked = None;
    Frame::new().fill(palette.well).corner_radius(CornerRadius::same(8)).inner_margin(3.0).show(ui, |ui| {
        ui.columns(options.len().max(1), |cols| {
            for (col, &(value, label)) in cols.iter_mut().zip(options.iter()) {
                let selected = value == current;
                if segment_pill(col, label, selected, palette).clicked() && !selected {
                    picked = Some(value);
                }
            }
        });
    });
    picked
}

pub(crate) fn segment_pill(ui: &mut Ui, label: &str, selected: bool, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if selected {
        palette.surface
    } else if resp.hovered() {
        palette.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    if selected {
        ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0, palette.rule), StrokeKind::Inside);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if selected { palette.ink } else { palette.ink_muted },
    );
    resp
}

pub(crate) fn pill_switch(ui: &mut Ui, checked: &mut bool, palette: &Palette) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    let bg = if *checked { palette.accent } else { palette.well };
    ui.painter().rect_filled(rect, CornerRadius::same(10), bg);
    let knob_x = if *checked { rect.right() - 10.0 } else { rect.left() + 10.0 };
    ui.painter().circle_filled(pos2(knob_x, rect.center().y), 7.5, palette.surface);
    resp
}

pub(crate) fn tool_tile(ui: &mut Ui, label: &str, active: bool, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if active {
        palette.accent.gamma_multiply(0.14)
    } else if resp.hovered() {
        palette.hover
    } else {
        palette.surface
    };
    let stroke = Stroke::new(1.0, if active { palette.accent } else { palette.rule });
    ui.painter().rect(rect, CornerRadius::same(8), fill, stroke, StrokeKind::Inside);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if active { palette.accent } else { palette.ink },
    );
    resp
}

#[derive(Clone, Copy)]
pub(crate) enum ProjIcon {
    Flat,
    Globe,
    Auto,
}

pub(crate) fn projection_button(ui: &mut Ui, icon: ProjIcon, selected: bool, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(TOOL_BTN, TOOL_BTN), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let (fill, fg) = if selected {
        (palette.accent, palette.accent_text)
    } else if resp.hovered() {
        (palette.hover, palette.ink)
    } else {
        (Color32::TRANSPARENT, palette.ink_muted)
    };
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), fill);
    let c = rect.center();
    let stroke = Stroke::new(1.5, fg);
    match icon {
        ProjIcon::Flat => {
            let r = Rect::from_center_size(c, vec2(15.0, 11.0));
            p.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Middle);
            p.line_segment([pos2(c.x - 2.5, r.top()), pos2(c.x - 2.5, r.bottom())], stroke);
            p.line_segment([pos2(c.x + 2.5, r.top()), pos2(c.x + 2.5, r.bottom())], stroke);
        }
        ProjIcon::Globe => {
            p.circle_stroke(c, 7.5, stroke);
            p.line_segment([pos2(c.x - 7.5, c.y), pos2(c.x + 7.5, c.y)], stroke);
            // Curved meridian ellipse so it reads clearly as a globe.
            let meridian_l: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let t = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (i as f32 / 10.0);
                    pos2(c.x - 3.6 * t.cos(), c.y + 7.5 * t.sin())
                })
                .collect();
            let meridian_r: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let t = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (i as f32 / 10.0);
                    pos2(c.x + 3.6 * t.cos(), c.y + 7.5 * t.sin())
                })
                .collect();
            p.add(Shape::line(meridian_l, Stroke::new(1.2, fg)));
            p.add(Shape::line(meridian_r, Stroke::new(1.2, fg)));
        }
        ProjIcon::Auto => {
            // Orbiting planet: small center globe + tilted elliptical ring + satellite dot.
            p.circle_stroke(c, 3.6, stroke);
            let ring: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = std::f32::consts::TAU * (i as f32 / 20.0);
                    let rx = 8.4 * a.cos();
                    let ry = 3.4 * a.sin();
                    let tilt = -0.52_f32;
                    pos2(c.x + rx * tilt.cos() - ry * tilt.sin(), c.y + rx * tilt.sin() + ry * tilt.cos())
                })
                .collect();
            p.add(Shape::line(ring, Stroke::new(1.25, fg)));
            p.circle_filled(pos2(c.x + 6.4, c.y - 4.2), 1.8, fg);
        }
    }
    resp
}

pub(crate) fn square_text_button(ui: &mut Ui, label: &str, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(TOOL_BTN, TOOL_BTN), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(8), palette.hover);
    }
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, egui::FontId::proportional(16.0), palette.ink);
    resp
}

pub(crate) fn compass_button(ui: &mut Ui, bearing_deg: f64, palette: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(TOOL_BTN, TOOL_BTN), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(8), palette.hover);
    }
    let c = rect.center();
    let rad = (-bearing_deg).to_radians() as f32;
    let rot =
        |v: Vec2| -> Pos2 { pos2(c.x + v.x * rad.cos() - v.y * rad.sin(), c.y + v.x * rad.sin() + v.y * rad.cos()) };
    let north = vec![rot(vec2(0.0, -9.0)), rot(vec2(3.6, 0.0)), rot(vec2(-3.6, 0.0))];
    let south = vec![rot(vec2(0.0, 9.0)), rot(vec2(3.6, 0.0)), rot(vec2(-3.6, 0.0))];
    ui.painter().add(Shape::convex_polygon(north, palette.signal, Stroke::NONE));
    ui.painter().add(Shape::convex_polygon(south, palette.ink_muted, Stroke::NONE));
    resp
}

pub(crate) fn render_attributions(ui: &mut Ui, entries: &[String], palette: &Palette) {
    let mut rendered_texts: Vec<String> = Vec::new();
    let mut first = true;
    for entry in entries {
        let items = parse_attribution_pieces(entry);
        let plain: String = items.iter().map(|(t, _)| t.as_str()).collect();
        let trimmed = plain.trim();
        if trimmed.is_empty() || rendered_texts.iter().any(|seen| seen.contains(trimmed)) {
            continue;
        }
        rendered_texts.push(trimmed.to_owned());
        if !first {
            ui.label(RichText::new("·").size(11.0).color(palette.ink_muted));
        }
        first = false;
        for (text, href) in items {
            let t = text.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(url) = href {
                ui.hyperlink_to(RichText::new(t).size(11.0).color(palette.ink_muted), url);
            } else {
                ui.label(RichText::new(t).size(11.0).color(palette.ink_muted));
            }
        }
    }
}

fn parse_attribution_pieces(html: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<a ") {
        let before = decode_entities(&strip_tags(&rest[..start]));
        if !before.trim().is_empty() {
            out.push((before, None));
        }
        rest = &rest[start..];
        let Some(tag_end) = rest.find('>') else { break };
        let open_tag = &rest[..tag_end];
        let href = extract_href(open_tag).filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        rest = &rest[tag_end + 1..];
        if let Some(close) = rest.find("</a>") {
            let label = decode_entities(&strip_tags(&rest[..close]));
            if !label.trim().is_empty() {
                out.push((label, href));
            }
            rest = &rest[close + 4..];
        } else {
            break;
        }
    }
    let tail = decode_entities(&strip_tags(rest));
    if !tail.trim().is_empty() {
        out.push((tail, None));
    }
    out
}

fn extract_href(tag: &str) -> Option<String> {
    let idx = tag.find("href=")?;
    let after = &tag[idx + 5..];
    let quote = after.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &after[1..];
        let end = inner.find(quote)?;
        Some(inner[..end].to_owned())
    } else {
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        Some(after[..end].to_owned())
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_entities(text: &str) -> String {
    text.replace("&copy;", "©")
        .replace("&#169;", "©")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}
