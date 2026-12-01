//! The comparison of a test's render with its expected images, and of a
//! query test's features with its expected features.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use mln_engine::image::decode_image;
use mln_engine::tile::feature::Feature;
use mln_style::bitmap::PremultipliedImage;
use mln_style::feature::Value;

/// The files in `dir` whose names start with "expected" and end with
/// `extension`, sorted by name.
#[must_use]
pub(crate) fn expected_files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("expected") && name.ends_with(extension))
        })
        .collect();
    files.sort();
    files
}

/// How a render compares with the closest of its expected images.
pub(crate) struct ImageComparison {
    /// The fraction of the pixels that differ.
    pub(crate) difference: f64,
    /// The expected image's PNG.
    pub(crate) expected: Vec<u8>,
    /// The differing pixels, drawn over a faded copy of the render.
    pub(crate) diff: PremultipliedImage,
}

/// Compares `actual` with each of `expected`, PNG files, and returns the
/// closest: the one with the fewest differing pixels. An expected image of
/// another size differs in every pixel.
///
/// # Errors
///
/// When there is no expected image, or one doesn't read or decode.
pub(crate) fn compare_image(
    actual: &PremultipliedImage,
    expected: &[PathBuf],
    threshold: f64,
) -> Result<ImageComparison, String> {
    let mut closest: Option<ImageComparison> = None;
    for file in expected {
        let png = std::fs::read(file).map_err(|e| format!("Failed to read {}: {e}", file.display()))?;
        let image = decode_image(&png).map_err(|e| format!("Failed to decode {}: {e}", file.display()))?;
        let mut diff = PremultipliedImage::new(actual.size);
        let difference = if image.size == actual.size {
            let pixels = image_diff::differing_pixels(
                &actual.data,
                &image.data,
                actual.size.width,
                actual.size.height,
                threshold,
                Some(&mut diff.data),
            );
            pixels as f64 / actual.size.area() as f64
        } else {
            1.0
        };
        if closest.as_ref().is_none_or(|closest| difference < closest.difference) {
            closest = Some(ImageComparison { difference, expected: png, diff });
        }
        if difference == 0.0 {
            break;
        }
    }
    closest.ok_or_else(|| "The test has no expected image".to_owned())
}

/// The JSON of query results, as `expected.json` holds them: each feature's
/// GeoJSON with its `source`, its `sourceLayer` if it has one, and its
/// `state`.
#[must_use]
pub(crate) fn features_json(features: &[Feature]) -> serde_json::Value {
    let features = features.iter().map(|feature| {
        let mut json = serde_json::Map::from(&geojson::Feature::from(&feature.to_geojson_feature()));
        json.insert("source".to_owned(), feature.source.clone().into());
        if !feature.source_layer.is_empty() {
            json.insert("sourceLayer".to_owned(), feature.source_layer.clone().into());
        }
        json.insert("state".to_owned(), serde_json::Value::from(&Value::Object(feature.state.clone())));
        serde_json::Value::Object(json)
    });
    serde_json::Value::Array(features.collect())
}

/// Whether `actual` and `expected` are equal JSON, with numbers, and
/// strings that start with numbers, equal to six significant digits, as GL
/// JS's harness compares them.
#[must_use]
pub(crate) fn json_equal(actual: &serde_json::Value, expected: &serde_json::Value) -> bool {
    deep_equal(&Value::from(actual.clone()), &Value::from(expected.clone()))
}

/// A line diff of `actual`'s and `expected`'s pretty JSON, as HTML.
#[must_use]
pub(crate) fn json_diff(actual: &serde_json::Value, expected: &serde_json::Value) -> String {
    let pretty = |value| serde_json::to_string_pretty(value).expect("JSON serializes");
    let (actual, expected) = (pretty(actual), pretty(expected));
    let (actual, expected): (Vec<_>, Vec<_>) = (actual.lines().collect(), expected.lines().collect());
    let mut diff = String::from("<pre>\n");
    for i in 0..actual.len().max(expected.len()) {
        match (actual.get(i), expected.get(i)) {
            (Some(a), Some(e)) if a == e => writeln!(diff, "{}", escape(a)),
            (Some(a), Some(e)) => writeln!(diff, "<b>-{}</b>\n<b>+{}</b>", escape(e), escape(a)),
            (Some(a), None) => writeln!(diff, "+{}", escape(a)),
            (None, Some(e)) => writeln!(diff, "-{}", escape(e)),
            (None, None) => unreachable!(),
        }
        .expect("writing to a String");
    }
    diff.push_str("</pre>");
    diff
}

/// `text` with HTML's special characters escaped.
#[must_use]
pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Uint(n) => Some(*n as f64),
        Value::Int(n) => Some(*n as f64),
        Value::Double(n) => Some(*n),
        _ => None,
    }
}

/// `n` cut to six significant digits, twice, so that cutting a cut number
/// doesn't change it (`floor(8.16598 * 100000) / 100000` is 8.16597).
fn strip_precision(n: f64) -> f64 {
    if n == 0.0 {
        return n;
    }
    let multiplier = 10f64.powf((6.0 - n.abs().log10().ceil()).max(0.0));
    let once = (n * multiplier).floor() / multiplier;
    (once * multiplier).floor() / multiplier
}

fn deep_equal(a: &Value, b: &Value) -> bool {
    if let (Some(a), Some(b)) = (number(a), number(b)) {
        return strip_precision(a) == strip_precision(b);
    }
    match (a, b) {
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| deep_equal(a, b)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, a)| b.get(key).is_some_and(|b| deep_equal(a, b)))
        }
        (Value::String(a), Value::String(b)) if a != b => {
            let prefix = |s: &str| mln_style::string::float_prefix(s).parse::<f64>().ok();
            matches!((prefix(a), prefix(b)), (Some(a), Some(b)) if strip_precision(a) == strip_precision(b))
        }
        (a, b) => a == b,
    }
}

#[cfg(test)]
mod tests {
    use mln_style::size::Size;

    use super::*;

    fn solid(rgba: [u8; 4]) -> PremultipliedImage {
        let mut image = PremultipliedImage::new(Size::new(4, 4));
        for pixel in image.data.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&rgba);
        }
        image
    }

    fn write_png(dir: &Path, name: &str, image: &PremultipliedImage) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, mln_engine::image::encode_png(image)).unwrap();
        path
    }

    #[test]
    fn the_closest_expected_image_wins() {
        let dir = tempfile::tempdir().unwrap();
        let red = write_png(dir.path(), "expected.png", &solid([255, 0, 0, 255]));
        let blue = write_png(dir.path(), "expected-other.png", &solid([0, 0, 255, 255]));
        let small = write_png(dir.path(), "expected-small.png", &PremultipliedImage::new(Size::new(2, 2)));
        assert_eq!(expected_files(dir.path(), ".png"), [blue.clone(), small.clone(), red.clone()]);

        let actual = solid([0, 0, 255, 255]);
        let compared = compare_image(&actual, &[red.clone(), blue.clone()], 0.1).unwrap();
        assert_eq!(compared.difference, 0.0);
        assert_eq!(compared.expected, std::fs::read(&blue).unwrap());

        let compared = compare_image(&solid([0, 255, 0, 255]), &[small, red], 0.1).unwrap();
        assert_eq!(compared.difference, 1.0);
        assert!(compare_image(&actual, &[], 0.1).is_err());
    }

    #[test]
    fn json_compares_to_six_significant_digits() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert!(json_equal(&json(r#"[{"a": 1.0000001, "b": "2.0000001px"}]"#), &json(r#"[{"b": "2px", "a": 1}]"#)));
        assert!(!json_equal(&json(r#"{"a": 1.00001}"#), &json(r#"{"a": 1}"#)));
        assert!(!json_equal(&json(r#"{"a": 1}"#), &json(r#"{"a": 1, "b": 2}"#)));
        assert!(!json_equal(&json(r#""a""#), &json(r#""b""#)));
        assert!(json_diff(&json("[1, 2]"), &json("[1, 3]")).contains("<b>-  3</b>\n<b>+  2</b>"));
    }
}
