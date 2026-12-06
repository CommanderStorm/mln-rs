//! Evaluates layer filters once per group of features they can't
//! tell apart, or once per feature for all the layers that compare the same
//! value, rather than once per feature for each layer.

use std::ops::Range;
use std::sync::Arc;

use mln_style::crs::WorldMapping;
use mln_style::expression::{EvaluationContext, Expr, Value};
use mln_style::feature::{GeometryTileFeature, ValueRef};
use mln_style::filter::Filter;
use mln_style::hash::HashMap;

use crate::tile::{FeatureGroups, MvtKeyCodes, TileLayer, group_from_mvt_codes};

/// Which features of a source layer a filter selected, stored sparsely so
/// layouts don't scan rejected features or allocate a per-feature `Vec<bool>`.
#[derive(Clone, Debug)]
pub(crate) enum Selected {
    /// No feature matched.
    Empty,
    /// Every feature matched.
    All,
    /// Sorted matching feature indices in `indices[range]`.
    Slice(Arc<[u32]>, Range<usize>),
    /// Packed bitset of matching features (bit `i` in word `i / 64`).
    Bits(Vec<u64>),
}

impl Selected {
    #[inline]
    pub(crate) fn contains(&self, index: usize) -> bool {
        match self {
            Selected::Empty => false,
            Selected::All => true,
            Selected::Slice(indices, range) => indices[range.clone()].binary_search(&(index as u32)).is_ok(),
            Selected::Bits(words) => words.get(index / 64).is_some_and(|&w| (w >> (index % 64)) & 1 != 0),
        }
    }

    #[inline]
    pub(crate) fn candidates(&self, len: usize) -> SelectedIter<'_> {
        match self {
            Selected::Empty => SelectedIter::Range(0..0),
            Selected::All => SelectedIter::Range(0..len),
            Selected::Slice(indices, range) => SelectedIter::Slice(indices[range.clone()].iter()),
            Selected::Bits(words) => {
                SelectedIter::Bits { words, word_index: 0, current: words.first().copied().unwrap_or(0), len }
            }
        }
    }
}

/// Iterates candidate feature indices in ascending order.
pub(crate) enum SelectedIter<'a> {
    Range(Range<usize>),
    Slice(std::slice::Iter<'a, u32>),
    Bits { words: &'a [u64], word_index: usize, current: u64, len: usize },
}

impl Iterator for SelectedIter<'_> {
    type Item = usize;

    #[inline]
    fn next(&mut self) -> Option<usize> {
        match self {
            SelectedIter::Range(range) => range.next(),
            SelectedIter::Slice(iter) => iter.next().map(|&i| i as usize),
            SelectedIter::Bits { words, word_index, current, len } => {
                while *current == 0 {
                    *word_index += 1;
                    *current = *words.get(*word_index)?;
                }
                let tz = current.trailing_zeros() as usize;
                *current &= *current - 1;
                let idx = *word_index * 64 + tz;
                (idx < *len).then_some(idx)
            }
        }
    }
}

/// Inverted index from scalar operand values to matching feature indices,
/// packed into one shared slice so equality lookups allocate nothing.
struct FeatureIndex {
    null: Range<usize>,
    bools: [Range<usize>; 2],
    numbers: HashMap<u64, Range<usize>>,
    strings: HashMap<String, Range<usize>>,
    indices: Arc<[u32]>,
    len: usize,
}

impl FeatureIndex {
    fn select(&self, value: &Value) -> Option<Selected> {
        let range = match value {
            Value::Null => self.null.clone(),
            Value::Bool(b) => self.bools[usize::from(*b)].clone(),
            Value::Number(n) if n.is_nan() => return None,
            Value::Number(n) => {
                let bits = if *n == 0.0 { 0 } else { n.to_bits() };
                self.numbers.get(&bits).cloned().unwrap_or(0..0)
            }
            Value::String(s) => self.strings.get(s.as_str()).cloned().unwrap_or(0..0),
            _ => return None,
        };
        if range.is_empty() {
            Some(Selected::Empty)
        } else if range.len() == self.len {
            Some(Selected::All)
        } else {
            Some(Selected::Slice(Arc::clone(&self.indices), range))
        }
    }
}

#[derive(Default)]
struct FeatureIndexBuilder {
    null: Vec<u32>,
    bools: [Vec<u32>; 2],
    numbers: HashMap<u64, Vec<u32>>,
    strings: HashMap<String, Vec<u32>>,
}

impl FeatureIndexBuilder {
    fn push_number(&mut self, n: f64, i: u32) {
        if !n.is_nan() {
            let bits = if n == 0.0 { 0 } else { n.to_bits() };
            self.numbers.entry(bits).or_default().push(i);
        }
    }

    fn push_str(&mut self, s: &str, i: u32) {
        if let Some(bucket) = self.strings.get_mut(s) {
            bucket.push(i);
        } else {
            self.strings.insert(s.to_owned(), vec![i]);
        }
    }

    fn push_owned_str(&mut self, s: String, i: u32) {
        if let Some(bucket) = self.strings.get_mut(&s) {
            bucket.push(i);
        } else {
            self.strings.insert(s, vec![i]);
        }
    }

    fn push_ref(&mut self, value: Option<ValueRef<'_>>, i: u32) {
        match value {
            None | Some(ValueRef::Null) => self.null.push(i),
            Some(ValueRef::Bool(b)) => self.bools[usize::from(b)].push(i),
            Some(ValueRef::Double(n)) => self.push_number(n, i),
            Some(ValueRef::Int(n)) => self.push_number(n as f64, i),
            Some(ValueRef::Uint(n)) => self.push_number(n as f64, i),
            Some(ValueRef::String(s)) => self.push_str(s, i),
            Some(ValueRef::Array(_) | ValueRef::Object(_)) => {}
        }
    }

    fn push_value(&mut self, value: Value, i: u32) {
        match value {
            Value::Null => self.null.push(i),
            Value::Bool(b) => self.bools[usize::from(b)].push(i),
            Value::Number(n) => self.push_number(n, i),
            Value::String(s) => self.push_owned_str(s, i),
            _ => {}
        }
    }

    fn finish(self, len: usize) -> FeatureIndex {
        let total = self.null.len()
            + self.bools[0].len()
            + self.bools[1].len()
            + self.numbers.values().map(Vec::len).sum::<usize>()
            + self.strings.values().map(Vec::len).sum::<usize>();
        let mut indices = Vec::with_capacity(total);
        let mut pack = |v: Vec<u32>| {
            let start = indices.len();
            indices.extend_from_slice(&v);
            start..indices.len()
        };
        let null = pack(self.null);
        let [false_vec, true_vec] = self.bools;
        let bools = [pack(false_vec), pack(true_vec)];
        let numbers = self.numbers.into_iter().map(|(k, v)| (k, pack(v))).collect();
        let strings = self.strings.into_iter().map(|(k, v)| (k, pack(v))).collect();
        FeatureIndex { null, bools, numbers, strings, indices: Arc::from(indices), len }
    }
}

fn is_indexable_literal(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => true,
        Value::Number(n) => !n.is_nan(),
        _ => false,
    }
}

/// The inputs apart from the feature that an operand is evaluated with:
/// layouts evaluate with different ones (only symbols pass font faces), so
/// an index serves only evaluations with the same ones. The global state,
/// font faces and available images are compared by address, so a
/// `FilterGroups` serves only evaluations whose inputs outlive it.
#[derive(Clone, PartialEq)]
struct Inputs {
    zoom: Option<f64>,
    canonical: Option<(u8, u32, u32)>,
    world: Option<WorldMapping>,
    global_state: Option<usize>,
    font_faces: Option<usize>,
    available_images: Option<usize>,
}

impl Inputs {
    fn of(context: &EvaluationContext<'_>) -> Inputs {
        Inputs {
            zoom: context.zoom,
            canonical: context.canonical.map(|c| (c.z, c.x, c.y)),
            world: context.world.cloned(),
            global_state: context.global_state.map(|s| std::ptr::from_ref(s).addr()),
            font_faces: context.font_faces.map(|f| std::ptr::from_ref(f).addr()),
            available_images: context.available_images.map(|i| std::ptr::from_ref(i).addr()),
        }
    }
}

/// The features of a source layer by the value an operand gives each.
struct Index {
    layer: String,
    inputs: Inputs,
    operand: Expr,
    operand_hash: u64,
    /// `None` when the layer can't be indexed: a feature was malformed.
    features: Option<FeatureIndex>,
}

/// A tile's feature groups ([`TileLayer::group_features`]) and
/// equality indexes, made on first use and shared by the filters over the
/// same source layer that read the same keys or compare the same operand.
#[derive(Default)]
pub(crate) struct FilterGroups {
    /// Per source layer and set of keys: its groups, or none when the layer
    /// gave none.
    sets: Vec<(String, Box<[String]>, Option<FeatureGroups>)>,
    indexes: Vec<Index>,
    /// Union of filter property keys planned per source layer, so an MVT
    /// layer extracts all needed columns in one scan instead of once per
    /// distinct key subset.
    planned_keys: HashMap<String, Vec<String>>,
    /// Extracted MVT geometry types and value-table codes per source layer;
    /// `None` marks a layer with a malformed feature.
    mvt_codes: HashMap<String, Option<MvtKeyCodes>>,
}

impl FilterGroups {
    /// Creates a `FilterGroups` pre-seeded with the union of property keys
    /// each source layer's filters read, so MVT layers scan features once.
    pub(crate) fn with_planned_keys(planned_keys: HashMap<String, Vec<String>>) -> Self {
        FilterGroups { planned_keys, ..FilterGroups::default() }
    }

    /// Ensures `mvt_codes` for `name` has extracted `keys` (plus any planned
    /// keys on first scan of `name`). Returns `None` if a feature is malformed.
    fn mvt_codes_for(&mut self, name: &str, mvt: &crate::tile::MvtLayer<'_>, keys: &[String]) -> Option<&MvtKeyCodes> {
        if !self.mvt_codes.contains_key(name) {
            let mut extracted = MvtKeyCodes { geom_types: Box::new([]), columns: HashMap::default() };
            let planned = self.planned_keys.remove(name).unwrap_or_default();
            let ok = if planned.is_empty() {
                mvt.extract_key_codes(keys, &mut extracted)
            } else {
                let mut combined = planned;
                for key in keys {
                    if !combined.iter().any(|k| k == key) {
                        combined.push(key.clone());
                    }
                }
                mvt.extract_key_codes(&combined, &mut extracted)
            };
            self.mvt_codes.insert(name.to_owned(), ok.then_some(extracted));
        } else if let Some(Some(existing)) = self.mvt_codes.get_mut(name)
            && !mvt.extract_key_codes(keys, existing)
        {
            self.mvt_codes.insert(name.to_owned(), None);
        }
        self.mvt_codes.get(name)?.as_ref()
    }

    /// Which features of `layer`, the source layer `name`, `filter` selects,
    /// with `passes` evaluating it for one feature and `context` the inputs it
    /// evaluates with, apart from the feature.
    ///
    /// A filter `["==", operand, literal]` evaluates its operand once per
    /// feature, for every filter of the layer that compares that operand. A
    /// filter that reads only property keys and the geometry type evaluates
    /// once per group. `None` if the filter must evaluate each feature: it
    /// is neither, the layer has no groups, or a feature it evaluated was
    /// malformed.
    pub(crate) fn select(
        &mut self,
        name: &str,
        layer: &TileLayer<'_>,
        filter: &Filter,
        context: &EvaluationContext<'_>,
        passes: impl Fn(&dyn GeometryTileFeature) -> bool,
    ) -> Option<Selected> {
        if let Some(equality) = filter.equality() {
            // A literal that no value equals (NaN) is left to the filter.
            if !is_indexable_literal(equality.value) {
                return None;
            }
            let inputs = Inputs::of(context);
            let at = if let Some(at) = self.indexes.iter().position(|index| {
                index.layer == name
                    && index.inputs == inputs
                    && index.operand_hash == equality.operand_hash
                    && index.operand == *equality.operand
            }) {
                at
            } else {
                let features = self.build_index(name, layer, equality.operand, context);
                self.indexes.push(Index {
                    layer: name.to_owned(),
                    inputs,
                    operand: equality.operand.clone(),
                    operand_hash: equality.operand_hash,
                    features,
                });
                self.indexes.len() - 1
            };
            return self.indexes[at].features.as_ref()?.select(equality.value);
        }

        let keys = filter.property_keys()?;
        let at = if let Some(at) = self.sets.iter().position(|(n, k, _)| n == name && **k == *keys) {
            at
        } else {
            let use_mvt_cache = self.planned_keys.contains_key(name) || self.mvt_codes.contains_key(name);
            let grouped = match layer {
                TileLayer::Mvt(mvt, _) if use_mvt_cache => {
                    self.mvt_codes_for(name, mvt, keys).and_then(|codes| group_from_mvt_codes(codes, keys, mvt.len()))
                }
                _ => layer.group_features(keys),
            };
            self.sets.push((name.to_owned(), keys.into(), grouped));
            self.sets.len() - 1
        };
        let groups = self.sets[at].2.as_ref()?;
        if groups.first.len() <= 64 {
            let mut passing_mask = 0u64;
            let mut passing_features = 0usize;
            for (g, &first) in groups.first.iter().enumerate() {
                let feature = layer.feature(first).ok()?;
                if passes(&feature) {
                    passing_mask |= 1u64 << g;
                    passing_features += (groups.offsets[g + 1] - groups.offsets[g]) as usize;
                }
            }
            if passing_features == 0 {
                return Some(Selected::Empty);
            }
            if passing_features == groups.len {
                return Some(Selected::All);
            }
            if passing_mask.is_power_of_two() {
                let g = passing_mask.trailing_zeros() as usize;
                let range = groups.offsets[g] as usize..groups.offsets[g + 1] as usize;
                return Some(Selected::Slice(Arc::clone(&groups.members), range));
            }
            let mut bits = vec![0u64; groups.len.div_ceil(64)];
            while passing_mask != 0 {
                let g = passing_mask.trailing_zeros() as usize;
                passing_mask &= passing_mask - 1;
                let range = groups.offsets[g] as usize..groups.offsets[g + 1] as usize;
                for &idx in &groups.members[range] {
                    let i = idx as usize;
                    bits[i / 64] |= 1u64 << (i % 64);
                }
            }
            return Some(Selected::Bits(bits));
        }
        let mut passing_groups = Vec::new();
        let mut passing_features = 0usize;
        for (g, &first) in groups.first.iter().enumerate() {
            let feature = layer.feature(first).ok()?;
            if passes(&feature) {
                passing_groups.push(g);
                passing_features += (groups.offsets[g + 1] - groups.offsets[g]) as usize;
            }
        }
        if passing_features == 0 {
            Some(Selected::Empty)
        } else if passing_features == groups.len {
            Some(Selected::All)
        } else if passing_groups.len() == 1 {
            let g = passing_groups[0];
            let range = groups.offsets[g] as usize..groups.offsets[g + 1] as usize;
            Some(Selected::Slice(Arc::clone(&groups.members), range))
        } else {
            let mut bits = vec![0u64; groups.len.div_ceil(64)];
            for g in passing_groups {
                let range = groups.offsets[g] as usize..groups.offsets[g + 1] as usize;
                for &idx in &groups.members[range] {
                    let i = idx as usize;
                    bits[i / 64] |= 1u64 << (i % 64);
                }
            }
            Some(Selected::Bits(bits))
        }
    }

    fn build_index(
        &mut self,
        name: &str,
        layer: &TileLayer<'_>,
        operand: &Expr,
        context: &EvaluationContext<'_>,
    ) -> Option<FeatureIndex> {
        if let Some(prop) = operand.as_property_get() {
            if let TileLayer::Mvt(mvt, _) = layer
                && (self.planned_keys.contains_key(name) || self.mvt_codes.contains_key(name))
            {
                let key_slice = [prop.to_owned()];
                let codes = self.mvt_codes_for(name, mvt, &key_slice)?;
                let mut builder = FeatureIndexBuilder::default();
                let count = mvt.len();
                match codes.columns.get(prop).and_then(|col| col.as_deref()) {
                    Some(col) => {
                        for (i, &val_id) in col.iter().enumerate() {
                            let value = if val_id == u32::MAX { None } else { mvt.value_at(val_id) };
                            builder.push_ref(value, i as u32);
                        }
                    }
                    None => {
                        builder.null.extend(0..count as u32);
                    }
                }
                return Some(builder.finish(count));
            }
            let mut builder = FeatureIndexBuilder::default();
            for i in 0..layer.len() {
                let feature = layer.feature(i).ok()?;
                builder.push_ref(feature.value_ref(prop), i as u32);
            }
            return Some(builder.finish(layer.len()));
        }

        let mut builder = FeatureIndexBuilder::default();
        for i in 0..layer.len() {
            let feature = layer.feature(i).ok()?;
            if let Ok(value) = operand.evaluate(&EvaluationContext { feature: Some(&feature), ..*context }) {
                builder.push_value(value, i as u32);
            }
        }
        Some(builder.finish(layer.len()))
    }
}

#[cfg(test)]
mod tests {
    use mln_style::conversion::{Convertible, Error};
    use mln_style::expression::{Functions, GlobalStateMap};
    use mln_style::feature::Value;
    use mln_style::filter::convert_filter;
    use mln_style::tile_id::CanonicalTileID;
    use mlt_core::encoder::{EncoderConfig, Network, Profile};
    use mlt_core::geo_types::Coord;
    use mlt_core::{GeometryType, LayerWriter, PropKind};

    use super::*;
    use crate::tile::{MltTile, MvtTile, TileData};

    fn varint(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn varint_field(out: &mut Vec<u8>, tag: u64, value: u64) {
        varint(out, tag << 3);
        varint(out, value);
    }

    fn bytes_field(out: &mut Vec<u8>, tag: u64, bytes: &[u8]) {
        varint(out, (tag << 3) | 2);
        varint(out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }

    fn encode_value(value: &Value) -> Vec<u8> {
        let mut out = Vec::new();
        match value {
            Value::String(s) => bytes_field(&mut out, 1, s.as_bytes()),
            Value::Double(d) => {
                varint(&mut out, (3 << 3) | 1);
                out.extend_from_slice(&d.to_le_bytes());
            }
            Value::Int(i) => varint_field(&mut out, 6, ((i << 1) ^ (i >> 63)) as u64),
            Value::Uint(u) => varint_field(&mut out, 5, *u),
            Value::Bool(b) => varint_field(&mut out, 7, u64::from(*b)),
            _ => unreachable!("no other values in these tiles"),
        }
        out
    }

    /// A road network as one MVT layer "roads": few distinct values over
    /// many features, keys some features lack, a column of mixed types, a
    /// key unique to each feature, equal values at distinct value indices,
    /// a key twice in the key table and a feature with a key twice.
    fn roads() -> Vec<u8> {
        let classes = ["motorway", "primary", "minor", "path"];
        let mut keys: Vec<String> = Vec::new();
        let mut values: Vec<Vec<u8>> = Vec::new();
        let mut value_index: HashMap<Vec<u8>, u32> = HashMap::default();
        let mut features = Vec::new();
        for i in 0..400u64 {
            let mut tags: Vec<(&str, Value)> = vec![
                ("class", Value::String(classes[i as usize % 4].into())),
                ("layer", Value::Int(i as i64 % 5 - 2)),
                ("ramp", Value::Bool(i % 11 == 0)),
                ("mixed", if i % 2 == 0 { Value::Uint(1) } else { Value::String("1".into()) }),
                ("width", Value::Double((i % 3) as f64 + 1.5)),
                ("name", Value::String(format!("road {i}"))),
                ("prefix", Value::String("cl".into())),
            ];
            if i % 3 == 0 {
                tags.push(("brunnel", Value::String("bridge".into())));
            }
            if i % 13 == 0 {
                // A repeated key: the first tag wins.
                tags.insert(0, ("class", Value::String("ferry".into())));
            }
            let mut packed = Vec::new();
            for (n, (key, value)) in tags.iter().enumerate() {
                // "class" is in the key table twice; features alternate.
                let key_at = if let Some((at, _)) =
                    keys.iter().enumerate().filter(|(_, k)| k == key).nth((i as usize + n) % 2)
                {
                    at
                } else {
                    keys.push((*key).to_owned());
                    keys.len() - 1
                };
                let encoded = encode_value(value);
                let value_at = match value_index.get(&encoded) {
                    Some(&at) if i % 37 != 0 => at,
                    _ => {
                        values.push(encoded.clone());
                        let at = values.len() as u32 - 1;
                        value_index.entry(encoded).or_insert(at);
                        at
                    }
                };
                varint(&mut packed, key_at as u64);
                varint(&mut packed, u64::from(value_at));
            }
            let geom_type = [2u64, 2, 2, 3, 1, 0][i as usize % 6];
            let geometry: &[u8] = match geom_type {
                1 => &[9, 2, 2],
                2 => &[9, 0, 0, 10, 2, 2],
                3 => &[9, 0, 0, 26, 2, 0, 0, 2, 1, 1, 15],
                _ => &[],
            };
            let mut feature = Vec::new();
            varint_field(&mut feature, 1, i);
            bytes_field(&mut feature, 2, &packed);
            varint_field(&mut feature, 3, geom_type);
            bytes_field(&mut feature, 4, geometry);
            features.push(feature);
        }
        let mut layer = Vec::new();
        varint_field(&mut layer, 15, 2);
        bytes_field(&mut layer, 1, b"roads");
        for feature in &features {
            bytes_field(&mut layer, 2, feature);
        }
        for key in &keys {
            bytes_field(&mut layer, 3, key.as_bytes());
        }
        for value in &values {
            bytes_field(&mut layer, 4, value);
        }
        varint_field(&mut layer, 5, 4096);
        let mut tile = Vec::new();
        bytes_field(&mut tile, 3, &layer);
        tile
    }

    fn parse_filter(json: &str) -> Filter {
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        convert_filter(&Convertible::from(&json), &Functions::with_builtins(), &mut Error::default()).expect("filter")
    }

    /// Asserts that filters select the same features of `layer`, the source
    /// layer `name`, in groups or by index as one by one, at each zoom: the
    /// `grouped` ones in groups or by index, the `per_feature` ones (which
    /// read more of a feature) by index if they are equalities, and one by
    /// one otherwise. Returns the groups.
    fn check_selection(name: &str, layer: &TileLayer<'_>, grouped: &[&str], per_feature: &[&str]) -> FilterGroups {
        let mut global_state = GlobalStateMap::new();
        global_state.insert("class".to_owned(), Value::String("primary".into()));
        let canonical = CanonicalTileID::new(0, 0, 0);
        let mut groups = FilterGroups::default();
        for (text, expect_grouped) in grouped.iter().map(|t| (t, true)).chain(per_feature.iter().map(|t| (t, false))) {
            let filter = parse_filter(text);
            for zoom in [10.0, 14.0] {
                let passes = |feature: &dyn GeometryTileFeature| {
                    filter.evaluate(
                        &EvaluationContext::with_zoom_feature(zoom, Some(feature))
                            .with_canonical_tile_id(Some(&canonical))
                            .with_global_state(Some(&global_state)),
                    )
                };
                let one_by_one: Vec<bool> = (0..layer.len()).map(|i| passes(&layer.feature(i).unwrap())).collect();
                let selects_none = ["nothing", "within", "zoom"].iter().any(|t| text.contains(t));
                assert!(one_by_one.contains(&true) || selects_none, "{text}");
                let context = EvaluationContext::new(zoom)
                    .with_canonical_tile_id(Some(&canonical))
                    .with_global_state(Some(&global_state));
                let selected = groups.select(name, layer, &filter, &context, passes);
                if expect_grouped || filter.equality().is_some() {
                    let selected = selected.expect("{text} at {zoom}");
                    let as_bools: Vec<bool> = (0..layer.len()).map(|i| selected.contains(i)).collect();
                    assert_eq!(as_bools, one_by_one, "{text} at {zoom}");
                    let expected_indices: Vec<usize> =
                        one_by_one.iter().enumerate().filter_map(|(i, &p)| p.then_some(i)).collect();
                    let actual_indices: Vec<usize> = selected.candidates(layer.len()).collect();
                    assert_eq!(actual_indices, expected_indices, "candidates mismatch for {text} at {zoom}");
                } else {
                    assert!(selected.is_none(), "{text}");
                }
            }
        }
        groups
    }

    /// The number of groups for `keys`, if the layer gave groups.
    fn group_count(groups: &FilterGroups, keys: &[&str]) -> Option<usize> {
        let (_, _, groups) = (groups.sets.iter())
            .find(|(_, k, _)| k.iter().map(String::as_str).eq(keys.iter().copied()))
            .expect("grouped");
        groups.as_ref().map(|g| g.first.len())
    }

    /// Filters select the same features of an MVT layer in groups as one by
    /// one; those that read more of a feature evaluate each feature.
    #[test]
    fn grouped_selection_matches_each_feature() {
        let data = TileData::Mvt(MvtTile::new(Arc::new(roads())));
        let layer = data.layer("roads").unwrap().unwrap();
        let grouped = [
            r#"["==", ["get", "class"], "motorway"]"#,
            r#"["==", ["get", "class"], "ferry"]"#,
            r#"["all", ["==", "$type", "LineString"], ["!=", "brunnel", "bridge"]]"#,
            r#"["match", ["get", "class"], ["primary", "minor"], ["<", ["get", "layer"], 0], false]"#,
            r#"["any", ["get", "ramp"], ["has", "brunnel"]]"#,
            r#"["!has", "brunnel"]"#,
            r#"["has", "nothing"]"#,
            r#"["in", "class", "path", "minor"]"#,
            r#"[">=", "layer", 0]"#,
            r#"[">", ["get", "width"], 2]"#,
            r#"["==", ["get", "mixed"], 1]"#,
            r#"["to-boolean", ["get", "mixed"]]"#,
            r#"["==", ["geometry-type"], "Polygon"]"#,
            r#"["in", "$type", "Point", "Polygon"]"#,
            r#"["==", ["get", ["concat", "cl", "ass"]], "path"]"#,
            r#"["all", [">=", ["zoom"], 12], ["==", ["get", "class"], "path"]]"#,
            r#"["step", ["zoom"], ["==", ["get", "class"], "minor"], 12, ["has", "brunnel"]]"#,
            r#"["==", ["get", "class"], ["global-state", "class"]]"#,
            r#"["let", "c", ["get", "class"], ["==", ["var", "c"], "minor"]]"#,
        ];
        let per_feature = [
            r#"["<", ["id"], 30]"#,
            r#"["has", "$id"]"#,
            r#"["==", ["get", ["concat", ["get", "prefix"], "ass"]], "path"]"#,
            r#"["==", ["get", "class", ["properties"]], "path"]"#,
            r#"["==", ["get", "name"], "road 7"]"#,
            r#"["within", {"type": "Polygon", "coordinates": [[[0, 0], [0, 1], [1, 1], [0, 0]]]}]"#,
            r#"[">", ["distance", {"type": "Point", "coordinates": [0, 0]}], 0]"#,
            r#"["<", ["get", "name"], "road 7"]"#,
            r#"["==", ["%", ["number", ["id"]], 7], 3]"#,
        ];
        let groups = check_selection("roads", &layer, &grouped, &per_feature);
        // 400 roads in about 4 classes by 4 geometry types, plus the few
        // values at a second index.
        let classes = group_count(&groups, &["class"]);
        assert!(classes.is_some_and(|n| n < 50), "{classes:?}");
        // A key unique to each feature gives no groups.
        assert_eq!(group_count(&groups, &["name"]), None);
    }

    /// Planned keys let overlapping filter key subsets on an MVT layer reuse
    /// one extracted column table instead of rescanning the layer per subset.
    #[test]
    fn planned_mvt_keys_serve_overlapping_subsets_and_equalities() {
        let data = TileData::Mvt(MvtTile::new(Arc::new(roads())));
        let layer = data.layer("roads").unwrap().unwrap();
        let planned: HashMap<String, Vec<String>> = [(
            "roads".to_owned(),
            vec!["class".to_owned(), "brunnel".to_owned(), "ramp".to_owned(), "layer".to_owned()],
        )]
        .into_iter()
        .collect();
        let mut groups = FilterGroups::with_planned_keys(planned);
        let context = EvaluationContext::new(14.0);
        for text in [
            r#"["==", ["get", "class"], "motorway"]"#,
            r#"["==", ["get", "class"], "absent-class"]"#,
            r#"["all", ["==", "$type", "LineString"], ["!=", "brunnel", "bridge"]]"#,
            r#"["any", ["get", "ramp"], ["has", "brunnel"]]"#,
            r#"["match", ["get", "class"], ["primary", "minor"], ["<", ["get", "layer"], 0], false]"#,
        ] {
            let filter = parse_filter(text);
            let passes =
                |f: &dyn GeometryTileFeature| filter.evaluate(&EvaluationContext { feature: Some(f), ..context });
            let expected: Vec<usize> = (0..layer.len()).filter(|&i| passes(&layer.feature(i).unwrap())).collect();
            let selected = groups.select("roads", &layer, &filter, &context, passes).unwrap();
            let actual: Vec<usize> = selected.candidates(layer.len()).collect();
            assert_eq!(actual, expected, "{text}");
        }
        assert!(groups.planned_keys.is_empty());
        assert_eq!(groups.mvt_codes.len(), 1);
    }

    /// An equality index serves only evaluations with the same inputs: the
    /// layouts of one tile evaluate with different ones.
    #[test]
    fn equality_index_is_per_context() {
        let data = TileData::Mvt(MvtTile::new(Arc::new(roads())));
        let layer = data.layer("roads").unwrap().unwrap();
        let filter = parse_filter(r#"["==", ["concat", ["get", "class"], ["global-state", "suffix"]], "minor-a"]"#);
        let state = |suffix: &str| GlobalStateMap::from([("suffix".to_owned(), Value::String(suffix.into()))]);
        let (a, b) = (state("-a"), state("-b"));
        let canonical = CanonicalTileID::new(0, 0, 0);
        let mut groups = FilterGroups::default();
        for global_state in [&a, &b, &a] {
            let context = EvaluationContext::new(14.0)
                .with_canonical_tile_id(Some(&canonical))
                .with_global_state(Some(global_state));
            let passes = |feature: &dyn GeometryTileFeature| {
                filter.evaluate(&EvaluationContext { feature: Some(feature), ..context })
            };
            let one_by_one: Vec<bool> = (0..layer.len()).map(|i| passes(&layer.feature(i).unwrap())).collect();
            let selected = groups.select("roads", &layer, &filter, &context, passes).unwrap();
            let as_bools: Vec<bool> = (0..layer.len()).map(|i| selected.contains(i)).collect();
            assert_eq!(as_bools, one_by_one);
        }
        assert_eq!(groups.indexes.len(), 2);
    }

    /// A road network as one MLT layer "roads", a column per key and type:
    /// few distinct values over many features, keys some features lack, a
    /// key unique to each feature, and every geometry type.
    fn roads_mlt() -> Vec<u8> {
        let classes = ["motorway", "primary", "minor", "path"];
        let names: Vec<String> = (0..400).map(|i| format!("road {i}")).collect();
        let mut layer = LayerWriter::new("roads", 4096).unwrap();
        let class = layer.add_property("class", PropKind::Str).unwrap();
        let level = layer.add_property("layer", PropKind::I32).unwrap();
        let ramp = layer.add_property("ramp", PropKind::Bool).unwrap();
        let width = layer.add_property("width", PropKind::F64).unwrap();
        let height = layer.add_property("height", PropKind::F32).unwrap();
        let osm_id = layer.add_property("osm_id", PropKind::I64).unwrap();
        let rank = layer.add_property("rank", PropKind::U64).unwrap();
        let admin = layer.add_property("admin", PropKind::U32).unwrap();
        let name = layer.add_property("name", PropKind::Str).unwrap();
        let prefix = layer.add_property("prefix", PropKind::Str).unwrap();
        let brunnel = layer.add_property("brunnel", PropKind::Str).unwrap();
        let types = [
            GeometryType::LineString,
            GeometryType::LineString,
            GeometryType::MultiLineString,
            GeometryType::Polygon,
            GeometryType::Point,
            GeometryType::MultiPoint,
            GeometryType::MultiPolygon,
        ];
        for i in 0..400u32 {
            let geometry_type = types[i as usize % types.len()];
            let mut feature = layer.feature(geometry_type);
            let x = (i % 64) as i32 * 64;
            let line = [Coord { x, y: 0 }, Coord { x: x + 32, y: 32 }];
            let ring = [Coord { x, y: 0 }, Coord { x: x + 32, y: 0 }, Coord { x: x + 32, y: 32 }];
            match geometry_type {
                GeometryType::Point => feature.points([line[0]]),
                GeometryType::MultiPoint => feature.points(line),
                GeometryType::LineString | GeometryType::MultiLineString => feature.line(line),
                GeometryType::Polygon | GeometryType::MultiPolygon => feature.exterior_ring(ring),
            }
            .unwrap();
            feature.id(Some(u64::from(i)));
            if i % 17 != 0 {
                feature.property(class, classes[i as usize % 4]).unwrap();
            }
            feature.property(level, i as i32 % 5 - 2).unwrap();
            feature.property(ramp, i % 11 == 0).unwrap();
            feature.property(width, f64::from(i % 3) + 1.5).unwrap();
            feature.property(height, (i % 4) as f32 * 0.75 + 1.0).unwrap();
            feature.property(osm_id, 4_000_000_000 + i64::from(i % 3)).unwrap();
            feature.property(rank, u64::from(i % 7)).unwrap();
            feature.property(admin, i % 4).unwrap();
            feature.property(name, names[i as usize].as_str()).unwrap();
            feature.property(prefix, "cl").unwrap();
            if i % 3 == 0 {
                feature.property(brunnel, "bridge").unwrap();
            }
            feature.finish().unwrap();
        }
        layer.encode(EncoderConfig::from_profile(Profile::Native(Network::Cellular4G))).unwrap()
    }

    /// Filters select the same features of an MLT layer in groups as one by
    /// one; those that read more of a feature evaluate each feature.
    #[test]
    fn grouped_mlt_selection_matches_each_feature() {
        let data = TileData::Mlt(MltTile::new(Arc::new(roads_mlt())));
        let layer = data.layer("roads").unwrap().unwrap();
        let grouped = [
            r#"["==", ["get", "class"], "motorway"]"#,
            r#"["!has", "class"]"#,
            r#"["all", ["==", "$type", "LineString"], ["!=", "brunnel", "bridge"]]"#,
            r#"["match", ["get", "class"], ["primary", "minor"], ["<", ["get", "layer"], 0], false]"#,
            r#"["any", ["get", "ramp"], ["has", "brunnel"]]"#,
            r#"["has", "nothing"]"#,
            r#"["in", "class", "path", "minor"]"#,
            r#"[">=", "layer", 0]"#,
            r#"[">", ["get", "width"], 2]"#,
            r#"["<", ["get", "height"], 2.5]"#,
            r#"["==", ["get", "osm_id"], 4000000001]"#,
            r#"["<", ["get", "rank"], 3]"#,
            r#"["==", ["get", "admin"], 2]"#,
            r#"["==", ["geometry-type"], "Polygon"]"#,
            r#"["in", "$type", "Point", "Polygon"]"#,
            r#"["==", ["get", ["concat", "cl", "ass"]], "path"]"#,
            r#"["all", [">=", ["zoom"], 12], ["==", ["get", "class"], "path"]]"#,
            r#"["step", ["zoom"], ["==", ["get", "class"], "minor"], 12, ["has", "brunnel"]]"#,
            r#"["==", ["get", "class"], ["global-state", "class"]]"#,
            r#"["let", "c", ["get", "class"], ["==", ["var", "c"], "minor"]]"#,
        ];
        let per_feature = [
            r#"["<", ["id"], 30]"#,
            r#"["has", "$id"]"#,
            r#"["==", ["get", ["concat", ["get", "prefix"], "ass"]], "path"]"#,
            r#"["==", ["get", "class", ["properties"]], "path"]"#,
            r#"["==", ["get", "name"], "road 7"]"#,
            r#"["within", {"type": "Polygon", "coordinates": [[[0, 0], [0, 1], [1, 1], [0, 0]]]}]"#,
            r#"[">", ["distance", {"type": "Point", "coordinates": [0, 0]}], 0]"#,
            r#"["<", ["get", "name"], "road 7"]"#,
            r#"["==", ["%", ["number", ["id"]], 7], 3]"#,
        ];
        let groups = check_selection("roads", &layer, &grouped, &per_feature);
        // 400 roads in 4 classes or none, by 3 geometry types.
        assert_eq!(group_count(&groups, &["class"]), Some(15));
        // A key unique to each feature gives no groups.
        assert_eq!(group_count(&groups, &["name"]), None);
    }
}
