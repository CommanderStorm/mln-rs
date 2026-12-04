// Region definitions are JSON in the format MapLibre Native's offline API
// writes, so that this reads its databases.

use geo_types::Geometry;
use mln_style::error::Error;
#[cfg(any(test, feature = "sqlite-cache"))]
use mln_style::geo::LatLng;
use mln_style::geo::LatLngBounds;
#[cfg(any(test, feature = "sqlite-cache"))]
use serde_json::{Map, Value as Json};

use crate::storage::chrono::Timestamp;
use crate::storage::response::ResourceError;

fn check_definition(min_zoom: f64, max_zoom: f64, pixel_ratio: f32) -> Result<(), Error> {
    if !min_zoom.is_finite() || min_zoom < 0.0 || max_zoom.is_nan() || max_zoom < min_zoom {
        return Err(Error::invalid_argument("offline region zoom range is invalid"));
    }
    if !pixel_ratio.is_finite() || pixel_ratio < 0.0 {
        return Err(Error::invalid_argument("offline region pixel ratio is invalid"));
    }
    Ok(())
}

/// An offline region defined by a style URL, geographic bounding box, zoom
/// range, and device pixel ratio.
///
/// Both minZoom and maxZoom must be ≥ 0, and maxZoom must be ≥ minZoom.
///
/// maxZoom may be ∞, in which case for each tile source, the region will
/// include tiles from minZoom up to the maximum zoom level provided by that
/// source.
///
/// pixelRatio must be ≥ 0 and should typically be 1.0 or 2.0.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineTilePyramidRegionDefinition {
    pub(crate) style_url: String,
    pub bounds: LatLngBounds,
    pub(crate) min_zoom: f64,
    pub(crate) max_zoom: f64,
    pub(crate) pixel_ratio: f32,
    pub(crate) include_ideographs: bool,
}

impl OfflineTilePyramidRegionDefinition {
    /// Fails with [`ErrorKind::InvalidArgument`](mln_style::error::ErrorKind) for a
    /// negative or reversed zoom range, or a negative or infinite pixel ratio.
    pub fn new(
        style_url: impl Into<String>,
        bounds: LatLngBounds,
        min_zoom: f64,
        max_zoom: f64,
        pixel_ratio: f32,
        include_ideographs: bool,
    ) -> Result<Self, Error> {
        check_definition(min_zoom, max_zoom, pixel_ratio)?;
        Ok(OfflineTilePyramidRegionDefinition {
            style_url: style_url.into(),
            bounds,
            min_zoom,
            max_zoom,
            pixel_ratio,
            include_ideographs,
        })
    }
}

/// An offline region defined by a style URL, geometry, zoom range, and
/// device pixel ratio.
///
/// Both minZoom and maxZoom must be ≥ 0, and maxZoom must be ≥ minZoom.
///
/// maxZoom may be ∞, in which case for each tile source, the region will
/// include tiles from minZoom up to the maximum zoom level provided by that
/// source.
///
/// pixelRatio must be ≥ 0 and should typically be 1.0 or 2.0.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineGeometryRegionDefinition {
    pub(crate) style_url: String,
    pub geometry: Geometry<f64>,
    pub(crate) min_zoom: f64,
    pub(crate) max_zoom: f64,
    pub(crate) pixel_ratio: f32,
    pub(crate) include_ideographs: bool,
}

impl OfflineGeometryRegionDefinition {
    /// Fails with [`ErrorKind::InvalidArgument`](mln_style::error::ErrorKind) for a
    /// negative or reversed zoom range, or a negative or infinite pixel ratio.
    pub fn new(
        style_url: impl Into<String>,
        geometry: Geometry<f64>,
        min_zoom: f64,
        max_zoom: f64,
        pixel_ratio: f32,
        include_ideographs: bool,
    ) -> Result<Self, Error> {
        check_definition(min_zoom, max_zoom, pixel_ratio)?;
        Ok(OfflineGeometryRegionDefinition {
            style_url: style_url.into(),
            geometry,
            min_zoom,
            max_zoom,
            pixel_ratio,
            include_ideographs,
        })
    }
}

/// The offline region definition types supported.
#[derive(Clone, Debug, PartialEq)]
pub enum OfflineRegionDefinition {
    TilePyramid(OfflineTilePyramidRegionDefinition),
    Geometry(OfflineGeometryRegionDefinition),
}

impl From<OfflineTilePyramidRegionDefinition> for OfflineRegionDefinition {
    fn from(definition: OfflineTilePyramidRegionDefinition) -> Self {
        OfflineRegionDefinition::TilePyramid(definition)
    }
}

impl From<OfflineGeometryRegionDefinition> for OfflineRegionDefinition {
    fn from(definition: OfflineGeometryRegionDefinition) -> Self {
        OfflineRegionDefinition::Geometry(definition)
    }
}

impl OfflineRegionDefinition {
    // The members both kinds of definition have.

    #[must_use]
    pub fn style_url(&self) -> &str {
        match self {
            OfflineRegionDefinition::TilePyramid(r) => &r.style_url,
            OfflineRegionDefinition::Geometry(r) => &r.style_url,
        }
    }

    #[must_use]
    pub fn min_zoom(&self) -> f64 {
        match self {
            OfflineRegionDefinition::TilePyramid(r) => r.min_zoom,
            OfflineRegionDefinition::Geometry(r) => r.min_zoom,
        }
    }

    #[must_use]
    pub fn max_zoom(&self) -> f64 {
        match self {
            OfflineRegionDefinition::TilePyramid(r) => r.max_zoom,
            OfflineRegionDefinition::Geometry(r) => r.max_zoom,
        }
    }

    #[must_use]
    pub fn pixel_ratio(&self) -> f32 {
        match self {
            OfflineRegionDefinition::TilePyramid(r) => r.pixel_ratio,
            OfflineRegionDefinition::Geometry(r) => r.pixel_ratio,
        }
    }

    #[must_use]
    pub fn include_ideographs(&self) -> bool {
        match self {
            OfflineRegionDefinition::TilePyramid(r) => r.include_ideographs,
            OfflineRegionDefinition::Geometry(r) => r.include_ideographs,
        }
    }
}

/// Decodes a region definition from JSON. A definition that isn't one fails
/// with [`ErrorKind::Failed`](mln_style::error::ErrorKind), and one
/// with invalid values with the constructors' error.
#[cfg(any(test, feature = "sqlite-cache"))]
pub(crate) fn decode_offline_region_definition(region: &[u8]) -> Result<OfflineRegionDefinition, Error> {
    let malformed = || Error::failed("Malformed offline region definition");

    let doc: Json = serde_json::from_slice(region).map_err(|_| malformed())?;
    let doc = doc.as_object().ok_or_else(malformed)?;
    let member = |name: &str| doc.get(name);
    let number = |name: &str| member(name).map(|v| v.as_f64().ok_or_else(malformed)).transpose();

    let style_url = member("style_url").and_then(Json::as_str).ok_or_else(malformed)?.to_owned();
    let min_zoom = number("min_zoom")?.ok_or_else(malformed)?;
    let max_zoom = number("max_zoom")?.unwrap_or(f64::INFINITY);
    let pixel_ratio = number("pixel_ratio")?.ok_or_else(malformed)? as f32;
    let include_ideographs = member("include_ideographs").map_or(Some(true), Json::as_bool).ok_or_else(malformed)?;

    if let Some(bounds) = member("bounds") {
        // A definition with `bounds` is a tile pyramid, whatever its
        // `geometry`.
        let bounds = bounds.as_array().ok_or_else(malformed)?;
        let [south, west, north, east] = bounds.as_slice() else { return Err(malformed()) };
        let coordinate = |v: &Json| v.as_f64().ok_or_else(malformed);
        let (south, west, north, east) = (coordinate(south)?, coordinate(west)?, coordinate(north)?, coordinate(east)?);
        Ok(OfflineTilePyramidRegionDefinition::new(
            style_url,
            LatLngBounds::hull(LatLng::new(south, west)?, LatLng::new(north, east)?),
            min_zoom,
            max_zoom,
            pixel_ratio,
            include_ideographs,
        )?
        .into())
    } else {
        let geometry = member("geometry").filter(|g| g.is_object()).ok_or_else(malformed)?;
        let geometry = serde_json::from_value::<geojson::Geometry>(geometry.clone())
            .map_err(geojson::Error::from)
            .and_then(mln_style::feature::geojson::geometry)
            .map_err(|e| Error::failed(e.to_string()))?;
        Ok(OfflineGeometryRegionDefinition::new(
            style_url,
            geometry,
            min_zoom,
            max_zoom,
            pixel_ratio,
            include_ideographs,
        )?
        .into())
    }
}

#[cfg(any(test, feature = "sqlite-cache"))]
#[must_use]
pub(crate) fn encode_offline_region_definition(region: &OfflineRegionDefinition) -> String {
    let mut json = Map::new();

    // Encode common properties
    json.insert("style_url".into(), region.style_url().into());
    json.insert("min_zoom".into(), region.min_zoom().into());
    if region.max_zoom().is_finite() {
        json.insert("max_zoom".into(), region.max_zoom().into());
    }
    json.insert("pixel_ratio".into(), f64::from(region.pixel_ratio()).into());
    json.insert("include_ideographs".into(), region.include_ideographs().into());

    // Encode specific properties
    match region {
        OfflineRegionDefinition::TilePyramid(region) => {
            let bounds = &region.bounds;
            json.insert("bounds".into(), [bounds.south(), bounds.west(), bounds.north(), bounds.east()].into());
        }
        OfflineRegionDefinition::Geometry(region) => {
            let geometry = geojson::GeometryValue::from(&region.geometry);
            json.insert("geometry".into(), Json::from(&geometry));
        }
    }

    Json::Object(json).to_string()
}

/// Arbitrary binary region metadata, which the database stores and returns
/// as is.
pub type OfflineRegionMetadata = Vec<u8>;

/// A region is either inactive (not downloading, but previously-downloaded
/// resources are available for use), or active (resources are being
/// downloaded or will be downloaded, if necessary, when network access is
/// available).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OfflineRegionDownloadState {
    #[default]
    Inactive,
    Active,
}

/// A region's status: its active/inactive state, the number of resources
/// that have completed downloading and their total size in bytes, and the
/// total number of resources that are required.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OfflineRegionStatus {
    pub download_state: OfflineRegionDownloadState,

    /// The number of resources that have been fully downloaded and are ready
    /// for offline access.
    pub completed_resource_count: u64,

    /// The cumulative size, in bytes, of all resources (inclusive of tiles)
    /// that have been fully downloaded.
    pub completed_resource_size: u64,

    /// The number of tiles that are known to be required for this region.
    /// This is a subset of [`Self::completed_resource_count`].
    pub completed_tile_count: u64,

    /// The number of tiles that are known to be required for this region.
    pub required_tile_count: u64,

    /// The cumulative size, in bytes, of all tiles that have been fully
    /// downloaded. This is a subset of [`Self::completed_resource_size`].
    pub completed_tile_size: u64,

    /// The number of resources that are known to be required for this
    /// region. See [`Self::required_resource_count_is_precise`] for an
    /// important caveat about this number.
    pub required_resource_count: u64,

    /// True when [`Self::required_resource_count`] is a precise count of the
    /// required resources, and false when it is merely a lower bound.
    pub required_resource_count_is_precise: bool,
}

impl OfflineRegionStatus {
    #[must_use]
    pub fn complete(&self) -> bool {
        self.completed_resource_count >= self.required_resource_count
    }
}

/// How long a region's stored resources stay usable, from their caching
/// rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OfflineRegionExpiry {
    /// When the first of the region's resources goes stale, which may have
    /// passed; `None` if none ever does. Maps show a stale resource while
    /// they revalidate it, unless it must revalidate first, and a download
    /// refreshes it.
    pub stale_after: Option<Timestamp>,
    /// When the first of its resources that must revalidate once stale
    /// stops being usable until maps reach the server, which may have
    /// passed; `None` if none ever does.
    pub usable_offline_until: Option<Timestamp>,
    /// The resources that are stale now, tiles included.
    pub stale_resource_count: u64,
    /// The stale resources that maps can't use now until they reach the
    /// server.
    pub unusable_resource_count: u64,
}

/// A region can have a single observer, which gets notified whenever a
/// change to the region's status occurs. The methods run on the database
/// thread. They take `&self`: the download calls them re-entrantly, e.g. an
/// observer that deactivates the download from `status_changed` gets a
/// nested `status_changed`.
pub trait OfflineRegionObserver {
    /// Notified of a change in the status of an offline region.
    fn status_changed(&self, _status: OfflineRegionStatus) {}

    /// Notified of errors encountered while downloading regional resources.
    fn response_error(&self, _error: ResourceError) {}
}

/// A region in the offline database.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineRegion {
    /// The database's id for the region.
    pub id: i64,
    /// The area and zoom levels the region downloads.
    pub definition: OfflineRegionDefinition,
    /// The app's bytes for the region.
    pub metadata: OfflineRegionMetadata,
}

#[cfg(feature = "sqlite-cache")]
pub(crate) type OfflineRegions = Vec<OfflineRegion>;

#[cfg(test)]
mod tests {
    use geo_types::Point;

    use super::*;

    fn pyramid(max_zoom: f64) -> OfflineRegionDefinition {
        let bounds =
            LatLngBounds::hull(LatLng::new(37.6609, -122.5744).unwrap(), LatLng::new(37.8271, -122.3204).unwrap());
        OfflineTilePyramidRegionDefinition::new("https://example.com/style", bounds, 0.0, max_zoom, 1.0, true)
            .unwrap()
            .into()
    }

    fn point(max_zoom: f64) -> OfflineRegionDefinition {
        let point = Geometry::Point(Point::new(-122.5744, 37.6609));
        OfflineGeometryRegionDefinition::new("https://example.com/style", point, 0.0, max_zoom, 2.0, false)
            .unwrap()
            .into()
    }

    /// A definition encodes as JSON, which decodes to it again. An infinite
    /// max zoom is left out.
    #[test]
    fn a_definition_encodes_as_json_and_decodes_back() {
        let cases = [
            (
                pyramid(20.0),
                r#"{"style_url":"https://example.com/style","min_zoom":0.0,"max_zoom":20.0,"pixel_ratio":1.0,"include_ideographs":true,"bounds":[37.6609,-122.5744,37.8271,-122.3204]}"#,
            ),
            (
                point(2.0),
                r#"{"style_url":"https://example.com/style","min_zoom":0.0,"max_zoom":2.0,"pixel_ratio":2.0,"include_ideographs":false,"geometry":{"type":"Point","coordinates":[-122.5744,37.6609]}}"#,
            ),
            (
                point(f64::INFINITY),
                r#"{"style_url":"https://example.com/style","min_zoom":0.0,"pixel_ratio":2.0,"include_ideographs":false,"geometry":{"type":"Point","coordinates":[-122.5744,37.6609]}}"#,
            ),
        ];
        for (definition, json) in cases {
            assert_eq!(json, encode_offline_region_definition(&definition));
            assert_eq!(definition, decode_offline_region_definition(json.as_bytes()).unwrap());
        }
    }

    #[test]
    fn a_malformed_definition_fails_to_decode() {
        for malformed in [
            "",
            "{}",
            "[]",
            r#"{"style_url":"s","min_zoom":"0","pixel_ratio":1.0,"bounds":[1.0,2.0,3.0,4.0]}"#,
            r#"{"style_url":"s","min_zoom":0.0,"bounds":[1.0,2.0,3.0,4.0]}"#,
            r#"{"style_url":"s","min_zoom":0.0,"pixel_ratio":1.0}"#,
            r#"{"style_url":"s","min_zoom":0.0,"pixel_ratio":1.0,"geometry":null}"#,
            r#"{"style_url":"s","min_zoom":0.0,"pixel_ratio":1.0,"bounds":[1.0,2.0,3.0]}"#,
            r#"{"style_url":"s","min_zoom":0.0,"pixel_ratio":1.0,"bounds":[1.0,2.0,3.0,"4"]}"#,
            r#"{"style_url":"s","min_zoom":0.0,"pixel_ratio":1.0,"bounds":[1.0,2.0,3.0,4.0],"include_ideographs":1}"#,
        ] {
            assert_eq!(
                "Malformed offline region definition",
                decode_offline_region_definition(malformed.as_bytes()).unwrap_err().message,
                "{malformed}"
            );
        }
    }

    /// The max zoom and whether to include ideographs default to infinity
    /// and true, and numbers may be integers.
    #[test]
    fn a_definition_decodes_with_defaults_and_integers() {
        let decoded = decode_offline_region_definition(
            br#"{"style_url":"s","min_zoom":1.0,"pixel_ratio":1.0,"bounds":[1.0,2.0,3.0,4.0]}"#,
        )
        .unwrap();
        assert_eq!((f64::INFINITY, true), (decoded.max_zoom(), decoded.include_ideographs()));

        let decoded = decode_offline_region_definition(
            br#"{"style_url":"s","min_zoom":0,"max_zoom":14,"pixel_ratio":2,"bounds":[1,2,3,4]}"#,
        )
        .unwrap();
        assert_eq!((0.0, 14.0, 2.0), (decoded.min_zoom(), decoded.max_zoom(), decoded.pixel_ratio()));
        let OfflineRegionDefinition::TilePyramid(region) = decoded else { panic!("a tile pyramid") };
        assert_eq!(
            (1.0, 2.0, 3.0, 4.0),
            (region.bounds.south(), region.bounds.west(), region.bounds.north(), region.bounds.east())
        );
    }
}
