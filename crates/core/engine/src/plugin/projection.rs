//! Direct in-process [`mln_plugin::ProjectionPlugin`] host adapter.

use mln_plugin::{
    CrsBounds as PluginBounds, CrsPoint as PluginPoint, DistanceMetric as PluginMetric, Error as PluginError,
    LatLng as PluginLatLng, ProjectionPlugin, Result as PluginResult, TileMatrixSet as PluginTms,
};
use mln_style::crs::{Crs, CrsBounds, CrsConverter, CrsLatLng, CrsPoint, DistanceMetric, TileMatrixSet};
use mln_style::expression::functions::RegisterError;

const BATCH_CHUNK: usize = 64;

struct OwnedDesc {
    name: String,
    tile_matrix_set: TileMatrixSet,
    valid_bounds: CrsBounds,
    latitude_range: [f64; 2],
    meters_per_unit: f64,
    wraps: bool,
    distance_metric: DistanceMetric,
}

/// Adapts `plugin` into an engine [`Crs`].
pub(crate) fn build_crs<P: ProjectionPlugin>(plugin: P) -> Crs {
    let owned = {
        let desc = plugin.desc();
        OwnedDesc {
            name: desc.name.to_owned(),
            tile_matrix_set: convert_tms(desc.tile_matrix_set),
            valid_bounds: convert_bounds(desc.valid_bounds),
            latitude_range: desc.latitude_range,
            meters_per_unit: desc.meters_per_unit,
            wraps: desc.wraps,
            distance_metric: convert_metric(desc.distance_metric),
        }
    };
    Crs {
        name: owned.name,
        converter: Box::new(PluginConverter(plugin)),
        tile_matrix_set: owned.tile_matrix_set,
        valid_bounds: owned.valid_bounds,
        latitude_range: owned.latitude_range,
        meters_per_unit: owned.meters_per_unit,
        wraps: owned.wraps,
        distance_metric: owned.distance_metric,
    }
}

/// Maps a projection [`RegisterError`] into a typed [`mln_plugin::Error`].
pub(crate) fn map_register_error(err: RegisterError) -> PluginError {
    match err {
        RegisterError::Duplicate(name) => {
            PluginError::already_exists(format!("projection '{name}' is already registered"))
        }
        other => PluginError::invalid_argument(other.to_string()),
    }
}

fn convert_point(p: PluginPoint) -> CrsPoint {
    CrsPoint::new(p.x, p.y)
}

fn convert_bounds(b: PluginBounds) -> CrsBounds {
    CrsBounds::new(convert_point(b.min), convert_point(b.max))
}

fn convert_tms(tms: PluginTms) -> TileMatrixSet {
    TileMatrixSet::new(convert_point(tms.origin), tms.extent_at_zoom0)
}

fn convert_metric(metric: PluginMetric) -> DistanceMetric {
    match metric {
        PluginMetric::Spherical { radius_m } => DistanceMetric::Spherical { radius_m },
        PluginMetric::Planar => DistanceMetric::Planar,
    }
}

struct PluginConverter<P>(P);

impl<P: ProjectionPlugin> CrsConverter for PluginConverter<P> {
    fn forward(&self, coords: &[CrsLatLng], out: &mut [CrsPoint]) {
        let len = coords.len().min(out.len());
        let mut in_buf = [PluginLatLng::INVALID; BATCH_CHUNK];
        let mut out_buf = [PluginPoint::INVALID; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in coords[..len].chunks(BATCH_CHUNK).zip(out[..len].chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, src) in in_buf[..n].iter_mut().zip(src_chunk) {
                *dst = PluginLatLng::new(src.latitude, src.longitude);
            }
            out_buf[..n].fill(PluginPoint::INVALID);
            self.0.forward_batch(&in_buf[..n], &mut out_buf[..n]);
            for (dst, src) in dst_chunk.iter_mut().zip(&out_buf[..n]) {
                *dst = CrsPoint::new(src.x, src.y);
            }
        }
    }

    fn inverse(&self, points: &[CrsPoint], out: &mut [CrsLatLng]) {
        let len = points.len().min(out.len());
        let mut in_buf = [PluginPoint::INVALID; BATCH_CHUNK];
        let mut out_buf = [PluginLatLng::INVALID; BATCH_CHUNK];
        for (src_chunk, dst_chunk) in points[..len].chunks(BATCH_CHUNK).zip(out[..len].chunks_mut(BATCH_CHUNK)) {
            let n = src_chunk.len();
            for (dst, src) in in_buf[..n].iter_mut().zip(src_chunk) {
                *dst = PluginPoint::new(src.x, src.y);
            }
            out_buf[..n].fill(PluginLatLng::INVALID);
            self.0.inverse_batch(&in_buf[..n], &mut out_buf[..n]);
            for (dst, src) in dst_chunk.iter_mut().zip(&out_buf[..n]) {
                *dst = CrsLatLng::new(src.latitude, src.longitude);
            }
        }
    }
}

/// Registers `plugin` directly into `builder`.
pub(crate) fn register_projection_plugin<P: ProjectionPlugin>(
    builder: &mut crate::RegistryBuilder,
    plugin: P,
) -> PluginResult<()> {
    let crs = build_crs(plugin);
    builder.add_projection(crs).map_err(map_register_error)
}

#[cfg(test)]
mod tests {
    use approx::assert_abs_diff_eq;
    use mln_plugin::{
        CrsBounds, CrsPoint, DistanceMetric, LatLng, ProjectionDesc, ProjectionPlugin, Status, TileMatrixSet,
    };
    use mln_style::crs::CrsLatLng;
    use mln_style::geo::LatLng as StyleLatLng;

    use crate::RegistryBuilder;

    struct PlanarFeetPlugin;

    impl ProjectionPlugin for PlanarFeetPlugin {
        fn desc(&self) -> ProjectionDesc<'_> {
            let tms = TileMatrixSet::new(CrsPoint::new(0.0, 1000.0), 1000.0);
            ProjectionDesc::new("acme:floor-feet", tms, [-90.0, 90.0])
                .valid_bounds(CrsBounds::new(CrsPoint::new(0.0, 500.0), CrsPoint::new(1000.0, 1000.0)))
                .meters_per_unit(0.3048)
                .distance_metric(DistanceMetric::Planar)
        }

        fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
            coord.is_finite().then_some(CrsPoint::new(coord.longitude, coord.latitude))
        }

        fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
            point.is_finite().then_some(LatLng::new(point.y, point.x))
        }
    }

    #[test]
    fn projection_plugin_registers_and_applies_metadata() {
        let mut builder = RegistryBuilder::new();
        builder.add_projection_plugin(PlanarFeetPlugin).unwrap();
        let dup = builder.add_projection_plugin(PlanarFeetPlugin).unwrap_err();
        assert_eq!(dup.status, Status::AlreadyExists);

        let registry = builder.build();
        let world = registry.style().projection("acme:floor-feet").expect("registered");
        assert_eq!(world.name(), "acme:floor-feet");
        assert!(!world.wraps());
        assert_abs_diff_eq!(world.meters_per_unit(), 0.3048, epsilon = 1e-12);
        assert_abs_diff_eq!(
            world.height_meters_per_world_unit(&StyleLatLng::new(0.0, 0.0).unwrap()),
            304.8,
            epsilon = 1e-9
        );
        assert_abs_diff_eq!(
            world.ground_meters_per_world_unit(CrsLatLng::new(10.0, 10.0), [1e-4, 0.0]),
            304.8,
            epsilon = 1e-9
        );
        assert_eq!(world.valid_world_box().max.y, 0.5);
    }

    struct BadNamePlugin;
    impl ProjectionPlugin for BadNamePlugin {
        fn desc(&self) -> ProjectionDesc<'_> {
            ProjectionDesc::new("mercator", TileMatrixSet::new(CrsPoint::new(0.0, 1.0), 1.0), [-90.0, 90.0])
        }
        fn forward(&self, coord: LatLng) -> Option<CrsPoint> {
            Some(CrsPoint::new(coord.longitude, coord.latitude))
        }
        fn inverse(&self, point: CrsPoint) -> Option<LatLng> {
            Some(LatLng::new(point.y, point.x))
        }
    }

    #[test]
    fn invalid_projection_plugin_returns_invalid_argument() {
        let mut builder = RegistryBuilder::new();
        let err = builder.add_projection_plugin(BadNamePlugin).unwrap_err();
        assert_eq!(err.status, Status::InvalidArgument);
    }
}
