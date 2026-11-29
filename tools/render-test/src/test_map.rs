use std::path::PathBuf;

use mln_engine::tile::feature::Feature;
use mln_style::bitmap::PremultipliedImage;

use crate::operations::{Camera, Operation};
use crate::options::{MapMode, Query, TerrainSkirtLength, TestOptions};
use crate::padding::Padding;

/// Why a call to a [`TestMap`] failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MapError {
    /// The map rejected a value that doesn't fit, such as a property value
    /// or a filter that doesn't convert.
    #[error("{0}")]
    Invalid(String),
    /// The call failed, such as for a layer or a source that the style
    /// doesn't have.
    #[error("{0}")]
    Failed(String),
    /// The map can't do what the test asks.
    #[error("Unsupported: {0}")]
    Unsupported(String),
}

/// What a map is made for: the options of the test it renders that a map
/// is created with.
#[derive(Clone, Debug, PartialEq)]
pub struct MapConfig {
    pub map_mode: MapMode,
    pub fade_duration: std::time::Duration,
    pub size: mln_style::size::Size,
    pub pixel_ratio: f32,
    pub cross_source_collisions: bool,
    pub terrain_skirt_length: TerrainSkirtLength,
    pub max_pitch: Option<f64>,
    pub max_zoom: Option<f64>,
    /// The directories that `local://` URLs load from, in order.
    pub assets: Vec<PathBuf>,
    /// The number of workers behind the worker codec that run a still
    /// map's tile workers; 0 runs them on the map's thread pool.
    pub tile_worker_codec: usize,
}

/// A tile of the cover of a tile-mode test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

/// A map that renders the tests of one [`MapConfig`].
pub trait TestMap {
    /// Clears the map's data, sizes it and sets its projection for `options`,
    /// and loads `style`. A style that fails to load fails the next render.
    fn reset(&mut self, options: &TestOptions, style: &str) -> Result<(), MapError>;

    /// The camera of the loaded style's `center`, `zoom`, `bearing`,
    /// `pitch`, `roll` and `centerAltitude`.
    fn default_camera(&mut self) -> Result<Camera, MapError>;

    fn apply(&mut self, operation: &Operation) -> Result<(), MapError>;

    /// An image of the map, in physical pixels, once its view is loaded: a
    /// still image, or a continuous map's frame at its clock's time.
    fn render(&mut self) -> Result<PremultipliedImage, MapError>;

    /// The tiles of zoom level `zoom` that cover `camera`'s view.
    fn tile_cover(&mut self, camera: &Camera, zoom: u8) -> Result<Vec<TileId>, MapError>;

    /// The rendered features that `query` finds in the last image.
    fn query(&mut self, query: &Query) -> Result<Vec<Feature>, MapError>;

    /// The camera's padding.
    fn padding(&mut self) -> Result<Padding, MapError>;

    /// Logs what the map is waiting for, for a test that timed out.
    fn dump_debug_logs(&mut self) {}
}

/// Creates the map for a test.
pub type MapFactory = Box<dyn Fn(&MapConfig) -> Result<Box<dyn TestMap>, String>>;
