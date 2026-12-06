use std::borrow::Cow;
use std::sync::Arc;

use mln_style::feature::{
    GeometryCollection, GeometryTileFeature, Identifier, PropertyMap, ValueRef, to_geometry_collection,
};
use mln_style::geometry::{FeatureType, to_feature_type};
use mln_style::sources::tileset::PromoteId;
use mln_wire::{Reader, Wire, Writer, payload};

use crate::tile::TileError;
use crate::tile::cut::{CutData, CutFeature, CutLayer, Uncut};
use crate::tile::mlt::{MltFeature, MltLayer, MltTile};
use crate::tile::mvt::{MvtFeature, MvtLayer, MvtLayers, MvtTile};

/// A feature in tile coordinates, as GeoJSON and custom geometry sources cut
/// them.
pub type GeoJsonFeature = mln_style::feature::Feature<i16, Arc<PropertyMap>>;

/// The data of a vector tile. Cloning is cheap: each kind shares what it is
/// made from, and what has been decoded of it.
///
/// It is written (`mln_wire::Wire`) as what it is made from: the bytes of an
/// MVT or MLT tile, as a payload (`mln_wire::payload`), or the features.
#[derive(Clone)]
pub enum TileData {
    Mvt(MvtTile),
    Mlt(MltTile),
    /// One layer, which every layer name finds.
    Features(Arc<Vec<GeoJsonFeature>>),
    /// A tile past its tileset's last zoom: the part of its ancestor's data
    /// there that reaches it.
    Cut(Arc<CutData>),
}

impl TileData {
    /// The first layer named `name`; `None` if the data has none. Fails for
    /// a tile whose layers can't be found, or a layer that can't be decoded.
    pub fn layer(&self, name: &str) -> Result<Option<TileLayer<'_>>, TileError> {
        Ok(match self {
            TileData::Mvt(tile) => {
                tile.layer(name)?.map(|layer| TileLayer::Mvt(layer, id_property(tile.promote_id(), name)))
            }
            TileData::Mlt(tile) => {
                tile.layer(name).map(|layer| TileLayer::Mlt(layer, id_property(tile.promote_id(), name)))
            }
            TileData::Features(features) => Some(TileLayer::Features(features)),
            TileData::Cut(data) => data.layer(name)?.map(TileLayer::Cut),
        })
    }

    /// Whether the data has a layer named `name`, found without decoding the
    /// layer where the data can. Fails as [`layer`](Self::layer) does.
    pub(crate) fn has_layer(&self, name: &str) -> Result<bool, TileError> {
        match self {
            TileData::Mvt(tile) => tile.has_layer(name),
            TileData::Mlt(tile) => Ok(tile.has_layer(name)),
            TileData::Features(_) => Ok(true),
            TileData::Cut(data) => data.has_layer(name),
        }
    }
}

/// The layers of a [`TileData`] for a pass over the tile's layouts, each
/// decoded once however many layouts read it.
pub struct TileLayers<'a> {
    data: &'a TileData,
    /// The layers of MVT data. Other data keeps what it decodes, or has
    /// nothing to decode.
    mvt: Option<MvtLayers<'a>>,
}

impl<'a> TileLayers<'a> {
    pub(crate) fn new(data: &'a TileData) -> Self {
        let mvt = match data {
            TileData::Mvt(tile) => Some(MvtLayers::new(tile)),
            _ => None,
        };
        TileLayers { data, mvt }
    }

    /// The data whose layers these are.
    pub(crate) fn data(&self) -> &'a TileData {
        self.data
    }

    /// [`TileData::layer`].
    pub(crate) fn layer(&self, name: &str) -> Result<Option<TileLayer<'_>>, TileError> {
        match (self.data, &self.mvt) {
            (TileData::Mvt(tile), Some(layers)) => {
                Ok(layers.layer(name)?.map(|layer| TileLayer::Mvt(layer, id_property(tile.promote_id(), name))))
            }
            (data, _) => data.layer(name),
        }
    }
}

/// [`TileLayers`] as the layout contexts hold it: behind `dyn`, whose
/// lifetime may shorten to a context's, as the cache's own can't.
pub(crate) trait LayerSource {
    /// [`TileLayers::layer`].
    fn layer(&self, name: &str) -> Result<Option<TileLayer<'_>>, TileError>;
}

impl LayerSource for TileLayers<'_> {
    fn layer(&self, name: &str) -> Result<Option<TileLayer<'_>>, TileError> {
        TileLayers::layer(self, name)
    }
}

/// The property whose value is the id of the features of source layer
/// `name`, if `promote_id` names one.
fn id_property<'a>(promote_id: Option<&'a Arc<PromoteId>>, name: &str) -> Option<&'a str> {
    promote_id?.property(name)
}

/// A layer of a [`TileData`]. An MVT or MLT layer has the property whose
/// value is its features' id, if its source promotes one.
pub enum TileLayer<'a> {
    Mvt(MvtLayer<'a>, Option<&'a str>),
    Mlt(MltLayer<'a>, Option<&'a str>),
    Features(&'a [GeoJsonFeature]),
    /// The features of an ancestor's layer that reach a cut tile, with their
    /// geometry there.
    Cut(Arc<CutLayer>),
}

impl TileLayer<'_> {
    /// The layer's name; empty for features.
    #[must_use]
    pub(crate) fn name(&self) -> &str {
        match self {
            TileLayer::Mvt(layer, _) => layer.name(),
            TileLayer::Mlt(layer, _) => layer.name(),
            TileLayer::Features(_) => "",
            TileLayer::Cut(layer) => layer.name(),
        }
    }

    /// The units across the tile of the layer as encoded; its features'
    /// geometry is in [`EXTENT`](mln_style::constants::EXTENT)'s.
    #[must_use]
    pub(crate) fn extent(&self) -> u32 {
        match self {
            TileLayer::Mvt(layer, _) => layer.extent(),
            TileLayer::Mlt(layer, _) => layer.extent(),
            TileLayer::Features(_) | TileLayer::Cut(_) => mln_style::constants::EXTENT as u32,
        }
    }

    /// The number of features.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            TileLayer::Mvt(layer, _) => layer.len(),
            TileLayer::Mlt(layer, _) => layer.len(),
            TileLayer::Features(features) => features.len(),
            TileLayer::Cut(layer) => layer.features().len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// For a layer cut from an ancestor's, the ancestor's layer, which holds
    /// each feature whole.
    #[must_use]
    pub fn uncut(&self) -> Option<Uncut<'_>> {
        match self {
            TileLayer::Cut(layer) => Some(layer.uncut()),
            TileLayer::Mvt(..) | TileLayer::Mlt(..) | TileLayer::Features(_) => None,
        }
    }

    /// The feature at `index`. Fails past the end, and for a feature that
    /// can't be decoded or whose properties are malformed, so that reading
    /// the feature's values can't fail.
    pub fn feature(&self, index: usize) -> Result<Feature<'_>, TileError> {
        match self {
            TileLayer::Mvt(layer, id) => layer.feature(index).map(|feature| Feature::Mvt(feature, *id)),
            TileLayer::Mlt(layer, id) => layer.feature(index).map(|feature| Feature::Mlt(feature, *id)),
            TileLayer::Features(features) => match features.get(index) {
                Some(feature) => Ok(Feature::Features(feature)),
                None => Err(TileError::out_of_range(index, features.len())),
            },
            TileLayer::Cut(layer) => match layer.features().get(index) {
                Some(feature) => Ok(Feature::Cut(feature)),
                None => Err(TileError::out_of_range(index, layer.features().len())),
            },
        }
    }

    /// The features in groups whose members have the same geometry type and
    /// the same values under each of `keys` (or lack each alike), so that an
    /// expression reading only those of a feature gives every member the
    /// same result. `None` if the layer can't group them cheaply, or nearly
    /// every feature would be a group of its own.
    #[must_use]
    pub(crate) fn group_features(&self, keys: &[String]) -> Option<FeatureGroups> {
        match self {
            TileLayer::Mvt(layer, _) => layer.group_features(keys),
            TileLayer::Mlt(layer, _) => layer.group_features(keys),
            TileLayer::Features(_) | TileLayer::Cut(_) => None,
        }
    }
}

/// `TileLayer::group_features`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureGroups {
    /// Each group's first feature; groups are numbered in feature order.
    pub(crate) first: Vec<usize>,
    /// Start index in `members` for each group, plus `members.len()` at the
    /// end: group `g`'s features are `members[offsets[g]..offsets[g + 1]]`,
    /// in ascending feature order.
    pub(crate) offsets: Vec<u32>,
    pub(crate) members: Arc<[u32]>,
    /// Total feature count in the layer.
    pub(crate) len: usize,
}

impl FeatureGroups {
    /// Packs per-feature group assignments into CSR-style per-group member
    /// slices, preserving ascending feature order within each group.
    pub(crate) fn from_assignments(of_feature: &[u32], first: Vec<usize>) -> Self {
        let group_count = first.len();
        let mut offsets = vec![0u32; group_count + 1];
        for &g in of_feature {
            offsets[g as usize + 1] += 1;
        }
        for g in 1..=group_count {
            offsets[g] += offsets[g - 1];
        }
        let mut members = vec![0u32; of_feature.len()];
        let mut stack_cursors = [0u32; 64];
        let mut heap_cursors;
        let cursors: &mut [u32] = if group_count <= stack_cursors.len() {
            stack_cursors[..group_count].copy_from_slice(&offsets[..group_count]);
            &mut stack_cursors[..group_count]
        } else {
            heap_cursors = offsets[..group_count].to_vec();
            &mut heap_cursors
        };
        for (i, &g) in of_feature.iter().enumerate() {
            let slot = &mut cursors[g as usize];
            members[*slot as usize] = i as u32;
            *slot += 1;
        }
        FeatureGroups { first, offsets, members: Arc::from(members), len: of_feature.len() }
    }
}

/// A feature of a [`TileLayer`]. Expressions and buckets read it as a
/// [`GeometryTileFeature`]. An MVT or MLT feature has the property whose
/// value is its id, if its source promotes one.
pub enum Feature<'a> {
    Mvt(MvtFeature<'a>, Option<&'a str>),
    Mlt(MltFeature<'a>, Option<&'a str>),
    Features(&'a GeoJsonFeature),
    Cut(&'a CutFeature),
}

impl Feature<'_> {
    /// The feature's lines or rings, decoded, or borrowed if it holds them
    /// decoded. Fails for a geometry that can't be decoded.
    pub fn geometry(&self) -> Result<Cow<'_, GeometryCollection>, TileError> {
        Ok(match self {
            Feature::Mvt(feature, _) => Cow::Owned(feature.geometry()?),
            Feature::Mlt(feature, _) => Cow::Owned(feature.geometry()?),
            Feature::Features(feature) => Cow::Owned(to_geometry_collection(feature.geometry.as_ref())),
            Feature::Cut(feature) => Cow::Borrowed(feature.geometry()),
        })
    }
}

impl GeometryTileFeature for Feature<'_> {
    fn feature_type(&self) -> FeatureType {
        match self {
            Feature::Mvt(feature, _) => feature.feature_type(),
            Feature::Mlt(feature, _) => feature.feature_type(),
            Feature::Features(feature) => to_feature_type(feature.geometry.as_ref()),
            Feature::Cut(feature) => feature.feature_type(),
        }
    }

    fn value_ref(&self, key: &str) -> Option<ValueRef<'_>> {
        match self {
            Feature::Mvt(feature, _) => feature.value_ref(key),
            Feature::Mlt(feature, _) => feature.value_ref(key),
            Feature::Features(feature) => feature.properties.get(key).map(ValueRef::from),
            Feature::Cut(feature) => feature.value_ref(key),
        }
    }

    fn properties(&self) -> Cow<'_, PropertyMap> {
        match self {
            Feature::Mvt(feature, _) => Cow::Owned(feature.properties()),
            Feature::Mlt(feature, _) => Cow::Owned(feature.properties()),
            Feature::Features(feature) => Cow::Borrowed(&feature.properties),
            Feature::Cut(feature) => feature.properties(),
        }
    }

    fn id(&self) -> Identifier {
        match self {
            Feature::Mvt(_, Some(property)) | Feature::Mlt(_, Some(property)) => {
                Identifier::promoted(self.value(property).as_ref())
            }
            Feature::Mvt(feature, None) => feature.id(),
            Feature::Mlt(feature, None) => feature.id(),
            Feature::Features(feature) => feature.id.clone(),
            Feature::Cut(feature) => feature.id(),
        }
    }

    fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, mln_style::error::Error> {
        Ok(self.geometry()?)
    }
}

impl Wire for TileData {
    fn write(&self, w: &mut Writer<'_>) {
        match self {
            TileData::Mvt(tile) => {
                w.push(0);
                tile.promote_id().cloned().write(w);
                payload::shared_bytes::write(tile.bytes(), w);
            }
            TileData::Mlt(tile) => {
                w.push(1);
                tile.promote_id().cloned().write(w);
                payload::shared_bytes::write(tile.bytes(), w);
            }
            TileData::Features(features) => {
                w.push(2);
                features.write(w);
            }
            TileData::Cut(data) => {
                w.push(3);
                data.write(w);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Option<Self> {
        Some(match r.byte()? {
            0 => {
                let promote_id = Option::read(r)?;
                TileData::Mvt(MvtTile::with_promote_id(payload::shared_bytes::read(r)?, promote_id))
            }
            1 => {
                let promote_id = Option::read(r)?;
                TileData::Mlt(MltTile::with_promote_id(payload::shared_bytes::read(r)?, promote_id))
            }
            2 => TileData::Features(Arc::new(Vec::read(r)?)),
            3 => TileData::Cut(Arc::new(CutData::read(r)?)),
            _ => return r.fail_tag(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mln_style::feature::Value;
    use mln_style::geometry::Point;

    use super::*;

    fn fixture(name: &str) -> Arc<Vec<u8>> {
        let path = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("testdata/test/fixtures/map/issue12432")
            .join(name);
        Arc::new(std::fs::read(path).unwrap())
    }

    fn features() -> Arc<Vec<GeoJsonFeature>> {
        let point = GeoJsonFeature {
            geometry: Some(geo_types::Point::new(1, 2).into()),
            properties: Arc::new(PropertyMap::from([("k".to_owned(), Value::Bool(true))])),
            id: Identifier::Uint(7),
        };
        Arc::new(vec![point, GeoJsonFeature::default()])
    }

    #[test]
    fn features_are_one_layer_under_every_name() {
        let data = TileData::Features(features());
        assert!(data.has_layer("any").unwrap());
        let layer = data.layer("any").unwrap().unwrap();
        assert_eq!((layer.name(), layer.len()), ("", 2));
        assert!(matches!(layer.feature(2), Err(TileError::OutOfRange(_))));
        assert_eq!(layer.group_features(&["k".to_owned()]), None);

        let point = layer.feature(0).unwrap();
        assert_eq!(point.feature_type(), FeatureType::Point);
        assert_eq!(point.id(), Identifier::Uint(7));
        assert_eq!(point.value("k"), Some(Value::Bool(true)));
        assert!(matches!(point.properties(), Cow::Borrowed(properties) if properties.len() == 1));
        assert_eq!(**point.geometry().unwrap(), [vec![Point::new(1, 2)]]);
        // A feature without geometry has none.
        let empty = layer.feature(1).unwrap();
        assert!(empty.geometry().unwrap().is_empty());
        assert_eq!(empty.value("k"), None);
    }

    /// Outside a codec with tables, data is written as what it is made from.
    #[test]
    fn data_crosses_as_what_it_is_made_from() {
        let round_trip =
            |data: &TileData| -> TileData { mln_wire::from_slice(&mln_wire::to_vec(data).unwrap()).unwrap() };
        let mvt = fixture("0-0-0.mvt");
        let TileData::Mvt(tile) = round_trip(&TileData::Mvt(MvtTile::new(Arc::clone(&mvt)))) else { panic!("not MVT") };
        assert_eq!(tile.bytes(), &mvt);

        let mlt = fixture("0-0-0-fastpfor.mlt");
        let TileData::Mlt(tile) = round_trip(&TileData::Mlt(MltTile::new(Arc::clone(&mlt)))) else { panic!("not MLT") };
        assert_eq!(tile.bytes(), &mlt);
        assert!(tile.layer("admin").is_some());

        let TileData::Features(read) = round_trip(&TileData::Features(features())) else { panic!("not features") };
        assert_eq!(read, features());

        let promote_id = Some(Arc::new(PromoteId::Property("disputed".to_owned())));
        let promoted = TileData::Mvt(MvtTile::with_promote_id(Arc::clone(&mvt), promote_id.clone()));
        let TileData::Mvt(tile) = round_trip(&promoted) else { panic!("not MVT") };
        assert_eq!(tile.promote_id(), promote_id.as_ref());
        let promoted = TileData::Mlt(MltTile::with_promote_id(Arc::clone(&mlt), promote_id.clone()));
        let TileData::Mlt(tile) = round_trip(&promoted) else { panic!("not MLT") };
        assert_eq!(tile.promote_id(), promote_id.as_ref());
    }

    /// A promoted property's value is the feature's id, in the layers that
    /// `promoteId` names; the features of the others keep their ids.
    #[test]
    fn features_take_their_promoted_ids() {
        let id = |data: &TileData, layer: &str| data.layer(layer).unwrap().unwrap().feature(0).unwrap().id();
        let promote_id = Some(Arc::new(PromoteId::ByLayer([("admin".to_owned(), "admin_level".to_owned())].into())));
        let (mvt, mlt) = (fixture("0-0-0.mvt"), fixture("0-0-0-fastpfor.mlt"));
        for (data, plain) in [
            (
                TileData::Mvt(MvtTile::with_promote_id(Arc::clone(&mvt), promote_id.clone())),
                TileData::Mvt(MvtTile::new(mvt)),
            ),
            (TileData::Mlt(MltTile::with_promote_id(Arc::clone(&mlt), promote_id)), TileData::Mlt(MltTile::new(mlt))),
        ] {
            let admin = data.layer("admin").unwrap().unwrap();
            let level = admin.feature(0).unwrap().value("admin_level").expect("an admin level");
            assert_eq!(id(&data, "admin"), Identifier::promoted(Some(&level)));
            assert_ne!(id(&data, "admin"), id(&plain, "admin"));
            assert_eq!(id(&data, "water"), id(&plain, "water"));
        }
    }
}
