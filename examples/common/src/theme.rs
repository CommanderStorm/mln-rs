//! Shared Survey Ink design tokens read from `examples/common/tokens.json`
//! so the web (Tailwind v4) and desktop (`egui`) shells share one palette.

use std::sync::LazyLock;

use serde::Deserialize;

/// Raw JSON of `examples/common/tokens.json`.
pub const TOKENS_JSON: &str = include_str!("../tokens.json");

/// Parsed RGBA color (`0..=255`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    #[must_use]
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

/// One polarity (light or dark) of the Survey Ink palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub paper: Rgba,
    pub well: Rgba,
    pub surface: Rgba,
    pub ink: Rgba,
    pub ink_muted: Rgba,
    pub rule: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub signal: Rgba,
}

/// Both polarities of the Survey Ink palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeTokens {
    pub light: Palette,
    pub dark: Palette,
}

impl ThemeTokens {
    #[must_use]
    pub const fn for_dark(&self, dark: bool) -> Palette {
        if dark { self.dark } else { self.light }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPalette {
    paper: String,
    paper_alpha: f32,
    well: String,
    surface: String,
    ink: String,
    ink_muted: String,
    rule: String,
    accent: String,
    accent_text: String,
    signal: String,
}

#[derive(Deserialize)]
struct RawTokens {
    light: RawPalette,
    dark: RawPalette,
}

fn parse_hex(hex: &str) -> Rgba {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) =
            (u8::from_str_radix(&hex[0..2], 16), u8::from_str_radix(&hex[2..4], 16), u8::from_str_radix(&hex[4..6], 16))
    {
        return Rgba { r, g, b, a: 255 };
    }
    Rgba { r: 128, g: 128, b: 128, a: 255 }
}

fn build_palette(raw: &RawPalette) -> Palette {
    let paper_a = (raw.paper_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Palette {
        paper: parse_hex(&raw.paper).with_alpha(paper_a),
        well: parse_hex(&raw.well),
        surface: parse_hex(&raw.surface),
        ink: parse_hex(&raw.ink),
        ink_muted: parse_hex(&raw.ink_muted),
        rule: parse_hex(&raw.rule),
        accent: parse_hex(&raw.accent),
        accent_text: parse_hex(&raw.accent_text),
        signal: parse_hex(&raw.signal),
    }
}

static TOKENS: LazyLock<ThemeTokens> = LazyLock::new(|| {
    let raw: RawTokens = serde_json::from_str(TOKENS_JSON).expect("examples/common/tokens.json is valid JSON");
    ThemeTokens { light: build_palette(&raw.light), dark: build_palette(&raw.dark) }
});

/// Returns the shared Survey Ink palette tokens.
#[must_use]
pub fn tokens() -> &'static ThemeTokens {
    &TOKENS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_parse_for_both_polarities() {
        let t = tokens();
        assert_eq!(t.light.accent, Rgba { r: 0x0F, g: 0x5C, b: 0x99, a: 255 });
        assert_eq!(t.dark.accent, Rgba { r: 0x4F, g: 0xA3, b: 0xE3, a: 255 });
        assert!(t.light.paper.a > 200);
        assert!(t.dark.paper.a > 200);
    }
}
