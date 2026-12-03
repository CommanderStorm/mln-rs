// `TextVariableAnchorType` is an alias of `SymbolAnchorType`: a variable
// anchor takes the values of `text-anchor`.

use std::str::FromStr;

use crate::error::ParseEnumError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum VisibilityType {
    #[default]
    Visible,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum LineCapType {
    #[default]
    Round,
    Butt,
    Square,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum LineJoinType {
    #[default]
    Miter,
    Bevel,
    Round,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum RasterResamplingType {
    #[default]
    Linear,
    Nearest,
}

/// How a layer composites onto what's drawn beneath it: `*-layer-blend`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum LayerBlendType {
    #[default]
    Normal,
    Multiply,
    Color,
    Luminosity,
    PlusLighter,
    Screen,
    Overlay,
    Difference,
    Exclusion,
    SoftLight,
    HardLight,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    Hue,
    Saturation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum ResamplingType {
    #[default]
    Linear,
    Nearest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum HillshadeIlluminationAnchorType {
    #[default]
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum HillshadeMethodType {
    #[default]
    Standard,
    Combined,
    Igor,
    Multidirectional,
    Basic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum TranslateAnchorType {
    #[default]
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum RotateAnchorType {
    #[default]
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum CirclePitchScaleType {
    #[default]
    Map,
    Viewport,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum SymbolPlacementType {
    #[default]
    Point,
    Line,
    LineCenter,
}

/// `symbol-height-anchor`: what `symbol-height-offset` is measured from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum SymbolHeightAnchorType {
    /// The ground under the symbol: the terrain's height there, or sea level
    /// without terrain.
    #[default]
    Ground,
    /// Sea level.
    Absolute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum SymbolZOrderType {
    #[default]
    Auto,
    ViewportY,
    Source,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum AlignmentType {
    #[default]
    Map,
    Viewport,
    Auto,
}

/// `text-rotation-alignment`: [`AlignmentType`] plus `viewport-glyph`, which
/// places line labels' glyphs along the line but keeps each one level with
/// the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum TextRotationAlignmentType {
    #[default]
    Map,
    Viewport,
    ViewportGlyph,
    Auto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum TextJustifyType {
    #[default]
    Auto,
    Center,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum SymbolAnchorType {
    #[default]
    Center,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

pub type TextVariableAnchorType = SymbolAnchorType;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum TextTransformType {
    #[default]
    None,
    Uppercase,
    Lowercase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum IconTextFitType {
    #[default]
    None,
    Both,
    Width,
    Height,
}

/// The `icon-overlap` and `text-overlap` layout properties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum IconOverlapType {
    /// The property isn't set: `icon-allow-overlap` or `text-allow-overlap`
    /// decides instead.
    #[default]
    Undefined,
    /// Hidden when it collides with any symbol placed before it.
    Never,
    /// Shown even when it collides with symbols placed before it.
    Always,
    /// Hidden only when it collides with a symbol placed before it with
    /// `Never`.
    Cooperative,
}

pub type TextOverlapType = IconOverlapType;

/// The `vertical-align` option of a `format` section: where a text or image
/// section sits in a line that's taller than it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum VerticalAlign {
    /// On the line's baseline.
    #[default]
    Bottom,
    Center,
    Top,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum TextWritingModeType {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, mln_wire::Wire)]
#[repr(u8)]
pub enum LightAnchorType {
    #[default]
    Map,
    Viewport,
}

/// Implements `as_str` and `FromStr` for a style enum from each value's name
/// in a style. The `match`es are exhaustive, so every value has a name.
macro_rules! style_spec_names {
    ($t:ident { $($variant:ident => $name:literal),* $(,)? }) => {
        impl $t {
            /// The value's name in a style.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }
        }

        impl FromStr for $t {
            type Err = ParseEnumError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($name => Ok(Self::$variant),)*
                    _ => Err(ParseEnumError),
                }
            }
        }
    };
}

style_spec_names!(VisibilityType {
    Visible => "visible",
    None => "none",
});

style_spec_names!(TranslateAnchorType {
    Map => "map",
    Viewport => "viewport",
});

style_spec_names!(RasterResamplingType {
    Linear => "linear",
    Nearest => "nearest",
});

style_spec_names!(LayerBlendType {
    Normal => "normal",
    Multiply => "multiply",
    Color => "color",
    Luminosity => "luminosity",
    PlusLighter => "plus-lighter",
    Screen => "screen",
    Overlay => "overlay",
    Difference => "difference",
    Exclusion => "exclusion",
    SoftLight => "soft-light",
    HardLight => "hard-light",
    Darken => "darken",
    Lighten => "lighten",
    ColorDodge => "color-dodge",
    ColorBurn => "color-burn",
    Hue => "hue",
    Saturation => "saturation",
});

style_spec_names!(ResamplingType {
    Linear => "linear",
    Nearest => "nearest",
});

style_spec_names!(HillshadeIlluminationAnchorType {
    Map => "map",
    Viewport => "viewport",
});

style_spec_names!(RotateAnchorType {
    Map => "map",
    Viewport => "viewport",
});

style_spec_names!(CirclePitchScaleType {
    Map => "map",
    Viewport => "viewport",
});

style_spec_names!(LineCapType {
    Round => "round",
    Butt => "butt",
    Square => "square",
});

style_spec_names!(LineJoinType {
    Miter => "miter",
    Bevel => "bevel",
    Round => "round",
});

style_spec_names!(SymbolPlacementType {
    Point => "point",
    Line => "line",
    LineCenter => "line-center",
});

style_spec_names!(SymbolAnchorType {
    Center => "center",
    Left => "left",
    Right => "right",
    Top => "top",
    Bottom => "bottom",
    TopLeft => "top-left",
    TopRight => "top-right",
    BottomLeft => "bottom-left",
    BottomRight => "bottom-right",
});

style_spec_names!(SymbolHeightAnchorType {
    Ground => "ground",
    Absolute => "absolute",
});

style_spec_names!(SymbolZOrderType {
    Auto => "auto",
    ViewportY => "viewport-y",
    Source => "source",
});

style_spec_names!(TextJustifyType {
    Auto => "auto",
    Center => "center",
    Left => "left",
    Right => "right",
});

style_spec_names!(TextTransformType {
    None => "none",
    Uppercase => "uppercase",
    Lowercase => "lowercase",
});

style_spec_names!(TextWritingModeType {
    Horizontal => "horizontal",
    Vertical => "vertical",
});

style_spec_names!(AlignmentType {
    Map => "map",
    Viewport => "viewport",
    Auto => "auto",
});

style_spec_names!(TextRotationAlignmentType {
    Map => "map",
    Viewport => "viewport",
    ViewportGlyph => "viewport-glyph",
    Auto => "auto",
});

style_spec_names!(IconTextFitType {
    None => "none",
    Both => "both",
    Width => "width",
    Height => "height",
});

style_spec_names!(IconOverlapType {
    Undefined => "undefined",
    Never => "never",
    Always => "always",
    Cooperative => "cooperative",
});

style_spec_names!(VerticalAlign {
    Bottom => "bottom",
    Center => "center",
    Top => "top",
});

style_spec_names!(LightAnchorType {
    Map => "map",
    Viewport => "viewport",
});

style_spec_names!(HillshadeMethodType {
    Standard => "standard",
    Basic => "basic",
    Combined => "combined",
    Igor => "igor",
    Multidirectional => "multidirectional",
});

/// Implements `Interpolate` for enums, which aren't interpolated:
/// interpolation returns the first value.
macro_rules! uninterpolated_enums {
    ($($t:ty),* $(,)?) => {
        $(impl crate::interpolate::Interpolate for $t {
            fn interpolate(&self, _to: &Self, _t: f64) -> Self {
                *self
            }
        })*
    };
}

uninterpolated_enums!(
    VisibilityType,
    LineCapType,
    LineJoinType,
    RasterResamplingType,
    ResamplingType,
    LayerBlendType,
    HillshadeIlluminationAnchorType,
    HillshadeMethodType,
    TranslateAnchorType,
    RotateAnchorType,
    CirclePitchScaleType,
    SymbolPlacementType,
    SymbolHeightAnchorType,
    SymbolZOrderType,
    AlignmentType,
    TextRotationAlignmentType,
    TextJustifyType,
    SymbolAnchorType,
    TextTransformType,
    IconTextFitType,
    IconOverlapType,
    TextWritingModeType,
    LightAnchorType,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_parses_and_prints_its_names() {
        assert_eq!("visible".parse(), Ok(VisibilityType::Visible));
        assert_eq!("none".parse(), Ok(VisibilityType::None));
        assert_eq!("hidden".parse::<VisibilityType>(), Err(ParseEnumError));
        assert_eq!(VisibilityType::None.as_str(), "none");
    }

    #[test]
    fn anchors_parse_and_print_their_names() {
        assert_eq!("bottom-right".parse(), Ok(SymbolAnchorType::BottomRight));
        assert_eq!(TextVariableAnchorType::TopLeft.as_str(), "top-left");
    }
}
