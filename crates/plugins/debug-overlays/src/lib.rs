//! Layer and expression plugins for visual map debugging:
//!
//! - [`CollisionBoxesPlugin`], `org.maplibre.collision-boxes`: a layer
//!   without a source that draws the boxes and circles symbol placement
//!   tested for the frame's labels and icons, by whether they placed.
//! - [`TileBoundariesPlugin`], `org.maplibre.tile-boundaries`: a layer of a
//!   source of any type that draws the edges and ids of the tiles the source
//!   renders.
//! - [`TileDebugColorPlugin`], `org.maplibre.tile-debug-color`: a
//!   `TILE`-dependent expression function that hashes canonical `(z, x, y)`
//!   into a deterministic per-tile color.
//!
//! Built solely on [`mln_plugin`], they register identically on an
//! in-process `mln_engine::RegistryBuilder` and on a C Plugin ABI host
//! (`mln_plugin_c::RegistryBuilder`).

#![forbid(unsafe_code)]

mod collision_boxes;
mod font;
mod program;
mod quads;
mod tile_boundaries;
mod tile_debug_color;

pub use collision_boxes::{COLLISION_BOXES_LAYER_TYPE, CollisionBoxesInstance, CollisionBoxesPlugin};
pub use tile_boundaries::{TILE_BOUNDARIES_LAYER_TYPE, TileBoundariesInstance, TileBoundariesPlugin};
pub use tile_debug_color::{TILE_DEBUG_COLOR_EXPRESSION, TileDebugColorPlugin};
