// Reading MVT and MLT tiles: the fixtures' layers and features, and the
// errors of malformed tiles, which never panic. The protobuf encoding and the
// mutations here also make the tiles of the tile store's tests of malformed
// tiles.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use mln_style::feature::{GeometryTileFeature, Identifier};
use mln_style::geometry::FeatureType;
use proptest::prelude::*;

use crate::tile::{MltTile, MvtTile, TileData, TileError};

fn read_file(path: &str) -> Vec<u8> {
    std::fs::read(Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("testdata").join(path)).unwrap()
}

pub(crate) static MVT: LazyLock<Vec<u8>> = LazyLock::new(|| read_file("test/fixtures/map/issue12432/0-0-0.mvt"));
static MLT: LazyLock<Vec<u8>> = LazyLock::new(|| read_file("test/fixtures/map/issue12432/0-0-0.mlt"));
static MLT_FAST_PFOR: LazyLock<Vec<u8>> =
    LazyLock::new(|| read_file("test/fixtures/map/issue12432/0-0-0-fastpfor.mlt"));

/// The fixtures' layers.
const LAYERS: [&str; 2] = ["admin", "water"];

/// Calls every accessor of every feature of the layers, as the tile worker
/// and the queries do, and returns the first error.
fn read_all(data: &TileData) -> Option<String> {
    let mut first = None;
    for name in LAYERS {
        let layer = match data.layer(name) {
            Ok(Some(layer)) => layer,
            Ok(None) => continue,
            Err(error) => {
                first.get_or_insert(error.to_string());
                continue;
            }
        };
        let _ = layer.name();
        for i in 0..layer.len() {
            let feature = match layer.feature(i) {
                Ok(feature) => feature,
                Err(error) => {
                    first.get_or_insert(error.to_string());
                    continue;
                }
            };
            feature.feature_type();
            feature.id();
            feature.value("name");
            feature.properties();
            if let Err(error) = feature.geometry() {
                first.get_or_insert(error.to_string());
            }
        }
    }
    first
}

// Protobuf encoding for hand-made tiles.
pub(crate) fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub(crate) fn varint_field(out: &mut Vec<u8>, tag: u64, value: u64) {
    varint(out, tag << 3);
    varint(out, value);
}

pub(crate) fn bytes_field(out: &mut Vec<u8>, tag: u64, bytes: &[u8]) {
    varint(out, (tag << 3) | 2);
    varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// A tile with one layer "l" (key "k", values "v" and "w") holding one
/// point feature with the given packed tags.
fn tile_with_tags(tags: &[u64]) -> Vec<u8> {
    tile_with_keys_and_tags(&[b"k"], tags)
}

/// A tile with one layer "l" (`keys`, values "v" and "w") holding one point
/// feature with the given packed tags.
fn tile_with_keys_and_tags(keys: &[&[u8]], tags: &[u64]) -> Vec<u8> {
    let mut packed_tags = Vec::new();
    for &tag in tags {
        varint(&mut packed_tags, tag);
    }
    let mut feature = Vec::new();
    varint_field(&mut feature, 1, 1); // id
    bytes_field(&mut feature, 2, &packed_tags);
    varint_field(&mut feature, 3, 1); // POINT
    bytes_field(&mut feature, 4, &[9, 0, 0]); // MoveTo(0, 0)
    let mut value = Vec::new();
    bytes_field(&mut value, 1, b"v");
    let mut other_value = Vec::new();
    bytes_field(&mut other_value, 1, b"w");
    let mut layer = Vec::new();
    varint_field(&mut layer, 15, 2); // version
    bytes_field(&mut layer, 1, b"l");
    bytes_field(&mut layer, 2, &feature);
    for key in keys {
        bytes_field(&mut layer, 3, key);
    }
    bytes_field(&mut layer, 4, &value);
    bytes_field(&mut layer, 4, &other_value);
    varint_field(&mut layer, 5, 4096); // extent
    let mut tile = Vec::new();
    bytes_field(&mut tile, 3, &layer);
    tile
}

#[test]
fn corrupt_mvt_tile_is_a_layer_error() {
    let tile = MvtTile::new(Arc::new(b"CORRUPTED".to_vec()));
    let message = "protobuf decode error: invalid wire type: 7";
    assert_eq!(tile.layer_names().unwrap_err().to_string(), message);
    let data = TileData::Mvt(tile);
    assert_eq!(data.layer("water").err().unwrap().to_string(), message);
    assert_eq!(data.has_layer("water").unwrap_err().to_string(), message);
}

#[test]
fn truncated_mvt_tile_is_a_layer_error() {
    let data = TileData::Mvt(MvtTile::new(Arc::new(MVT[..MVT.len() / 2].to_vec())));
    assert_eq!(data.layer("water").err().unwrap().to_string(), "protobuf decode error: unexpected end of buffer");
}

#[test]
fn malformed_tags_are_the_feature_error() {
    let data = TileData::Mvt(MvtTile::new(Arc::new(tile_with_tags(&[0, 0]))));
    let layer = data.layer("l").unwrap().unwrap();
    let feature = layer.feature(0).unwrap();
    assert_eq!(feature.value("k"), Some(mln_style::feature::Value::String("v".to_owned())));

    // A value index past the end of the layer's values, and a key without a
    // value: the feature can't be read, whatever reads it.
    for (tags, message) in [(&[0, 7][..], "invalid value index 7"), (&[0][..], "invalid feature tags length: 1")] {
        let data = TileData::Mvt(MvtTile::new(Arc::new(tile_with_tags(tags))));
        let layer = data.layer("l").unwrap().unwrap();
        assert_eq!(layer.feature(0).err().unwrap().to_string(), message);
    }
}

#[test]
fn repeated_key_keeps_its_first_value() {
    let data = TileData::Mvt(MvtTile::new(Arc::new(tile_with_tags(&[0, 1, 0, 0]))));
    let layer = data.layer("l").unwrap().unwrap();
    let feature = layer.feature(0).unwrap();
    let first = mln_style::feature::Value::String("w".to_owned());
    assert_eq!(feature.properties().into_owned().into_iter().collect::<Vec<_>>(), [("k".to_owned(), first.clone())]);
    assert_eq!(feature.value("k"), Some(first));
}

/// A value is the first tag's whose key is the name, whatever place in a
/// key table that repeats the name the tag points to; a name the table
/// lacks has none.
#[test]
fn values_are_found_by_key_name() {
    let value = |keys: &[&[u8]], tags: &[u64], key: &str| {
        let data = TileData::Mvt(MvtTile::new(Arc::new(tile_with_keys_and_tags(keys, tags))));
        let layer = data.layer("l").unwrap().unwrap();
        layer.feature(0).unwrap().value(key)
    };
    let [v, w] = ["v", "w"].map(|value| Some(mln_style::feature::Value::String(value.to_owned())));
    for (keys, tags, key, expected) in [
        (&[&b"k"[..], b"j"][..], &[1, 0, 0, 1][..], "k", w.clone()),
        (&[b"k", b"j"], &[1, 0, 0, 1], "j", v.clone()),
        (&[b"k", b"j"], &[1, 0], "k", None),
        (&[b"k", b"j"], &[1, 0], "missing", None),
        (&[b"k", b"k"], &[1, 1, 0, 0], "k", w),
        (&[b"k", b"k"], &[0, 0, 1, 1], "k", v),
        (&[b"k", b"k"], &[0, 0], "missing", None),
    ] {
        assert_eq!(value(keys, tags, key), expected, "{keys:?} {tags:?} {key}");
    }
}

/// The fixtures read without errors, with their layers in the order they
/// come in (MVT's sorted), and their features' ids and properties.
#[test]
fn fixtures_read_their_layers_and_features() {
    let cases = [
        (TileData::Mvt(MvtTile::new(Arc::new(MVT.clone()))), ["admin", "water"]),
        (TileData::Mlt(MltTile::new(Arc::new(MLT.clone()))), ["water", "admin"]),
        (TileData::Mlt(MltTile::new(Arc::new(MLT_FAST_PFOR.clone()))), ["water", "admin"]),
    ];
    for (i, (data, layer_names)) in cases.into_iter().enumerate() {
        let names = match &data {
            TileData::Mvt(tile) => tile.layer_names().unwrap(),
            TileData::Mlt(tile) => tile.layer_names(),
            _ => unreachable!(),
        };
        assert_eq!(names, layer_names, "case {i}");
        assert_eq!(read_all(&data), None, "case {i}");
        assert!(data.layer("invalid").unwrap().is_none(), "case {i}");

        let layer = data.layer("admin").unwrap().unwrap();
        assert_eq!(layer.len(), 17154, "case {i}");
        let error = layer.feature(17154).err().unwrap();
        assert!(matches!(error, TileError::OutOfRange(_)), "case {i}");
        assert_eq!(error.to_string(), "index 17154 is out of range for 17154 elements");

        let feature = layer.feature(0).unwrap();
        assert_eq!(feature.feature_type(), FeatureType::LineString, "case {i}");
        assert_eq!(feature.id(), Identifier::Uint(1), "case {i}");
        let properties = feature.properties();
        assert_eq!(properties.len(), 3, "case {i}");
        assert_eq!(properties.get("disputed"), feature.value("disputed").as_ref(), "case {i}");
        assert_eq!(feature.value("invalid"), None, "case {i}");
    }
}

/// A truncation or some overwritten bytes of a tile.
#[derive(Clone, Debug)]
pub(crate) enum Mutation {
    Truncate(prop::sample::Index),
    Overwrite(Vec<(prop::sample::Index, u8)>),
}

/// Truncations, and overwrites of at least one and fewer than `bytes` bytes.
pub(crate) fn mutation(bytes: usize) -> impl Strategy<Value = Mutation> {
    prop_oneof![
        any::<prop::sample::Index>().prop_map(Mutation::Truncate),
        prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..bytes).prop_map(Mutation::Overwrite),
    ]
}

pub(crate) fn mutate(data: &[u8], mutation: &Mutation) -> Vec<u8> {
    match mutation {
        Mutation::Truncate(index) => data[..index.index(data.len())].to_vec(),
        Mutation::Overwrite(bytes) => {
            let mut data = data.to_vec();
            for (index, byte) in bytes {
                let index = index.index(data.len());
                data[index] = *byte;
            }
            data
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn mutated_mvt_tiles_do_not_panic(mutation in mutation(8)) {
        let tile = MvtTile::new(Arc::new(mutate(&MVT, &mutation)));
        let _ = tile.layer_names();
        read_all(&TileData::Mvt(tile));
    }

    #[test]
    fn mutated_mlt_tiles_do_not_panic(mutation in mutation(8), fast_pfor in any::<bool>()) {
        let fixture: &[u8] = if fast_pfor { &MLT_FAST_PFOR } else { &MLT };
        let tile = MltTile::new(Arc::new(mutate(fixture, &mutation)));
        tile.layer_names();
        read_all(&TileData::Mlt(tile));
    }
}
