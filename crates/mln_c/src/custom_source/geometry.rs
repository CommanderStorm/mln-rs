//! Custom geometry sources, whose tiles' GeoJSON the host gives on demand,
//! which each tile cuts as a GeoJSON source's would.

use std::sync::Arc;

use geojson::GeoJson;
use mln_builtins::sources::geojson::{TileFeatures, tile};
use mln_style::constants;
use mln_style::crs::WorldMapping;
use mln_style::layer::SourceKind;
use mln_style::range::Range;
use mln_style::source::{SourceTypeInfo, StyleSourceType};
use mln_style::sources::geojson::features_to_world;
use mln_style::tile_id::CanonicalTileID;

use super::TileFunctions;
use crate::log_target;

/// How the host's GeoJSON is cut into tiles, as for a GeoJSON source.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TileOptions {
    pub(crate) tolerance: f64,
    /// The size of a tile, in pixels: a power of two up to the tile extent
    /// (8192).
    pub(crate) tile_size: u16,
    pub(crate) buffer: u16,
    pub(crate) clip: bool,
    pub(crate) wrap: bool,
}

impl Default for TileOptions {
    fn default() -> Self {
        TileOptions { tolerance: 0.375, tile_size: constants::TILE_SIZE_I, buffer: 128, clip: false, wrap: false }
    }
}

/// The custom geometry source type, whose tiles' GeoJSON the host gives.
pub(crate) struct CustomGeometrySourceType;

/// A custom geometry source's options.
#[derive(Clone)]
pub(crate) struct CustomGeometrySourceOptions {
    pub(crate) tile_options: Arc<TileOptions>,
    pub(crate) zoom_range: Range<u8>,
    /// The host's functions that give the tiles' GeoJSON.
    pub(crate) tile_functions: Arc<TileFunctions<GeoJson>>,
}

impl std::fmt::Debug for CustomGeometrySourceOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomGeometrySourceOptions")
            .field("tile_options", &self.tile_options)
            .field("zoom_range", &self.zoom_range)
            .field("tile_functions", &self.tile_functions)
            .finish()
    }
}

impl StyleSourceType for CustomGeometrySourceType {
    const INFO: SourceTypeInfo =
        SourceTypeInfo { name: "custom-geometry", layer_kind: SourceKind::Geometry, from_json: false };

    type Options = CustomGeometrySourceOptions;
}

impl CustomGeometrySourceOptions {
    /// Whether tiles made for one source don't suit the other.
    pub(crate) fn differs(&self, other: &Self) -> bool {
        !Arc::ptr_eq(&self.tile_options, &other.tile_options)
            || self.zoom_range != other.zoom_range
            || !Arc::ptr_eq(&self.tile_functions, &other.tile_functions)
    }
}

/// Cuts the host's GeoJSON for tile `tile_id` with a source's `options`, at
/// its places in the world square of `world`, across the antimeridian only
/// in a world that wraps. Anything but a non-empty feature collection is an
/// empty tile, and so is one whose geometry `geo_types` can't hold, which is
/// logged.
pub(crate) fn tile_features(
    geojson: GeoJson,
    tile_id: &CanonicalTileID,
    options: &TileOptions,
    world: &WorldMapping,
) -> TileFeatures {
    if !matches!(&geojson, GeoJson::FeatureCollection(c) if !c.features.is_empty()) {
        return TileFeatures::new();
    }
    let features = match mln_style::feature::geojson::features(geojson) {
        Ok(features) => features,
        Err(e) => {
            tracing::error!(target: log_target::GENERAL, error = %e, "Invalid custom geometry tile data");
            return TileFeatures::new();
        }
    };
    let scale = f64::from(constants::EXTENT / i32::from(options.tile_size.max(1)));
    let tile_options = tile::TileOptions {
        extent: constants::EXTENT as u16,
        buffer: (scale * f64::from(options.buffer)).round() as u16,
        tolerance: scale * options.tolerance,
        ..Default::default()
    };
    let wrap = options.wrap && world.wraps();
    let features = features_to_world(features, world);
    tile::cut_tile(&features, tile_id.z, tile_id.x, tile_id.y, &tile_options, wrap, options.clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::registry;

    /// The box from 0 to 20 E and 20 to 40 N, as a host gives it.
    fn box_from_the_host() -> GeoJson {
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {},
            "geometry": {"type": "Polygon", "coordinates": [[[0, 20], [20, 20], [20, 40], [0, 40], [0, 20]]]}}]}"#
            .parse()
            .unwrap()
    }

    /// The corners, least and greatest, of the box that tile 0/0/0 of
    /// `features` has.
    fn box_corners(features: &TileFeatures) -> [(i16, i16); 2] {
        let [feature] = &features[..] else { panic!("one feature: {features:?}") };
        let Some(geo_types::Geometry::Polygon(polygon)) = &feature.geometry else { panic!("a polygon") };
        let ring = &polygon.exterior().0;
        let (xs, ys) = (ring.iter().map(|c| c.x), ring.iter().map(|c| c.y));
        [(xs.clone().min().unwrap(), ys.clone().min().unwrap()), (xs.max().unwrap(), ys.max().unwrap())]
    }

    #[test]
    fn the_hosts_geojson_is_cut_in_the_world_square_of_a_registered_projection() {
        let registry = registry();
        let identity = registry.style().projection("identity").unwrap();
        let root = CanonicalTileID::new(0, 0, 0);

        let tile = tile_features(box_from_the_host(), &root, &TileOptions::default(), identity);

        // 0 to 20 E is 0.5 to 0.61 across the identity projection's square,
        // and 40 to 20 N 0.28 to 0.39 down it.
        assert_eq!([(4096, 2276), (5006, 3186)], box_corners(&tile));
        // Mercator's square spans 0 to 20 E from 0.5 to 0.56 across it, and
        // 40 to 20 N from 0.38 to 0.44 down it.
        let tile = tile_features(box_from_the_host(), &root, &TileOptions::default(), &WorldMapping::default());
        assert_eq!([(4096, 3101), (4551, 3631)], box_corners(&tile));
    }
}
