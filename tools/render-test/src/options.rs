use std::time::Duration;

use mln_style::geometry::Point;
use mln_style::size::Size;
use serde::Deserialize;

use crate::operations::{Operation, parse_operations};

/// The fraction of a test's pixels that may differ from its expected image
/// unless the test says otherwise: the suite's default.
const DEFAULT_ALLOWED: f64 = 0.00025;
/// The color difference, from 0 to 1, past which a pixel differs unless the
/// test says otherwise: the suite's default.
const DEFAULT_THRESHOLD: f64 = 0.1285;

/// How the map of a test renders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MapMode {
    /// Frames of a map that keeps rendering, on a clock that only the
    /// test's timed waits move: its animations, transitions and fades run
    /// as far as they say. The mode of the tests that time their waits or
    /// set a fade duration.
    Continuous,
    /// A still image of the camera's view, which shows every animation,
    /// transition and fade as ended.
    #[default]
    Static,
    /// A still image of each tile that covers the camera's view, put
    /// together.
    Tile,
}

/// How far the skirts of terrain tiles reach down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerrainSkirtLength {
    #[default]
    Auto,
    None,
}

/// What a query test queries.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum QueryGeometry {
    Point([f64; 2]),
    Box([[f64; 2]; 2]),
}

impl QueryGeometry {
    /// The point, or the box's corners.
    #[must_use]
    pub fn points(&self) -> (Point<f64>, Option<Point<f64>>) {
        match self {
            QueryGeometry::Point([x, y]) => (Point::new(*x, *y), None),
            QueryGeometry::Box([[x0, y0], [x1, y1]]) => (Point::new(*x0, *y0), Some(Point::new(*x1, *y1))),
        }
    }
}

/// A query test's rendered-feature query.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub geometry: QueryGeometry,
    /// The layers to query, or every layer.
    pub layers: Option<Vec<String>>,
    /// The filter that the features must match, as JSON.
    pub filter: Option<serde_json::Value>,
}

/// A test's options: its style's `metadata.test`.
#[derive(Debug)]
pub struct TestOptions {
    /// The map's size, in logical pixels.
    pub size: Size,
    pub pixel_ratio: f32,
    /// The fraction of the pixels that may differ from the expected image.
    pub allowed: f64,
    /// The color difference, from 0 to 1, past which a pixel differs.
    pub threshold: f64,
    pub map_mode: MapMode,
    /// How long a continuous map's symbols and patterns fade: the test's
    /// `fadeDuration` if its first operation is `idle`, and none without an
    /// `idle`. GL JS's harness keeps its map repainting, so the map never
    /// goes idle, and fades nothing, until an `idle` lets it; the runner's
    /// map, which goes idle on its own, fades from its first idle on, and
    /// can't start fading after other operations.
    pub fade_duration: Duration,
    pub cross_source_collisions: bool,
    pub terrain_skirt_length: TerrainSkirtLength,
    pub axonometric: bool,
    pub x_skew: f64,
    pub y_skew: f64,
    pub max_pitch: Option<f64>,
    pub max_zoom: Option<f64>,
    /// Whether the image shows the camera's padding, as GL JS's
    /// `showPadding` draws it.
    pub show_padding: bool,
    /// Whether the image shows the boundaries of the tiles of one of the
    /// style's sources: the test's `debug`.
    pub tile_boundaries: bool,
    /// Whether the image shows the boxes and circles that symbol placement
    /// tested: the test's `collisionDebug`.
    pub collision_boxes: bool,
    /// The part of the render the test expects, in physical pixels from its
    /// bottom-left corner, if not all of it.
    pub report_size: Option<Size>,
    /// The query of a query test, or `None` for a render test.
    pub query: Option<Query>,
    pub operations: Vec<Operation>,
    /// The pairs of sources whose swap the test renders the same as it
    /// is, each pair in turn.
    pub source_replace: Vec<(String, String)>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawOptions {
    width: Option<u32>,
    height: Option<u32>,
    pixel_ratio: Option<f64>,
    allowed: Option<f64>,
    threshold: Option<f64>,
    map_mode: Option<MapMode>,
    fade_duration: Option<f64>,
    cross_source_collisions: Option<bool>,
    terrain_skirt_length: Option<TerrainSkirtLength>,
    axonometric: Option<bool>,
    skew: Option<[f64; 2]>,
    max_pitch: Option<f64>,
    max_zoom: Option<f64>,
    show_padding: Option<bool>,
    debug: Option<bool>,
    collision_debug: Option<bool>,
    report_width: Option<u32>,
    report_height: Option<u32>,
    query_geometry: Option<QueryGeometry>,
    query_options: Option<RawQueryOptions>,
    #[serde(default)]
    operations: Vec<serde_json::Value>,
    #[serde(rename = "source-replace", default)]
    source_replace: Vec<SourceReplace>,
}

#[derive(Deserialize, Default)]
struct RawQueryOptions {
    layers: Option<Vec<String>>,
    filter: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct SourceReplace {
    replace: String,
    with: String,
}

/// The options of the test whose style is `style`.
///
/// # Errors
///
/// When `metadata.test` or one of its operations doesn't parse.
pub(crate) fn parse_options(style: &serde_json::Value) -> Result<TestOptions, String> {
    let raw: RawOptions = match style.pointer("/metadata/test") {
        Some(test) => RawOptions::deserialize(test).map_err(|e| format!("Invalid metadata.test: {e}"))?,
        None => RawOptions::default(),
    };
    let operations = parse_operations(&raw.operations)?;
    let timed = operations.iter().any(|operation| matches!(operation, Operation::Wait(Some(_))));
    let map_mode = raw.map_mode.unwrap_or(if timed || raw.fade_duration.is_some() {
        MapMode::Continuous
    } else {
        MapMode::Static
    });
    let fade_duration = Duration::try_from_secs_f64(raw.fade_duration.unwrap_or(0.0) / 1000.0).map_err(|_| {
        format!("Invalid metadata.test: fadeDuration is a number of milliseconds, not {:?}", raw.fade_duration)
    })?;
    let fade_duration = match operations.iter().position(|operation| *operation == Operation::Idle) {
        Some(0) => fade_duration,
        // The map's fade duration is set as it's made.
        Some(_) if fade_duration > Duration::ZERO => {
            return Err("Unsupported: fadeDuration with an idle after other operations".to_owned());
        }
        _ => Duration::ZERO,
    };
    let tile = mln_style::constants::TILE_SIZE as u32;
    let size = if map_mode == MapMode::Tile {
        Size::new(tile, tile)
    } else {
        Size::new(raw.width.unwrap_or(512), raw.height.unwrap_or(512))
    };
    let [x_skew, y_skew] = raw.skew.unwrap_or([0.0, 1.0]);
    let query = raw.query_geometry.map(|geometry| {
        let options = raw.query_options.unwrap_or_default();
        Query { geometry, layers: options.layers, filter: options.filter }
    });
    Ok(TestOptions {
        size,
        pixel_ratio: raw.pixel_ratio.unwrap_or(1.0) as f32,
        allowed: raw.allowed.unwrap_or(DEFAULT_ALLOWED),
        threshold: raw.threshold.unwrap_or(DEFAULT_THRESHOLD),
        map_mode,
        fade_duration,
        cross_source_collisions: raw.cross_source_collisions.unwrap_or(true),
        terrain_skirt_length: raw.terrain_skirt_length.unwrap_or_default(),
        axonometric: raw.axonometric.unwrap_or(false),
        x_skew,
        y_skew,
        max_pitch: raw.max_pitch,
        max_zoom: raw.max_zoom,
        show_padding: raw.show_padding.unwrap_or(false),
        tile_boundaries: raw.debug.unwrap_or(false),
        collision_boxes: raw.collision_debug.unwrap_or(false),
        report_size: (raw.report_width.is_some() || raw.report_height.is_some()).then(|| {
            // As GL JS's harness computes it, in f64.
            let physical = |logical: u32| (f64::from(logical) * raw.pixel_ratio.unwrap_or(1.0)).floor() as u32;
            Size::new(
                raw.report_width.unwrap_or(physical(size.width)),
                raw.report_height.unwrap_or(physical(size.height)),
            )
        }),
        query,
        operations,
        source_replace: raw.source_replace.into_iter().map(|pair| (pair.replace, pair.with)).collect(),
    })
}
