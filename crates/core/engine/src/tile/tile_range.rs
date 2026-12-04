use std::ops::RangeInclusive;

use mln_style::constants;
use mln_style::crs::{WorldBox, WorldMapping};
use mln_style::geo::{LatLng, LatLngBounds};
use mln_style::geometry::Point;
use mln_style::math::{clamp_f64, wrap};
use mln_style::range::Range;
use mln_style::tile_id::CanonicalTileID;

use crate::geo::projection::Projection;

/// Maps a finite interval `[min, max]` clipped to `[valid_min, valid_max]`
/// onto inclusive tile indices at a level with `max_tile` tiles per axis.
/// Returns `None` when the interval lies outside the valid band (or only
/// touches its boundary from outside for a non-degenerate interval).
fn axis_tile_range(min: f64, max: f64, valid_min: f64, valid_max: f64, max_tile: f64) -> Option<(u32, u32)> {
    if !min.is_finite() || !max.is_finite() || min > max || max < valid_min || min > valid_max {
        return None;
    }
    if min < max && (max <= valid_min || min >= valid_max) {
        return None;
    }
    let valid_first = clamp_f64((valid_min * max_tile).floor(), 0.0, max_tile - 1.0);
    let valid_last = clamp_f64((valid_max * max_tile).ceil() - 1.0, valid_first, max_tile - 1.0);
    let c_min = min.max(valid_min);
    let c_max = max.min(valid_max);
    let first = clamp_f64((c_min * max_tile).floor(), valid_first, valid_last);
    // The last tile before the edge, and never one before the first, which
    // `contains` would take for a range across the antimeridian.
    let last = clamp_f64((c_max * max_tile).ceil() - 1.0, first, valid_last);
    Some((first as u32, last as u32))
}

struct ZoomSpans {
    cols: [Option<RangeInclusive<u32>>; 2],
    rows: RangeInclusive<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileRange {
    pub(crate) range: Range<Point<u32>>,
    pub(crate) zoom_range: Range<u8>,
}

impl TileRange {
    /// Compute the range of tiles covered by the bounds at `max_zoom`.
    #[must_use]
    pub(crate) fn from_lat_lng_bounds_range(bounds: &LatLngBounds, mut min_zoom: u8, mut max_zoom: u8) -> TileRange {
        if min_zoom > max_zoom {
            std::mem::swap(&mut min_zoom, &mut max_zoom);
        }

        // Wrap the west edge into the world and keep the bounds' width, so
        // unwrapped longitudes name the same columns as wrapped ones. `%` (fmod)
        // is exact, so it goes first, before any rounding: a huge longitude
        // still lands on its own meridian. The width of bounds with huge
        // longitudes can overflow to infinity, which covers the world. An
        // inverted interval counts as its west edge.
        let west = wrap(bounds.west() % constants::DEGREES_MAX, -constants::LONGITUDE_MAX, constants::LONGITUDE_MAX);
        let width = f64::max(bounds.east() - bounds.west(), 0.0);
        let covers_world = width.is_nan() || width >= constants::DEGREES_MAX;
        let max_tile = 2.0f64.powf(f64::from(max_zoom));
        // `LatLng::new` fails only for a NaN or infinite edge, which these
        // finite, in-range edges can't be.
        let (Ok(sw), Ok(ne)) = (
            LatLng::new(bounds.south(), west),
            LatLng::new(bounds.north(), if covers_world { west } else { west + width }),
        ) else {
            debug_assert!(false, "LatLng from LatLngBounds coordinates");
            let max = (max_tile - 1.0) as u32;
            return TileRange {
                range: Range::new(Point::new(0, 0), Point::new(max, max)),
                zoom_range: Range::new(min_zoom, max_zoom),
            };
        };
        let sw_proj = Projection::project_zoom(&sw, i32::from(max_zoom));
        let ne_proj = Projection::project_zoom(&ne, i32::from(max_zoom));

        // An east edge at 180° ends in the last column. Uncapped, it would
        // name the column past the last, which wraps to column 0. A west edge
        // just under 180° can round to 180° when projected, so it's capped
        // too.
        let west_column = sw_proj.x.floor().min(max_tile - 1.0);
        let east_column = if west + width <= constants::LONGITUDE_MAX {
            ne_proj.x.floor().min(max_tile - 1.0)
        } else {
            ne_proj.x.floor()
        };
        let mut min_x = 0u32;
        let mut max_x = (max_tile - 1.0) as u32;
        // Bounds that reach every column cover the world. Otherwise, bounds
        // that cross the antimeridian end east of the last column, and wrap.
        if !covers_world && east_column - west_column + 1.0 < max_tile {
            min_x = west_column as u32;
            max_x = (if east_column < max_tile { east_column } else { east_column - max_tile }) as u32;
        }
        let min_y = clamp_f64(ne_proj.y.floor(), 0.0, max_tile) as u32;
        let max_y = clamp_f64(sw_proj.y.floor(), 0.0, max_tile) as u32;

        TileRange {
            range: Range::new(Point::new(min_x, min_y), Point::new(max_x, max_y)),
            zoom_range: Range::new(min_zoom, max_zoom),
        }
    }

    /// Compute the range of tiles covered by the bounds.
    #[must_use]
    pub fn from_lat_lng_bounds(bounds: &LatLngBounds, z: u8) -> TileRange {
        Self::from_lat_lng_bounds_range(bounds, z, z)
    }

    /// The tiles from `min_zoom` to `max_zoom` that a rectangle in the world
    /// square covers part of: a tile that the rectangle only touches at its
    /// edge doesn't count. A rectangle as thin as a line covers the tiles it
    /// lies in, east and south of a tile edge it lies on, and one outside the
    /// square covers none.
    #[must_use]
    pub fn from_world_box(world_box: &WorldBox, min_zoom: u8, max_zoom: u8) -> TileRange {
        Self::from_world_box_in(world_box, WorldBox::FULL, false, min_zoom, max_zoom)
    }

    /// Like [`from_world_box`](Self::from_world_box), clipped to
    /// `world.valid_world_box()` and wrapping horizontal coordinates modulo
    /// `1.0` when `world.wraps()` is true (producing `range.min.x > range.max.x`
    /// when the box crosses the seam at `x = 0` / `x = 1`).
    #[must_use]
    pub fn from_world_box_for(world: &WorldMapping, world_box: &WorldBox, min_zoom: u8, max_zoom: u8) -> TileRange {
        Self::from_world_box_in(world_box, world.valid_world_box(), world.wraps(), min_zoom, max_zoom)
    }

    fn from_world_box_in(
        world_box: &WorldBox,
        valid_box: WorldBox,
        wraps: bool,
        mut min_zoom: u8,
        mut max_zoom: u8,
    ) -> TileRange {
        if min_zoom > max_zoom {
            std::mem::swap(&mut min_zoom, &mut max_zoom);
        }
        let empty = TileRange { range: Range::new(Point::new(0, 0), Point::new(0, 0)), zoom_range: Range::new(1, 0) };
        let WorldBox { min, max } = *world_box;
        if !(min.x.is_finite() && max.x.is_finite() && min.x <= max.x) {
            return empty;
        }
        let max_tile = 2.0f64.powf(f64::from(max_zoom));
        let Some((min_y, max_y)) = axis_tile_range(min.y, max.y, valid_box.min.y, valid_box.max.y, max_tile) else {
            return empty;
        };
        let (min_x, max_x) = if wraps {
            let width = max.x - min.x;
            if width >= 1.0 {
                (0, (max_tile - 1.0) as u32)
            } else {
                let w_min = min.x.rem_euclid(1.0);
                let w_max = w_min + width;
                let first_col = clamp_f64((w_min * max_tile).floor(), 0.0, max_tile - 1.0);
                let last_col = ((w_max * max_tile).ceil() - 1.0).max(first_col);
                if last_col - first_col + 1.0 >= max_tile {
                    (0, (max_tile - 1.0) as u32)
                } else {
                    let end_col = if last_col < max_tile { last_col } else { last_col - max_tile };
                    (first_col as u32, end_col as u32)
                }
            }
        } else {
            let Some(x_range) = axis_tile_range(min.x, max.x, valid_box.min.x, valid_box.max.x, max_tile) else {
                return empty;
            };
            x_range
        };
        TileRange {
            range: Range::new(Point::new(min_x, min_y), Point::new(max_x, max_y)),
            zoom_range: Range::new(min_zoom, max_zoom),
        }
    }

    /// Whether this range contains no tiles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zoom_range.min > self.zoom_range.max
    }

    /// Resolves this range at zoom `z` into `(col_spans, row_span)`.
    fn spans_at_zoom(&self, z: u8) -> Option<ZoomSpans> {
        if self.is_empty() || z < self.zoom_range.min || z > self.zoom_range.max {
            return None;
        }
        if z == 0 {
            return Some(ZoomSpans { cols: [Some(0..=0), None], rows: 0..=0 });
        }
        let dz = u32::from(self.zoom_range.max - z);
        let shift = |v: u32| if dz >= 32 { 0 } else { v >> dz };
        let (x0, x1) = (shift(self.range.min.x), shift(self.range.max.x));
        let (y0, y1) = (shift(self.range.min.y), shift(self.range.max.y));
        let cols = if self.range.min.x > self.range.max.x {
            let max_col = ((1u64 << u32::from(z.min(32))) - 1) as u32;
            if x0 <= x1 { [Some(0..=max_col), None] } else { [Some(x0..=max_col), Some(0..=x1)] }
        } else {
            [Some(x0..=x1), None]
        };
        Some(ZoomSpans { cols, rows: y0..=y1 })
    }

    /// Calls `f` with every canonical tile in this range at `z`, when `z` is
    /// within the range's zoom span.
    pub fn for_each_at_zoom(&self, z: u8, mut f: impl FnMut(CanonicalTileID)) {
        let Some(ZoomSpans { cols, rows }) = self.spans_at_zoom(z) else {
            return;
        };
        for span in cols.into_iter().flatten() {
            for x in span {
                for y in rows.clone() {
                    f(CanonicalTileID::new(z, x, y));
                }
            }
        }
    }

    /// The number of canonical tiles in this range at `z`, saturating at `u64::MAX`.
    #[must_use]
    pub fn count_at_zoom(&self, z: u8) -> u64 {
        let Some(ZoomSpans { cols, rows }) = self.spans_at_zoom(z) else {
            return 0;
        };
        let span_len = |r: RangeInclusive<u32>| u64::from(*r.end()) - u64::from(*r.start()) + 1;
        let col_count: u64 = cols.into_iter().flatten().map(span_len).sum();
        col_count.saturating_mul(span_len(rows))
    }

    #[must_use]
    pub fn contains(&self, tile_id: &CanonicalTileID) -> bool {
        if tile_id.z <= self.zoom_range.max && tile_id.z >= self.zoom_range.min {
            if tile_id.z == 0 {
                return true;
            }
            let dz = self.zoom_range.max - tile_id.z;
            let x0 = self.range.min.x.wrapping_shr(u32::from(dz));
            let x1 = self.range.max.x.wrapping_shr(u32::from(dz));
            let y0 = self.range.min.y.wrapping_shr(u32::from(dz));
            let y1 = self.range.max.y.wrapping_shr(u32::from(dz));
            return (if self.range.min.x > self.range.max.x {
                // For wrapped bounds
                tile_id.x >= x0 || tile_id.x <= x1
            } else {
                tile_id.x <= x1 && tile_id.x >= x0
            }) && tile_id.y <= y1
                && tile_id.y >= y0;
        }
        false
    }
}

#[cfg(test)]
#[path = "tile_range_test.rs"]
mod tests;
