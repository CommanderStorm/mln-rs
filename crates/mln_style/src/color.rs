// Color stores a *premultiplied* color, all four channels 0..1. `parse` premultiplies; `to_array` /
// `stringify` un-premultiply back to 0..255 channels (with alpha rounded to
// two decimals). A color outside sRGB is clipped to it channel by channel, and
// keeps its unclipped red, green and blue for interpolation, as the style
// spec's Color does; so does a transparent color, whose premultiplied channels
// are all 0.

use std::f64::consts::{PI, TAU};

use crate::feature::Value;
use crate::interpolate::Interpolate;
use crate::string::to_string_double;

mod css;

/// The space a color interpolation runs in: RGB, LAB and HCL blend the
/// straight color, OKLCH the premultiplied lightness
/// and chroma, and OKLAB the premultiplied lightness, a and b.
#[derive(Clone, Copy, Debug, PartialEq, Eq, mln_wire::Wire)]
pub enum ColorSpace {
    Rgb,
    Lab,
    Hcl,
    Oklch,
    Oklab,
}

/// Stores a premultiplied color, with all four channels ranging from 0..1.
#[derive(Clone, Copy, Debug, Default, PartialEq, mln_wire::Wire)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
    /// The straight red, green and blue, which interpolation reads, when `r`,
    /// `g` and `b` can't give them back: a color outside sRGB's before they
    /// were clipped to 0..1 (the style spec's `unclippedRgb`), and a
    /// transparent color's. `None` otherwise.
    pub straight: Option<[f32; 3]>,
}

// Below these chromas a hue is missing: GL JS's for HCL, which rounds the
// chroma to four decimals, and CSS Color 4's for OKLCH
// (https://drafts.csswg.org/css-color-4/#powerless). The conversions give
// grays a tiny chroma and some hue.
const HCL_POWERLESS_CHROMA: f64 = 0.000_05;
const OKLCH_POWERLESS_CHROMA: f64 = 0.000_004;

// Conversions between sRGB, Oklab and Display P3, as the style spec's
// color_spaces.ts makes them: CSS Color 4's matrices
// (https://drafts.csswg.org/css-color-4/#color-conversion-code) in f64, and
// sRGB's transfer function odd about 0, so a color outside sRGB converts
// with its channels outside 0..1, and back.

type Vector3 = [f64; 3];
type Matrix3 = [Vector3; 3];

const LINEAR_SRGB_TO_XYZ: Matrix3 = [
    [506_752.0 / 1_228_815.0, 87_881.0 / 245_763.0, 12_673.0 / 70_218.0],
    [87_098.0 / 409_605.0, 175_762.0 / 245_763.0, 12_673.0 / 175_545.0],
    [7_918.0 / 409_605.0, 87_881.0 / 737_289.0, 1_001_167.0 / 1_053_270.0],
];
const XYZ_TO_LINEAR_SRGB: Matrix3 = [
    [12_831.0 / 3_959.0, -329.0 / 214.0, -1_974.0 / 3_959.0],
    [-851_781.0 / 878_810.0, 1_648_619.0 / 878_810.0, 36_519.0 / 878_810.0],
    [705.0 / 12_673.0, -2_585.0 / 12_673.0, 705.0 / 667.0],
];
const XYZ_TO_LMS: Matrix3 = [
    [0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
    [0.032_983_653_932_388_5, 0.929_286_861_586_343_4, 0.036_144_666_350_642_4],
    [0.048_177_189_359_624_2, 0.264_239_531_752_730_8, 0.633_547_828_469_430_9],
];
const LMS_TO_OKLAB: Matrix3 = [
    [0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
    [1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
    [0.025_904_042_465_547_8, 0.782_771_712_457_529_6, -0.808_675_754_923_077_4],
];
const OKLAB_TO_LMS: Matrix3 = [
    [1.0, 0.396_337_777_376_174_9, 0.215_803_757_309_913_6],
    [1.0, -0.105_561_345_815_658_6, -0.063_854_172_825_813_3],
    [1.0, -0.089_484_177_529_811_9, -1.291_485_548_019_409_2],
];
const LMS_TO_XYZ: Matrix3 = [
    [1.226_879_875_845_924_3, -0.557_814_994_460_217_1, 0.281_391_045_665_964_7],
    [-0.040_575_745_214_800_8, 1.112_286_803_280_317, -0.071_711_058_065_516_4],
    [-0.076_372_936_674_660_1, -0.421_493_332_402_243_2, 1.586_924_019_836_781_6],
];
const LINEAR_DISPLAY_P3_TO_XYZ: Matrix3 = [
    [608_311.0 / 1_250_200.0, 189_793.0 / 714_400.0, 198_249.0 / 1_000_160.0],
    [35_783.0 / 156_275.0, 247_089.0 / 357_200.0, 198_249.0 / 2_500_400.0],
    [0.0, 32_229.0 / 714_400.0, 5_220_557.0 / 5_000_800.0],
];

/// Past this chroma an Oklch color clips to the same sRGB color: the style
/// spec's bound, which keeps the conversion finite.
const MAX_CHROMA: f64 = 1e6;
/// The same bound on a Display P3 component.
const MAX_DISPLAY_P3_COMPONENT: f64 = 1e6;

fn multiply(m: &Matrix3, [x, y, z]: Vector3) -> Vector3 {
    [
        m[0][0] * x + m[0][1] * y + m[0][2] * z,
        m[1][0] * x + m[1][1] * y + m[1][2] * z,
        m[2][0] * x + m[2][1] * y + m[2][2] * z,
    ]
}

/// sRGB's (and Display P3's) transfer function, to linear light.
fn srgb_to_linear(x: f64) -> f64 {
    let abs = x.abs();
    if abs <= 0.040_45 { x / 12.92 } else { ((abs + 0.055) / 1.055).powf(2.4).copysign(x) }
}

fn linear_to_srgb(x: f64) -> f64 {
    let abs = x.abs();
    if abs > 0.003_130_8 { (1.055 * abs.powf(1.0 / 2.4) - 0.055).copysign(x) } else { 12.92 * x }
}

fn srgb_to_oklab(rgb: Vector3) -> Vector3 {
    let [l, m, s] = multiply(&XYZ_TO_LMS, multiply(&LINEAR_SRGB_TO_XYZ, rgb.map(srgb_to_linear)));
    multiply(&LMS_TO_OKLAB, [l.cbrt(), m.cbrt(), s.cbrt()])
}

fn oklab_to_srgb(lab: Vector3) -> Vector3 {
    let [l, m, s] = multiply(&OKLAB_TO_LMS, lab);
    multiply(&XYZ_TO_LINEAR_SRGB, multiply(&LMS_TO_XYZ, [l * l * l, m * m * m, s * s * s])).map(linear_to_srgb)
}

/// Oklch with its hue in radians, a missing (NaN) hue converting as 0.
fn oklch_to_srgb(l: f64, c: f64, h: f64) -> Vector3 {
    let hue = if h.is_nan() { 0.0 } else { h };
    let chroma = c.min(MAX_CHROMA);
    oklab_to_srgb([l, chroma * hue.cos(), chroma * hue.sin()])
}

/// Oklab through its polar form, as the style spec converts it, which bounds
/// the chroma.
fn oklab_via_oklch_to_srgb(l: f64, a: f64, b: f64) -> Vector3 {
    oklch_to_srgb(l, a.hypot(b), b.atan2(a))
}

fn display_p3_to_srgb(rgb: Vector3) -> Vector3 {
    let linear = rgb.map(|c| srgb_to_linear(c.clamp(-MAX_DISPLAY_P3_COMPONENT, MAX_DISPLAY_P3_COMPONENT)));
    multiply(&XYZ_TO_LINEAR_SRGB, multiply(&LINEAR_DISPLAY_P3_TO_XYZ, linear)).map(linear_to_srgb)
}

// CIE Lab (D50) and its polar form, HCL, as the style spec converts them
// (https://observablehq.com/@mbostock/lab-and-rgb), with sRGB's transfer
// function odd about 0 both ways.
const LAB_XN: f64 = 0.964_22;
const LAB_YN: f64 = 1.0;
const LAB_ZN: f64 = 0.825_21;
const LAB_T0: f64 = 4.0 / 29.0;
const LAB_T1: f64 = 6.0 / 29.0;
const LAB_T2: f64 = 3.0 * LAB_T1 * LAB_T1;
const LAB_T3: f64 = LAB_T1 * LAB_T1 * LAB_T1;

fn xyz_to_lab(t: f64) -> f64 {
    if t > LAB_T3 { t.powf(1.0 / 3.0) } else { t / LAB_T2 + LAB_T0 }
}

fn lab_to_xyz(t: f64) -> f64 {
    if t > LAB_T1 { t * t * t } else { LAB_T2 * (t - LAB_T0) }
}

/// The style spec's own encoding back to sRGB, whose linear part ends at
/// 0.00304.
fn xyz_to_srgb(x: f64) -> f64 {
    let abs = x.abs();
    if abs <= 0.003_04 { 12.92 * x } else { (1.055 * abs.powf(1.0 / 2.4) - 0.055).copysign(x) }
}

fn srgb_to_lab(rgb: Vector3) -> Vector3 {
    let [r, g, b] = rgb.map(srgb_to_linear);
    let y = xyz_to_lab((0.222_504_5 * r + 0.716_878_6 * g + 0.060_616_9 * b) / LAB_YN);
    let (x, z) = if r == g && g == b {
        (y, y)
    } else {
        (
            xyz_to_lab((0.436_074_7 * r + 0.385_064_9 * g + 0.143_080_4 * b) / LAB_XN),
            xyz_to_lab((0.013_932_2 * r + 0.097_104_5 * g + 0.714_173_3 * b) / LAB_ZN),
        )
    };
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn lab_to_srgb([l, a, b]: Vector3) -> Vector3 {
    let y = (l + 16.0) / 116.0;
    let x = if a.is_nan() { y } else { y + a / 500.0 };
    let z = if b.is_nan() { y } else { y - b / 200.0 };
    let (x, y, z) = (LAB_XN * lab_to_xyz(x), LAB_YN * lab_to_xyz(y), LAB_ZN * lab_to_xyz(z));
    [
        xyz_to_srgb(3.133_856_1 * x - 1.616_866_7 * y - 0.490_614_6 * z),
        xyz_to_srgb(-0.978_768_4 * x + 1.916_141_5 * y + 0.033_454 * z),
        xyz_to_srgb(0.071_945_3 * x - 0.228_991_4 * y + 1.405_242_7 * z),
    ]
}

/// HCL with its hue in radians, a missing (NaN) hue converting as 0.
fn hcl_to_srgb(l: f64, c: f64, h: f64) -> Vector3 {
    let hue = if h.is_nan() { 0.0 } else { h };
    lab_to_srgb([l, hue.cos() * c, hue.sin() * c])
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a * (1.0 - t) + b * t
}

/// How far `to` is from `from` the shorter way around, in radians.
fn hue_difference(from: f64, to: f64) -> f64 {
    let difference = to - from;
    if difference > PI {
        difference - TAU
    } else if difference < -PI {
        difference + TAU
    } else {
        difference
    }
}

/// `[l, c, h, alpha]` in the polar form of CIE Lab, the hue in radians, NaN
/// when it's missing. A color darker than black keeps its lightness below 0.
fn to_hcl(color: &Color) -> [f64; 4] {
    let [r, g, b, alpha] = color.straight_rgba().map(f64::from);
    let [l, a, b] = srgb_to_lab([r, g, b]);
    let c = (a * a + b * b).sqrt();
    [l, c, if c < HCL_POWERLESS_CHROMA { f64::NAN } else { b.atan2(a) }, alpha]
}

/// The style spec's LAB interpolation: lightness, a, b and alpha, straight.
fn interpolate_lab(from: &Color, to: &Color, t: f64) -> Color {
    let [r1, g1, b1, alpha1] = from.straight_rgba().map(f64::from);
    let [r2, g2, b2, alpha2] = to.straight_rgba().map(f64::from);
    let (lab1, lab2) = (srgb_to_lab([r1, g1, b1]), srgb_to_lab([r2, g2, b2]));
    let mix = |a: f64, b: f64| a + t * (b - a);
    let rgb = lab_to_srgb([mix(lab1[0], lab2[0]), mix(lab1[1], lab2[1]), mix(lab1[2], lab2[2])]);
    Color::from_straight(rgb, mix(alpha1, alpha2))
}

/// `[l, a, b, alpha]` in Oklab.
fn to_oklab(color: &Color) -> [f64; 4] {
    let [r, g, b, alpha] = color.straight_rgba().map(f64::from);
    let [l, a, b] = srgb_to_oklab([r, g, b]);
    [l, a, b, alpha]
}

/// `[l, c, h, alpha]` in Oklch, the hue in radians: NaN, with no chroma, when
/// it's missing.
fn to_oklch(color: &Color) -> [f64; 4] {
    let [r, g, b, alpha] = color.straight_rgba().map(f64::from);
    let [l, a, b] = srgb_to_oklab([r, g, b]);
    let c = (a * a + b * b).sqrt();
    if c <= OKLCH_POWERLESS_CHROMA { [l, 0.0, f64::NAN, alpha] } else { [l, c, b.atan2(a), alpha] }
}

// GL JS's interpolateHcl: a missing hue takes the other's, and so does the
// chroma when the other is black or white.
fn interpolate_hcl(from: &Color, to: &Color, t: f64) -> Color {
    let [l1, c1, h1, alpha1] = to_hcl(from);
    let [l2, c2, h2, alpha2] = to_hcl(to);
    let mut chroma = lerp(c1, c2, t);
    let hue = match (h1.is_nan(), h2.is_nan()) {
        (false, false) => h1 + t * hue_difference(h1, h2),
        (false, true) => {
            if l2 == 1.0 || l2 == 0.0 {
                chroma = c1;
            }
            h1
        }
        (true, false) => {
            if l1 == 1.0 || l1 == 0.0 {
                chroma = c2;
            }
            h2
        }
        (true, true) => f64::NAN,
    };
    let rgb = hcl_to_srgb(lerp(l1, l2, t), chroma, hue);
    Color::from_straight(rgb, lerp(alpha1, alpha2, t))
}

// https://drafts.csswg.org/css-color-4/#interpolation: a missing hue takes the
// other's, and lightness and chroma are premultiplied.
fn interpolate_oklch(from: &Color, to: &Color, t: f64) -> Color {
    let [l1, c1, h1, alpha1] = to_oklch(from);
    let [l2, c2, h2, alpha2] = to_oklch(to);
    let (h1, h2) = (if h1.is_nan() { h2 } else { h1 }, if h2.is_nan() { h1 } else { h2 });
    let alpha = lerp(alpha1, alpha2, t);
    let divisor = if alpha == 0.0 { 1.0 } else { alpha };
    let rgb = oklch_to_srgb(
        lerp(l1 * alpha1, l2 * alpha2, t) / divisor,
        lerp(c1 * alpha1, c2 * alpha2, t) / divisor,
        h1 + t * hue_difference(h1, h2),
    );
    Color::from_straight(rgb, alpha)
}

// https://drafts.csswg.org/css-color-4/#interpolation: lightness, a and b
// are premultiplied, and there is no hue to fix up.
fn interpolate_oklab(from: &Color, to: &Color, t: f64) -> Color {
    let [l1, a1, b1, alpha1] = to_oklab(from);
    let [l2, a2, b2, alpha2] = to_oklab(to);
    let alpha = lerp(alpha1, alpha2, t);
    let divisor = if alpha == 0.0 { 1.0 } else { alpha };
    let rgb = oklab_via_oklch_to_srgb(
        lerp(l1 * alpha1, l2 * alpha2, t) / divisor,
        lerp(a1 * alpha1, a2 * alpha2, t) / divisor,
        lerp(b1 * alpha1, b2 * alpha2, t) / divisor,
    );
    Color::from_straight(rgb, alpha)
}

/// The style spec's RGB interpolation: red, green, blue and alpha, straight.
fn interpolate_rgb(from: &Color, to: &Color, t: f64) -> Color {
    let from = from.straight_rgba().map(f64::from);
    let to = to.straight_rgba().map(f64::from);
    let [r, g, b, alpha] = from.interpolate(&to, t);
    Color::from_straight([r, g, b], alpha)
}

impl Color {
    #[must_use]
    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        debug_assert!((0.0..=1.0).contains(&r));
        debug_assert!((0.0..=1.0).contains(&g));
        debug_assert!((0.0..=1.0).contains(&b));
        debug_assert!((0.0..=1.0).contains(&a));
        Color { r, g, b, a, straight: None }
    }

    /// Internal constructor without range asserts (interpolation can
    /// transiently leave 0..1).
    #[must_use]
    pub const fn new_unchecked(r: f32, g: f32, b: f32, a: f32) -> Self {
        Color { r, g, b, a, straight: None }
    }

    /// A straight color, its channels clipped to 0..1 and premultiplied, and
    /// kept unclipped when any is outside or it's transparent: the style
    /// spec's `new Color(r, g, b, alpha, false)`.
    fn from_straight(rgb: [f64; 3], alpha: f64) -> Color {
        let a = alpha as f32;
        let [r, g, b] = rgb.map(|c| c.clamp(0.0, 1.0) as f32);
        let mut color = Color::new(r * a, g * a, b * a, a);
        if a == 0.0 || rgb.iter().any(|c| !(0.0..=1.0).contains(c)) {
            color.straight = Some(rgb.map(|c| c as f32));
        }
        color
    }

    /// The straight color, unclipped (the style spec's `unclippedRgb`).
    fn straight_rgba(&self) -> [f32; 4] {
        match self.straight {
            Some([r, g, b]) => [r, g, b, self.a],
            None if self.a == 0.0 => [0.0; 4],
            None => [self.r / self.a, self.g / self.a, self.b / self.a, self.a],
        }
    }

    #[must_use]
    pub const fn black() -> Self {
        Color::new_unchecked(0.0, 0.0, 0.0, 1.0)
    }
    #[must_use]
    pub const fn white() -> Self {
        Color::new_unchecked(1.0, 1.0, 1.0, 1.0)
    }
    #[must_use]
    pub const fn red() -> Self {
        Color::new_unchecked(1.0, 0.0, 0.0, 1.0)
    }
    #[must_use]
    pub const fn green() -> Self {
        Color::new_unchecked(0.0, 1.0, 0.0, 1.0)
    }
    #[must_use]
    pub const fn blue() -> Self {
        Color::new_unchecked(0.0, 0.0, 1.0, 1.0)
    }

    /// Parse a CSS color string as the style spec does, returning a
    /// premultiplied Color. It keeps the channels' precision rather than
    /// rounding them to 8 bits.
    #[must_use]
    pub fn parse(s: &str) -> Option<Color> {
        let (rgb, alpha) = css::parse(s)?;
        Some(Color::from_straight(rgb, alpha))
    }

    /// The straight `[r, g, b, a]` of a CSS color string, as the style spec
    /// parses it: red, green and blue are 0..1 inside sRGB and unclipped
    /// outside it.
    #[must_use]
    pub fn parse_straight(s: &str) -> Option<[f64; 4]> {
        let ([r, g, b], alpha) = css::parse(s)?;
        Some([r, g, b, alpha])
    }

    #[must_use]
    pub fn interpolate(from: &Color, to: &Color, t: f64, space: ColorSpace) -> Color {
        match space {
            ColorSpace::Rgb => interpolate_rgb(from, to, t),
            ColorSpace::Lab => interpolate_lab(from, to, t),
            ColorSpace::Hcl => interpolate_hcl(from, to, t),
            ColorSpace::Oklch => interpolate_oklch(from, to, t),
            ColorSpace::Oklab => interpolate_oklab(from, to, t),
        }
    }

    /// Un-premultiplied `[r*255, g*255, b*255, a]`, clipped to sRGB.
    #[must_use]
    pub fn to_array(&self) -> [f64; 4] {
        if self.a == 0.0 {
            let [r, g, b] = self.straight.unwrap_or_default().map(|c| f64::from(c.clamp(0.0, 1.0)) * 255.0);
            [r, g, b, 0.0]
        } else {
            let a = f64::from(self.a);
            let channel = |c: f32| f64::from(c) * 255.0 / a;
            [channel(self.r), channel(self.g), channel(self.b), a]
        }
    }

    /// `to_array` dividing in the other order, and clamped to 0..255.
    fn exact_array(&self) -> [f64; 4] {
        let a = f64::from(self.a);
        let channel = |c: f32| (f64::from(c) / a * 255.0).clamp(0.0, 255.0);
        [channel(self.r), channel(self.g), channel(self.b), a]
    }

    /// Whether the "rgba" expression of these values makes this color: the
    /// premultiplication of `mln_style`'s `rgba` expression.
    fn is_made_by(&self, [r, g, b, a]: [f64; 4]) -> bool {
        let premultiplied = |c: f64| (c / 255.0 * a) as f32;
        premultiplied(r) == self.r && premultiplied(g) == self.g && premultiplied(b) == self.b && a as f32 == self.a
    }

    #[must_use]
    pub fn to_float_array(&self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }

    #[must_use]
    pub fn stringify(&self) -> String {
        // Match GL JS's Color.toString: whole channels, alpha as is.
        let array = self.to_array();
        let channel = |value: f64| to_string_double((value + 0.5).floor());
        format!(
            "rgba({},{},{},{})",
            channel(array[0]),
            channel(array[1]),
            channel(array[2]),
            to_string_double(array[3])
        )
    }

    /// The `[r, g, b, a]` values that [`Self::serialize`] and
    /// [`Self::serialize_string`] write: `to_array` when it reproduces this
    /// color, otherwise `exact_array`.
    fn serialize_array(&self) -> [f64; 4] {
        let mut array = self.to_array();
        if !self.is_made_by(array) {
            let exact = self.exact_array();
            if self.is_made_by(exact) {
                array = exact;
            }
        }
        array
    }

    /// `rgba(r,g,b,a)` with the same precision as [`Self::serialize`], so
    /// [`Self::parse`] recovers this color without rounding channels to whole
    /// numbers.
    #[must_use]
    pub(crate) fn serialize_string(&self) -> String {
        let [r, g, b, a] = self.serialize_array();
        format!("rgba({},{},{},{})", to_string_double(r), to_string_double(g), to_string_double(b), to_string_double(a))
    }

    /// Emit as an rgba expression array for expression serialization (avoids
    /// "Bare objects invalid" parse errors in expression round trips).
    ///
    /// It writes the `to_array` values when they make this color again (the
    /// "rgba" expression premultiplies them back), and otherwise values that
    /// do, so that a serialized layer parses back to the same colors: a tile
    /// worker in another wasm instance gets its layers that way, and writes
    /// their colors into its buckets.
    #[must_use]
    pub fn serialize(&self) -> Value {
        let array = self.serialize_array();
        Value::Array(vec![
            Value::String("rgba".to_owned()),
            Value::Double(array[0]),
            Value::Double(array[1]),
            Value::Double(array[2]),
            Value::Double(array[3]),
        ])
    }
}

impl std::ops::Mul<f32> for Color {
    type Output = Color;
    fn mul(self, alpha: f32) -> Color {
        debug_assert!((0.0..=1.0).contains(&alpha));
        // The straight color, and so its unclipped channels, stay as they are.
        Color { r: self.r * alpha, g: self.g * alpha, b: self.b * alpha, a: self.a * alpha, ..self }
    }
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;

    use super::*;

    /// `parse` premultiplies; `to_array` gives the straight 0..255 channels
    /// back, even where alpha is 0.
    #[test]
    fn parse_premultiplies_and_to_array_straightens() {
        for (css, premultiplied, straight) in [
            ("rgba(255, 0, 0, 0.5)", [0.5, 0.0, 0.0, 0.5], [255.0, 0.0, 0.0, 0.5]),
            ("rgba(255, 51, 0, 1)", [1.0, 0.2, 0.0, 1.0], [255.0, 51.0, 0.0, 1.0]),
            ("rgba(255, 0, 0, 0)", [0.0, 0.0, 0.0, 0.0], [255.0, 0.0, 0.0, 0.0]),
        ] {
            let c = Color::parse(css).unwrap();
            assert_abs_diff_eq!(&[c.r, c.g, c.b, c.a][..], &premultiplied[..], epsilon = 1e-6);
            assert_abs_diff_eq!(&c.to_array()[..], &straight[..], epsilon = 1e-3);
        }
    }

    fn serialized(c: &Color) -> [f64; 4] {
        let Value::Array(a) = c.serialize() else { panic!("not an array") };
        let n = |v: &Value| match v {
            Value::Double(d) => *d,
            _ => panic!("not a number"),
        };
        [n(&a[1]), n(&a[2]), n(&a[3]), n(&a[4])]
    }

    /// What `serialize` writes makes the same color again, premultiplied as
    /// the "rgba" expression does; and it is `to_array` when that does.
    #[test]
    fn serialize_makes_the_same_color() {
        for css in ["red", "rgba(255, 0, 0, 0.5)", "rgba(170, 255, 0, 0.6)", "rgba(1, 2, 3, 0.678)", "#123456"] {
            let c = Color::parse(css).unwrap();
            let [r, g, b, a] = serialized(&c);
            let premultiplied = |v: f64| (v / 255.0 * a) as f32;
            assert_eq!((premultiplied(r), premultiplied(g), premultiplied(b), a as f32), (c.r, c.g, c.b, c.a), "{css}");
        }
        assert_eq!(serialized(&Color::parse("rgba(255, 0, 0, 0.5)").unwrap()), [255.0, 0.0, 0.0, 0.5]);
        assert_eq!(serialized(&Color::parse("rgba(1, 2, 3, 0.678)").unwrap())[3], f64::from(0.678f32));
    }

    /// `actual` is the premultiplied color `r, g, b, a`, within 1e-5.
    #[track_caller]
    fn assert_color(actual: Color, [r, g, b, a]: [f32; 4]) {
        assert_abs_diff_eq!(&[r, g, b, a][..], &[actual.r, actual.g, actual.b, actual.a][..], epsilon = 1e-5);
    }

    /// A transparent color keeps its straight channels: they blend, and
    /// they cross the wire to a worker with the color.
    #[test]
    fn a_transparent_color_keeps_its_channels() {
        let red = Color::parse("rgba(255,0,0,0)").unwrap();
        assert_color(Color::interpolate(&red, &Color::blue(), 0.5, ColorSpace::Rgb), [0.25, 0.0, 0.25, 0.5]);
        let transparent = Color::interpolate(&red, &Color::parse("rgba(0,0,255,0)").unwrap(), 0.5, ColorSpace::Rgb);
        assert_eq!(transparent.to_array(), [127.5, 0.0, 127.5, 0.0]);
        let crossed: Color = mln_wire::from_slice(&mln_wire::to_vec(&red).unwrap()).unwrap();
        assert_eq!(crossed, red);
    }

    /// A color outside sRGB clips channel by channel, and interpolation reads
    /// it unclipped, lightness below 0 included.
    #[test]
    fn interpolation_reads_a_color_outside_srgb_unclipped() {
        let green = Color::parse("color(display-p3 0 1 0)").unwrap();
        assert_color(green, [0.0, 1.0, 0.0, 1.0]);
        // Halfway to white from (-0.511_605, 1.018_266, -0.310_675), not from (0, 1, 0).
        assert_color(
            Color::interpolate(&green, &Color::white(), 0.5, ColorSpace::Rgb),
            [0.244_197_5, 1.0, 0.344_662_7, 1.0],
        );
        // Halfway from darker than black to as light a gray is black.
        let darker_than_black = Color::parse("color(display-p3 -0.1 -0.1 -0.1)").unwrap();
        let dark_gray = Color::parse("color(display-p3 0.1 0.1 0.1)").unwrap();
        for space in [ColorSpace::Hcl, ColorSpace::Lab] {
            assert_color(Color::interpolate(&darker_than_black, &dark_gray, 0.5, space), [0.0, 0.0, 0.0, 1.0]);
        }
    }
}
