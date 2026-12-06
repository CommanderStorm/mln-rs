// Tiles are read with fast-mvt's lazy reader: a layer is decoded when it is
// asked for (once per `MvtLayers`) and a feature when it is read, and tags
// and geometry are read from the tile's bytes.
//
// Errors: a tile whose layers can't be found, or a layer that fast-mvt can't
// decode, fails `MvtTile::layer`; a feature it can't decode (including
// malformed packed tags or geometry varints) or whose tags are malformed fails
// `MvtLayer::feature`, so reading a value afterwards can't fail; a malformed
// geometry command stream fails `MvtFeature::geometry`.

use std::cell::OnceCell;
#[cfg(test)]
use std::collections::BTreeSet;
use std::ops::{Deref, Range};
use std::sync::{Arc, OnceLock};

use fast_mvt::{MvtLazyFeature, MvtLazyLayer, MvtLazyReader, MvtValueRef};
use mln_style::constants::EXTENT;
use mln_style::feature::{GeometryCollection, Identifier, PropertyMap, Value, ValueRef};
use mln_style::geometry::{FeatureType, Point};
use mln_style::hash::HashMap;
use mln_style::sources::tileset::PromoteId;

use crate::tile::TileError;
use crate::tile::geometry_tile_data::fixup_polygons;
use crate::tile::tile_data::FeatureGroups;

/// The MVT geometry types, as fast-mvt reads a feature's type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
enum MvtGeometryType {
    Point = 1,
    LineString = 2,
    Polygon = 3,
}

impl MvtGeometryType {
    fn from_i32(value: i32) -> Option<Self> {
        match value {
            1 => Some(MvtGeometryType::Point),
            2 => Some(MvtGeometryType::LineString),
            3 => Some(MvtGeometryType::Polygon),
            _ => None,
        }
    }
}

/// A layer of the tile: its name and its message, as ranges of the tile's
/// bytes.
struct LayerEntry {
    name: Range<usize>,
    data: Range<usize>,
}

struct MvtData {
    bytes: Arc<Vec<u8>>,
    promote_id: Option<Arc<PromoteId>>,
    /// The tile's layers in tile order, found on the first lookup.
    layers: OnceLock<Vec<LayerEntry>>,
}

/// Mapbox Vector Tile data. Cloning shares the bytes and the layers found in
/// them.
#[derive(Clone)]
pub struct MvtTile(Arc<MvtData>);

impl MvtTile {
    #[must_use]
    pub fn new(bytes: Arc<Vec<u8>>) -> Self {
        Self::with_promote_id(bytes, None)
    }

    /// Tile data whose features take their ids from the properties that
    /// `promote_id` names.
    #[must_use]
    pub fn with_promote_id(bytes: Arc<Vec<u8>>, promote_id: Option<Arc<PromoteId>>) -> Self {
        MvtTile(Arc::new(MvtData { bytes, promote_id, layers: OnceLock::new() }))
    }

    /// The source's `promoteId` that the features take their ids from.
    #[must_use]
    pub(crate) fn promote_id(&self) -> Option<&Arc<PromoteId>> {
        self.0.promote_id.as_ref()
    }

    /// The tile's bytes.
    #[must_use]
    pub fn bytes(&self) -> &Arc<Vec<u8>> {
        &self.0.bytes
    }

    /// The tile's layers. Only a successful search is kept: a tile that
    /// fails is searched again next time.
    fn layers(&self) -> Result<&[LayerEntry], TileError> {
        if let Some(layers) = self.0.layers.get() {
            return Ok(layers);
        }
        let bytes = &self.0.bytes;
        let range = |slice: &[u8]| {
            let start = slice.as_ptr() as usize - bytes.as_ptr() as usize;
            start..start + slice.len()
        };
        let layers = MvtLazyReader::new(bytes)?
            .layers()
            .map(|layer| LayerEntry { name: range(layer.name().as_bytes()), data: range(layer.data()) })
            .collect();
        Ok(self.0.layers.get_or_init(|| layers))
    }

    /// The first layer named `name`: its place among
    /// [`layers`](Self::layers) and its message.
    fn find(&self, name: &str) -> Result<Option<(usize, &[u8])>, TileError> {
        let bytes = &self.0.bytes;
        let mut layers = self.layers()?.iter().enumerate();
        let found = layers.find(|(_, entry)| bytes.get(entry.name.clone()) == Some(name.as_bytes()));
        Ok(found.and_then(|(index, entry)| Some((index, bytes.get(entry.data.clone())?))))
    }

    /// The first layer named `name`, decoded; `None` if there is none.
    pub(crate) fn layer(&self, name: &str) -> Result<Option<MvtLayer<'_>>, TileError> {
        let Some((_, data)) = self.find(name)? else { return Ok(None) };
        Ok(Some(MvtLayer { layer: Decoded::Owned(MvtLazyLayer::decode(data)?) }))
    }

    /// Whether the tile has a layer named `name`, found without decoding it.
    pub(crate) fn has_layer(&self, name: &str) -> Result<bool, TileError> {
        Ok(self.find(name)?.is_some())
    }

    /// The names of the tile's layers, each once, in byte order.
    #[cfg(test)]
    pub(crate) fn layer_names(&self) -> Result<Vec<String>, TileError> {
        let bytes = &self.0.bytes;
        let names: BTreeSet<&[u8]> = self.layers()?.iter().filter_map(|entry| bytes.get(entry.name.clone())).collect();
        Ok(names.into_iter().map(|name| String::from_utf8_lossy(name).into_owned()).collect())
    }
}

/// The layers of an [`MvtTile`], each decoded on its first lookup and kept
/// for the next.
pub(crate) struct MvtLayers<'a> {
    tile: &'a MvtTile,
    /// By place among the tile's layers.
    decoded: Box<[OnceCell<MvtLazyLayer<'a>>]>,
}

impl<'a> MvtLayers<'a> {
    pub(crate) fn new(tile: &'a MvtTile) -> Self {
        // A tile whose layers can't be found keeps none: `layer` fails.
        let count = tile.layers().map_or(0, <[LayerEntry]>::len);
        MvtLayers { tile, decoded: (0..count).map(|_| OnceCell::new()).collect() }
    }

    /// [`MvtTile::layer`], decoded once.
    pub(crate) fn layer(&self, name: &str) -> Result<Option<MvtLayer<'_>>, TileError> {
        let Some((index, data)) = self.tile.find(name)? else { return Ok(None) };
        // `find` succeeded, so the tile's layers, which sized `decoded`, were found.
        let cell = &self.decoded[index];
        let layer = if let Some(layer) = cell.get() {
            layer
        } else {
            let layer = MvtLazyLayer::decode(data)?;
            cell.get_or_init(|| layer)
        };
        Ok(Some(MvtLayer { layer: Decoded::Kept(layer) }))
    }
}

/// A layer of an [`MvtTile`], decoded.
pub struct MvtLayer<'a> {
    layer: Decoded<'a>,
}

/// A decoded layer, its own or one that [`MvtLayers`] keeps.
enum Decoded<'a> {
    Owned(MvtLazyLayer<'a>),
    Kept(&'a MvtLazyLayer<'a>),
}

impl<'a> Deref for Decoded<'a> {
    type Target = MvtLazyLayer<'a>;

    fn deref(&self) -> &MvtLazyLayer<'a> {
        match self {
            Decoded::Owned(layer) => layer,
            Decoded::Kept(layer) => layer,
        }
    }
}

/// Extracted per-feature geometry type and MVT value-table indices for a
/// subset of property keys in one MVT layer, shared across all filters on
/// that source layer so features are scanned once rather than per key subset.
pub(crate) struct MvtKeyCodes {
    /// Raw MVT geometry type value per feature (`0` when absent).
    pub(crate) geom_types: Box<[u8]>,
    /// For each extracted key: `Some(codes)` when the key exists in the
    /// layer's key table (each entry is the first tag's value-table index, or
    /// `u32::MAX` when absent), or `None` when the layer does not contain the
    /// key at all.
    pub(crate) columns: HashMap<String, Option<Box<[u32]>>>,
}

impl MvtLayer<'_> {
    pub(crate) fn name(&self) -> &str {
        self.layer.name()
    }

    pub(crate) fn extent(&self) -> u32 {
        self.layer.extent()
    }

    pub(crate) fn len(&self) -> usize {
        self.layer.feature_count()
    }

    /// The decoded value-table entry at `index`; `None` for out-of-range or
    /// null.
    pub(crate) fn value_at(&self, index: u32) -> Option<ValueRef<'_>> {
        match to_value_ref(*self.layer.values().get(index as usize)?) {
            ValueRef::Null => None,
            value => Some(value),
        }
    }

    /// The feature at `i`, with its tags checked. Fails with
    /// [`TileError::OutOfRange`] past the end, and with fast-mvt's error for
    /// a feature it can't decode or a malformed tag.
    pub(crate) fn feature(&self, i: usize) -> Result<MvtFeature<'_>, TileError> {
        let feature = match self.layer.feature(i) {
            Some(feature) => feature?,
            None => return Err(TileError::out_of_range(i, self.layer.feature_count())),
        };
        for property in feature.properties() {
            property?;
        }
        Ok(MvtFeature { layer: &self.layer, feature })
    }

    /// Extracts raw geometry types and value-table indices for every key in
    /// `keys` not yet present in `target`, scanning the layer's features at
    /// most once. Returns `false` if any feature or tag is malformed.
    pub(crate) fn extract_key_codes(&self, keys: &[String], target: &mut MvtKeyCodes) -> bool {
        const ABSENT: u32 = u32::MAX;
        let need_geom = target.geom_types.is_empty() && self.layer.feature_count() > 0;
        let mut missing_present: Vec<String> = Vec::new();
        let layer_keys = self.layer.keys();
        for key in keys {
            if target.columns.contains_key(key) {
                continue;
            }
            if layer_keys.iter().any(|k| k == key) {
                missing_present.push(key.clone());
            } else {
                target.columns.insert(key.clone(), None);
            }
        }
        if !need_geom && missing_present.is_empty() {
            return true;
        }
        let count = self.layer.feature_count();
        let value_count = self.layer.values().len();
        let slots: Vec<Option<usize>> =
            layer_keys.iter().map(|key| missing_present.iter().position(|k| k == key)).collect();
        let mut geom_types = if need_geom { vec![0u8; count] } else { Vec::new() };
        let mut cols: Vec<Vec<u32>> = (0..missing_present.len()).map(|_| vec![ABSENT; count]).collect();
        for (i, feature) in self.layer.features().enumerate() {
            let Ok(feature) = feature else { return false };
            if need_geom {
                geom_types[i] = feature.geom_type_value().unwrap_or(0) as u8;
            }
            let mut tags = feature.tags();
            while let Some(key) = tags.next() {
                let Some(value) = tags.next() else { return false };
                let Some(&slot) = slots.get(key as usize) else { return false };
                if value as usize >= value_count {
                    return false;
                }
                if let Some(slot) = slot
                    && cols[slot][i] == ABSENT
                {
                    cols[slot][i] = value;
                }
            }
        }
        if need_geom {
            target.geom_types = geom_types.into_boxed_slice();
        }
        for (key, col) in missing_present.into_iter().zip(cols) {
            target.columns.insert(key, Some(col.into_boxed_slice()));
        }
        true
    }

    /// Groups by geometry type and by the value-table index of each key's
    /// first tag, as `value` reads it: equal indices are equal values.
    /// Equal values at distinct indices only split a group. `None` for a
    /// malformed feature, leaving its error to `feature`.
    pub(crate) fn group_features(&self, keys: &[String]) -> Option<FeatureGroups> {
        const ABSENT: u32 = u32::MAX;
        let count = self.layer.feature_count();
        // Grouping costs about as much as evaluating each feature once.
        let limit = count / 4 + 8;
        let value_count = self.layer.values().len();
        let slots: Vec<Option<usize>> =
            (self.layer.keys().iter()).map(|key| keys.iter().position(|k| k == key)).collect();
        let mut index: HashMap<Box<[u32]>, u32> = HashMap::default();
        let mut codes = vec![ABSENT; keys.len() + 1];
        let mut of_feature = Vec::with_capacity(count);
        let mut first = Vec::new();
        for (i, feature) in self.layer.features().enumerate() {
            let feature = feature.ok()?;
            codes.fill(ABSENT);
            codes[keys.len()] = feature.geom_type_value().unwrap_or(0) as u32;
            let mut tags = feature.tags();
            while let Some(key) = tags.next() {
                let value = tags.next()?;
                let slot = *slots.get(key as usize)?;
                if value as usize >= value_count {
                    return None;
                }
                if let Some(slot) = slot
                    && codes[slot] == ABSENT
                {
                    codes[slot] = value;
                }
            }
            let group = if let Some(&group) = index.get(codes.as_slice()) {
                group
            } else {
                if first.len() == limit {
                    return None;
                }
                let group = first.len() as u32;
                index.insert(codes.as_slice().into(), group);
                first.push(i);
                group
            };
            of_feature.push(group);
        }
        Some(FeatureGroups::from_assignments(&of_feature, first))
    }
}

/// Groups features using previously extracted MVT geometry types and value
/// indices (`MvtKeyCodes`), without re-decoding any MVT protobufs.
pub(crate) fn group_from_mvt_codes(codes: &MvtKeyCodes, keys: &[String], count: usize) -> Option<FeatureGroups> {
    let limit = count / 4 + 8;
    let active_cols: Vec<&[u32]> = keys
        .iter()
        .filter_map(|key| {
            let col = codes.columns.get(key)?;
            col.as_deref()
        })
        .collect();
    let mut index: HashMap<Box<[u32]>, u32> = HashMap::default();
    let mut tuple = vec![0u32; active_cols.len() + 1];
    let mut of_feature = Vec::with_capacity(count);
    let mut first = Vec::new();
    for i in 0..count {
        tuple[active_cols.len()] = u32::from(codes.geom_types[i]);
        for (slot, col) in tuple.iter_mut().zip(&active_cols) {
            *slot = col[i];
        }
        let group = if let Some(&group) = index.get(tuple.as_slice()) {
            group
        } else {
            if first.len() == limit {
                return None;
            }
            let group = first.len() as u32;
            index.insert(tuple.as_slice().into(), group);
            first.push(i);
            group
        };
        of_feature.push(group);
    }
    Some(FeatureGroups::from_assignments(&of_feature, first))
}

/// A feature of an [`MvtLayer`], whose tags are known to be well formed.
pub struct MvtFeature<'a> {
    layer: &'a MvtLazyLayer<'a>,
    feature: MvtLazyFeature<'a, 'a>,
}

impl MvtFeature<'_> {
    /// The tags; [`MvtLayer::feature`] checked them.
    fn tags(&self) -> impl Iterator<Item = (&str, MvtValueRef<'_>)> {
        self.feature.properties().map_while(Result::ok)
    }

    pub(crate) fn feature_type(&self) -> FeatureType {
        match self.feature.geom_type_value().and_then(MvtGeometryType::from_i32) {
            Some(MvtGeometryType::Point) => FeatureType::Point,
            Some(MvtGeometryType::LineString) => FeatureType::LineString,
            Some(MvtGeometryType::Polygon) => FeatureType::Polygon,
            None => FeatureType::Unknown,
        }
    }

    pub(crate) fn id(&self) -> Identifier {
        self.feature.id().map_or(Identifier::Null, Identifier::Uint)
    }

    /// The value of the first tag whose key is `key`; `None` for none or a
    /// null value.
    pub(crate) fn value_ref(&self, key: &str) -> Option<ValueRef<'_>> {
        let (_, value) = self.tags().find(|&(tag_key, _)| tag_key == key)?;
        match to_value_ref(value) {
            ValueRef::Null => None,
            value => Some(value),
        }
    }

    /// Every property. A repeated key keeps its first value. The tags are
    /// sorted by key before they are copied, so that the map is built by
    /// appending and a repeated key is copied once.
    pub(crate) fn properties(&self) -> PropertyMap {
        // A feature seldom has a key twice: room for one tag per key.
        let mut tags = Vec::with_capacity(self.layer.keys().len());
        tags.extend(self.tags());
        // Stable, so the first of a repeated key stays first and is kept.
        tags.sort_by_key(|&(key, _)| key);
        tags.dedup_by(|(a, _), (b, _)| a == b);
        tags.into_iter().map(|(key, value)| (key.to_owned(), Value::from(to_value_ref(value)))).collect()
    }

    /// The geometry, scaled to [`EXTENT`]. Version 1 polygons go
    /// through [`fixup_polygons`].
    pub(crate) fn geometry(&self) -> Result<GeometryCollection, TileError> {
        let scale = EXTENT as f32 / self.layer.extent() as f32;
        let lines = GeometryCollection::from(
            decode_geometry(self.feature.geometry_commands(), scale).map_err(TileError::Geometry)?,
        );
        Ok(
            if self.layer.version() < 2
                && self.feature.geom_type_value().and_then(MvtGeometryType::from_i32) == Some(MvtGeometryType::Polygon)
            {
                fixup_polygons(&lines)
            } else {
                lines
            },
        )
    }
}

fn to_value_ref(value: MvtValueRef<'_>) -> ValueRef<'_> {
    match value {
        MvtValueRef::String(value) => ValueRef::String(value),
        MvtValueRef::Float(value) => ValueRef::Double(f64::from(value)),
        MvtValueRef::Double(value) => ValueRef::Double(value),
        MvtValueRef::Int(value) | MvtValueRef::SInt(value) => ValueRef::Int(value),
        MvtValueRef::UInt(value) => ValueRef::Uint(value),
        MvtValueRef::Bool(value) => ValueRef::Bool(value),
        MvtValueRef::Null => ValueRef::Null,
    }
}

/// Decodes a feature's geometry commands into rings, scaling each
/// coordinate by `scale` and rounding it. A `MoveTo` starts a new ring
/// (each point of a multipoint is a ring of its own), a `ClosePath` repeats
/// the ring's first point, and no commands give one empty ring. Fails for
/// an unknown command, a command short of its parameters, or a coordinate
/// outside the `i16` range.
fn decode_geometry(mut commands: impl Iterator<Item = u32>, scale: f32) -> Result<Vec<Vec<Point<i16>>>, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[repr(u32)]
    enum MvtCommand {
        MoveTo = 1,
        LineTo = 2,
        ClosePath = 7,
    }

    impl MvtCommand {
        fn from_u32(value: u32) -> Option<Self> {
            match value {
                1 => Some(MvtCommand::MoveTo),
                2 => Some(MvtCommand::LineTo),
                7 => Some(MvtCommand::ClosePath),
                _ => None,
            }
        }
    }

    /// The most points a command reserves room for: its count comes from
    /// the tile, unchecked, and a malformed tile mustn't reserve much more
    /// than it holds.
    const MAX_RESERVE: usize = 1024 * 1024 / 16;

    let (min, max) = (f32::from(i16::MIN), f32::from(i16::MAX));
    let mut rings = Vec::new();
    let mut ring: Vec<Point<i16>> = Vec::new();
    let (mut x, mut y) = (0i64, 0i64);
    while let Some(command) = commands.next() {
        let count = (command >> 3) as usize;
        match MvtCommand::from_u32(command & 0x7) {
            Some(id @ (MvtCommand::MoveTo | MvtCommand::LineTo)) => {
                if id == MvtCommand::LineTo {
                    // Room for the ClosePath of a polygon ring.
                    ring.reserve(count.min(MAX_RESERVE) + 1);
                }
                for _ in 0..count {
                    let (Some(dx), Some(dy)) = (commands.next(), commands.next()) else {
                        return Err("geometry command parameters past the end".to_owned());
                    };
                    if id == MvtCommand::MoveTo && !ring.is_empty() {
                        rings.push(std::mem::take(&mut ring));
                    }
                    x = x.wrapping_add(i64::from(zigzag(dx)));
                    y = y.wrapping_add(i64::from(zigzag(dy)));
                    let px = (x as f32 * scale).round();
                    let py = (y as f32 * scale).round();
                    if px > max || px < min || py > max || py < min {
                        return Err("geometry coordinates outside the i16 range".to_owned());
                    }
                    // A NaN scale passes the range check and becomes 0.
                    ring.push(Point::new(px as i16, py as i16));
                }
            }
            Some(MvtCommand::ClosePath) => {
                if let Some(&first) = ring.first() {
                    ring.push(first);
                }
            }
            None => return Err("unknown command".to_owned()),
        }
    }
    rings.push(ring);
    Ok(rings)
}

fn zigzag(value: u32) -> i32 {
    (value >> 1) as i32 ^ -((value & 1) as i32)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use fast_mvt::MvtLazyLayer;
    use mln_style::geometry::Point;

    use super::{MvtLayer, MvtLayers, MvtTile, decode_geometry};
    use crate::tile::vector_tile_test::MVT;

    #[test]
    fn layers_decode_each_layer_once() {
        fn decoded<'a>(layer: &'a MvtLayer<'a>) -> *const MvtLazyLayer<'a> {
            &raw const *layer.layer
        }
        let tile = MvtTile::new(Arc::new(MVT.clone()));
        let layers = MvtLayers::new(&tile);
        let [admin, again, water] = ["admin", "admin", "water"].map(|name| layers.layer(name).unwrap().unwrap());
        assert!(std::ptr::eq(decoded(&admin), decoded(&again)));
        assert!(!std::ptr::eq(decoded(&admin), decoded(&water)));
        assert!(layers.layer("missing").unwrap().is_none());
    }

    fn rings(commands: &[u32], scale: f32) -> Vec<Vec<(i16, i16)>> {
        let rings = decode_geometry(commands.iter().copied(), scale).unwrap();
        rings.iter().map(|ring| ring.iter().map(|p: &Point<i16>| (p.x, p.y)).collect()).collect()
    }

    #[test]
    fn decodes_rings() {
        // No commands: one empty ring.
        assert_eq!(rings(&[], 1.0), vec![vec![]]);
        // MoveTo(2): each point is a ring.
        assert_eq!(rings(&[17, 2, 4, 2, 2], 1.0), vec![vec![(1, 2)], vec![(2, 3)]]);
        // MoveTo, LineTo(2), MoveTo, LineTo(1): two lines.
        assert_eq!(
            rings(&[9, 0, 0, 18, 2, 0, 0, 2, 9, 2, 2, 10, 1, 1], 1.0),
            vec![vec![(0, 0), (1, 0), (1, 1)], vec![(2, 2), (1, 1)]]
        );
        // ClosePath repeats the first point; the scale rounds.
        assert_eq!(rings(&[9, 2, 2, 18, 2, 0, 0, 2, 15], 2.5), vec![vec![(3, 3), (5, 3), (5, 5), (3, 3)]]);
    }

    #[test]
    fn rejects_malformed_commands() {
        let error = |commands: &[u32], scale| decode_geometry(commands.iter().copied(), scale).unwrap_err();
        assert_eq!(error(&[3], 1.0), "unknown command");
        assert_eq!(error(&[17, 2, 4, 2], 1.0), "geometry command parameters past the end");
        assert_eq!(error(&[9, 2, 0], 40000.0), "geometry coordinates outside the i16 range");
    }
}
