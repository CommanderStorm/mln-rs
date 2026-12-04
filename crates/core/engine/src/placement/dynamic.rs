//! Engine-owned placement participant for dynamic / plugin layers whose
//! `DynamicLayerConfig::participates_in_placement` is `true`.
//!
//! Interleaves in style order with built-in `symbol` layers on the shared
//! [`CollisionIndex`], supporting `Overlap::{Never, Always, Cooperative}`,
//! `ignore_placement`, `pitch_with_map`, `rotate_with_map`, screen-space
//! translations, `box_scale`, terrain height & occlusion, `MapMode::Tile`
//! border-crossing placement, cross-tile deduplication, continuous fade
//! continuity, collision debug shapes, and `query_rendered_features`.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use glam::{DMat4, DVec2, DVec4, Vec2};
use mln_style::constants::EXTENT;
use mln_style::geometry::Point;
use mln_style::hash::{HashMap, HashSet};
use mln_style::layer::ErasedLayerStyle;
use mln_style::sort;

use super::grid::{Aabb, Shape};
use super::index::{CollisionGroup, CollisionIndex, Item, RetainedQueryData, next_bucket_instance_id};
use super::run::ErasedPlacement;
use super::{BucketKey, CommitCx, PlaceCx, Placed, PlacingLayer, PrepareCx, Prepared, TestedShape, UpdateCx};
use crate::camera::{ProjectedTilePoint, ProjectionData, TileProjector, View};
use crate::layer::dynamic::{DynamicBucket, DynamicCollisionItem, DynamicPlacementState};
use crate::layer::layer_drawing::BucketChanges;
use crate::layer::render_layer::{DynamicPlacementParams, FrameSourceTiles, RenderLayer};
use crate::map::MapMode;
use crate::query::feature_index::{FeatureIndex, IndexedSubfeature};
use crate::render::terrain::{TerrainElevation, TileGround};
use crate::render::tile::{FoundTile, RenderTile, TileContent, ViewPlace};
use crate::tile::{OverscaledTileID, UnwrappedTileID};
use crate::tile_store::contents::Contents;
use crate::worker::job::SourceKey;

/// Minimum perspective ratio for placing a point item (matches `symbol`).
const PERSPECTIVE_RATIO_CUTOFF: f32 = 0.6;

type CollisionBoundaries = [f32; 4];

/// Cross-tile deduplication identity: `(layer_hash, world_wrap, cross_tile_key)`.
/// Scoping by `world_wrap` deduplicates overlapping tiles within the same world
/// copy without suppressing separate visible world copies on a flat map.
type CrossTileId = (u64, i16, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ItemKey {
    BucketItem(u32, u32),
    CrossTile(CrossTileId),
}

fn hash_layer_id(id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

fn item_key(layer_hash: u64, wrap: i16, bucket_instance_id: u32, item_index: usize, cross_tile_key: u64) -> ItemKey {
    if cross_tile_key != 0 {
        ItemKey::CrossTile((layer_hash, wrap, cross_tile_key))
    } else {
        ItemKey::BucketItem(bucket_instance_id, item_index as u32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PlacedTile {
    id: UnwrappedTileID,
    overscaled_id: OverscaledTileID,
    hold_for_fade: bool,
    projection: ProjectionData,
    matrix: DMat4,
}

impl PlacedTile {
    fn new(tile: &RenderTile) -> Self {
        PlacedTile {
            id: tile.id(),
            overscaled_id: *tile.overscaled_tile_id(),
            hold_for_fade: tile.hold_for_fade(),
            projection: *tile.projection(),
            matrix: *tile.matrix(),
        }
    }
}

#[derive(Clone)]
struct BucketPlacementData {
    bucket: BucketKey,
    tile: PlacedTile,
    feature_index: Option<Arc<FeatureIndex>>,
    source_layer: Arc<str>,
    leader_id: Arc<str>,
}

impl PartialEq for BucketPlacementData {
    fn eq(&self, other: &Self) -> bool {
        self.bucket == other.bucket && self.tile == other.tile
    }
}

struct DynamicLayerFrame {
    key: usize,
    layer_hash: u64,
    style: Arc<dyn ErasedLayerStyle>,
    params: DynamicPlacementParams,
    buckets: Vec<BucketPlacementData>,
}

#[derive(Clone, PartialEq)]
struct PlacedDynamicBucket {
    layer: usize,
    layer_hash: u64,
    params: DynamicPlacementParams,
    instance_id: u32,
    data: BucketPlacementData,
}

#[derive(Clone, Copy, Debug)]
struct RunPlacement {
    placed: bool,
    offscreen: bool,
}

#[derive(Default)]
struct PlacementRun {
    prev: Option<HashMap<ItemKey, DynamicPlacementState>>,
    next: HashMap<ItemKey, RunPlacement>,
    cross_tile_winners: HashMap<CrossTileId, (u32, usize)>,
    crossing_handled: HashSet<(u32, usize)>,
}

/// Engine-owned placement participant for one placing [`DynamicLayerType`].
pub(crate) struct DynamicPlacement {
    layer_type: &'static str,
    layers: Vec<DynamicLayerFrame>,
    active: usize,
    buckets: Vec<PlacedDynamicBucket>,
    placed: Option<Vec<PlacedDynamicBucket>>,
    current: HashMap<ItemKey, DynamicPlacementState>,
    cross_tile_winners: HashMap<CrossTileId, (u32, usize)>,
    run: PlacementRun,
}

impl DynamicPlacement {
    pub(crate) fn new(layer_type: &'static str) -> Self {
        DynamicPlacement {
            layer_type,
            layers: Vec::new(),
            active: 0,
            buckets: Vec::new(),
            placed: None,
            current: HashMap::default(),
            cross_tile_winners: HashMap::default(),
            run: PlacementRun::default(),
        }
    }

    fn next_layer(
        &mut self,
        key: usize,
        style: &Arc<dyn ErasedLayerStyle>,
        params: DynamicPlacementParams,
    ) -> &mut DynamicLayerFrame {
        if self.active == self.layers.len() {
            let id_str = style.base().id.as_str();
            self.layers.push(DynamicLayerFrame {
                key,
                layer_hash: hash_layer_id(id_str),
                style: Arc::clone(style),
                params,
                buckets: Vec::new(),
            });
        }
        let layer = &mut self.layers[self.active];
        self.active += 1;
        layer.key = key;
        if !Arc::ptr_eq(&layer.style, style) {
            layer.layer_hash = hash_layer_id(style.base().id.as_str());
            layer.style = Arc::clone(style);
        }
        layer.params = params;
        layer.buckets.clear();
        layer
    }
}

#[derive(Clone, Copy)]
struct ProjectedAnchor {
    point: Vec2,
    perspective_ratio: f32,
    signed_distance_from_camera: f32,
    occluded: bool,
}

fn to_viewport(index: &CollisionIndex, projected: &ProjectedTilePoint) -> ProjectedAnchor {
    let distance = projected.signed_distance_from_camera as f32;
    ProjectedAnchor {
        point: index.to_grid(projected.point.x, projected.point.y),
        perspective_ratio: 0.5 + 0.5 * index.view().camera_to_center_distance() as f32 / distance,
        signed_distance_from_camera: distance,
        occluded: projected.occluded,
    }
}

fn project_anchor(
    index: &CollisionIndex,
    projector: &TileProjector<'_>,
    point: Vec2,
    elevation: f32,
) -> ProjectedAnchor {
    to_viewport(index, &projector.project(&Point::new(f64::from(point.x), f64::from(point.y)), f64::from(elevation)))
}

fn tile_skew_vectors(view: &View) -> (DVec2, DVec2) {
    let cos_roll = view.roll().cos();
    let sin_roll = view.roll().sin();
    let cos_pitch = view.pitch().cos();
    let cos_bearing = (-view.angle()).cos();
    let sin_bearing = (-view.angle()).sin();
    let unit = |v: DVec2| if v.length() < 1.0e-9 { DVec2::ZERO } else { v / v.length() };
    let vec_south = unit(DVec2::new(
        -cos_bearing * cos_pitch * sin_roll - sin_bearing * cos_roll,
        -sin_bearing * cos_pitch * sin_roll + cos_bearing * cos_roll,
    ));
    let vec_east = unit(DVec2::new(
        cos_bearing * cos_pitch * cos_roll - sin_bearing * sin_roll,
        sin_bearing * cos_pitch * cos_roll + cos_bearing * sin_roll,
    ));
    (vec_east, vec_south)
}

fn project_tile_boundaries(index: &CollisionIndex, pos_matrix: &DMat4) -> CollisionBoundaries {
    let project = |p: Vec2| {
        let v = *pos_matrix * DVec4::new(f64::from(p.x), f64::from(p.y), 0.0, 1.0);
        index.to_grid(v[0] / v[3], v[1] / v[3])
    };
    let tl = project(Vec2::ZERO);
    let br = project(Vec2::new(EXTENT as f32, EXTENT as f32));
    [tl.x, tl.y, br.x, br.y]
}

fn border_intersection_min_length(boundaries: &CollisionBoundaries, tile_edges: &CollisionBoundaries) -> Option<i32> {
    let [x1, y1, x2, y2] = *boundaries;
    let [tx1, ty1, tx2, ty2] = *tile_edges;
    let min = |a: f32, b: f32| if b < a { b } else { a };

    let mut min_len = i32::MAX;
    let mut intersects = false;

    let mut vlen = min(tx1 - x1, x2 - tx1) as i32;
    if vlen <= 0 {
        vlen = min(tx2 - x1, x2 - tx2) as i32;
    }
    if vlen > 0 {
        intersects = true;
        min_len = min_len.min(vlen);
    }

    let mut hlen = min(ty1 - y1, y2 - ty1) as i32;
    if hlen <= 0 {
        hlen = min(ty2 - y1, y2 - ty2) as i32;
    }
    if hlen > 0 {
        intersects = true;
        min_len = min_len.min(hlen);
    }

    intersects.then_some(min_len)
}

struct EvaluatedBox {
    shape: Shape,
    bounds: Aabb,
    occluded: bool,
    perspective_ratio: f32,
    stands_at: (Point<f64>, f64),
}

fn evaluate_item_box(
    index: &CollisionIndex,
    view: &View,
    ground: Option<&TerrainElevation>,
    tile: &PlacedTile,
    params: &DynamicPlacementParams,
    item: &DynamicCollisionItem,
) -> Option<EvaluatedBox> {
    let projector = TileProjector::with_data(view, &tile.id, tile.projection);
    let translate =
        Vec2::from(RenderTile::tile_unit_translation(&tile.id, params.translate_px, params.translate_anchor, view));
    let raw_anchor = Vec2::from(item.anchor);
    let anchor = raw_anchor + translate;
    let ground_height = ground.map_or(0.0, |g| TileGround::new(g, tile.id).height(raw_anchor));
    let elevation = ground_height + item.elevation;

    let projected = project_anchor(index, &projector, anchor, elevation);
    let behind_camera = projected.signed_distance_from_camera <= 0.0;
    let past_horizon = projector.is_past_mercator_horizon(f64::from(projected.signed_distance_from_camera));
    if (behind_camera || past_horizon) && !params.pitch_with_map {
        return None;
    }

    let scale = params.box_scale.max(0.0);
    let [bx1, by1, bx2, by2] = item.base_box_px;
    let mut occluded = projected.occluded;
    let boundaries = if params.pitch_with_map || params.rotate_with_map {
        let mut vec_east = Vec2::new(1.0, 0.0);
        let mut vec_south = Vec2::new(0.0, 1.0);
        if params.rotate_with_map && !params.pitch_with_map {
            let east = project_anchor(index, &projector, Vec2::new(anchor.x + 1.0, anchor.y), elevation);
            let dx = east.point.x - projected.point.x;
            let dy = east.point.y - projected.point.y;
            let angle = dy.atan2(dx);
            vec_east = Vec2::new(angle.cos(), angle.sin());
            vec_south = Vec2::new(-angle.sin(), angle.cos());
        } else if !params.rotate_with_map && params.pitch_with_map {
            let (east, south) = tile_skew_vectors(view);
            vec_east = east.as_vec2();
            vec_south = south.as_vec2();
        }

        let (base_point, mult) = if params.pitch_with_map {
            let tile_zoom_scale = 2.0f32.powf(view.zoom() as f32 - f32::from(tile.overscaled_id.canonical.z));
            let px_to_tile = EXTENT as f32 / (512.0 * tile_zoom_scale);
            let map_scale =
                projector.map_aligned_scale_at(&Point::new(f64::from(anchor.x), f64::from(anchor.y))) as f32;
            let distance_ratio = projected.signed_distance_from_camera / view.camera_to_center_distance() as f32;
            let persp = (0.5 + 0.5 * distance_ratio).clamp(0.0, 4.0);
            (anchor, scale * px_to_tile * map_scale * persp)
        } else {
            (projected.point, scale * projected.perspective_ratio)
        };

        let x_min = bx1 * mult;
        let x_max = bx2 * mult;
        let x_half = f32::midpoint(x_min, x_max);
        let y_min = by1 * mult;
        let y_max = by2 * mult;
        let y_half = f32::midpoint(y_min, y_max);

        let offsets = [
            (x_min, y_min),
            (x_half, y_min),
            (x_max, y_min),
            (x_max, y_half),
            (x_max, y_max),
            (x_half, y_max),
            (x_min, y_max),
            (x_min, y_half),
        ];

        let mut any_visible = !params.pitch_with_map;
        let mut bounds: CollisionBoundaries = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for (ox, oy) in offsets {
            let mut pt = base_point + vec_east * ox + vec_south * oy;
            if params.pitch_with_map {
                let p = project_anchor(index, &projector, pt, elevation);
                any_visible |= !p.occluded;
                pt = p.point;
            }
            bounds[0] = bounds[0].min(pt.x);
            bounds[1] = bounds[1].min(pt.y);
            bounds[2] = bounds[2].max(pt.x);
            bounds[3] = bounds[3].max(pt.y);
        }
        if params.pitch_with_map {
            occluded = !any_visible;
        }
        bounds
    } else {
        let mult = scale * projected.perspective_ratio;
        [
            projected.point.x + bx1 * mult,
            projected.point.y + by1 * mult,
            projected.point.x + bx2 * mult,
            projected.point.y + by2 * mult,
        ]
    };

    let bounds = Aabb::new(Vec2::new(boundaries[0], boundaries[1]), Vec2::new(boundaries[2], boundaries[3]));
    Some(EvaluatedBox {
        shape: Shape::Box(bounds),
        bounds,
        occluded,
        perspective_ratio: projected.perspective_ratio,
        stands_at: (Point::new(f64::from(anchor.x), f64::from(anchor.y)), f64::from(elevation)),
    })
}

#[derive(Clone, Copy)]
struct ItemRef<'a> {
    item_index: usize,
    sort_index: usize,
    item: &'a DynamicCollisionItem,
}

fn try_place_item(
    cx: &mut PlaceCx<'_>,
    run: &mut PlacementRun,
    placed_bucket: &PlacedDynamicBucket,
    group: CollisionGroup,
    item_ref: ItemRef<'_>,
    evaluated: Option<EvaluatedBox>,
) {
    let ItemRef { item_index, sort_index, item } = item_ref;
    let wrap = placed_bucket.data.tile.id.wrap;
    let cross_id = (placed_bucket.layer_hash, wrap, item.cross_tile_key);
    let key = item_key(placed_bucket.layer_hash, wrap, placed_bucket.instance_id, item_index, item.cross_tile_key);
    let params = &placed_bucket.params;

    // Cross-tile dedup: if another tile or earlier item in the same layer and world copy already placed this key, skip.
    if item.cross_tile_key != 0 && run.cross_tile_winners.contains_key(&cross_id) {
        run.next.entry(key).or_insert(RunPlacement { placed: false, offscreen: false });
        return;
    }

    let Some(ev) = evaluated else {
        run.next.entry(key).or_insert(RunPlacement { placed: false, offscreen: false });
        return;
    };

    let can_place = !ev.occluded
        && ev.perspective_ratio >= PERSPECTIVE_RATIO_CUTOFF
        && cx.index.is_inside_grid(&ev.bounds)
        && !cx.index.collides(&ev.shape, params.overlap, group);

    if let Some(tested) = cx.tested.as_deref_mut() {
        tested.push(TestedShape { shape: cx.index.to_viewport(ev.shape), placed: can_place });
    }

    if can_place {
        let record = placed_bucket.instance_id;
        cx.index.retain(record, || RetainedQueryData {
            bucket_instance_id: record,
            feature_index: placed_bucket.data.feature_index.clone(),
            tile_id: placed_bucket.data.tile.overscaled_id,
            source: placed_bucket.data.bucket.source,
            feature_sort_order: None,
        });
        let indexed = IndexedSubfeature {
            index: item.feature_index as usize,
            source_layer_name: Arc::clone(&placed_bucket.data.source_layer),
            bucket_leader_id: Arc::clone(&placed_bucket.data.leader_id),
            sort_index,
            bucket_instance_id: record,
            collision_group_id: 0,
            overlap_mode: params.overlap,
            stands_at: Some(ev.stands_at),
        };
        let insert_item = Item {
            feature: &indexed,
            record,
            overlap: params.overlap,
            ignore_placement: params.ignore_placement,
            stands_at: Some(ev.stands_at),
        };
        cx.index.insert(&[Some(ev.shape)], &insert_item, group);
        if item.cross_tile_key != 0 {
            run.cross_tile_winners.insert(cross_id, (placed_bucket.instance_id, item_index));
        }
        run.next.insert(key, RunPlacement { placed: true, offscreen: cx.index.is_offscreen(&ev.bounds) });
    } else {
        run.next.entry(key).or_insert(RunPlacement { placed: false, offscreen: false });
    }
}

fn sorted_item_indexes(items: &[DynamicCollisionItem]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let ka = items[a].sort_key;
        let kb = items[b].sort_key;
        match (ka.is_nan(), kb.is_nan()) {
            (true, true) => a.cmp(&b),
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => ka.total_cmp(&kb).then_with(|| a.cmp(&b)),
        }
    });
    order
}

fn fade_state(prev: DynamicPlacementState, increment: f32, placed: bool) -> DynamicPlacementState {
    let step = if prev.placed { increment } else { -increment };
    DynamicPlacementState { opacity: (prev.opacity + step).clamp(0.0, 1.0), placed }
}

fn is_settled(state: DynamicPlacementState) -> bool {
    state.opacity == if state.placed { 1.0 } else { 0.0 }
}

impl ErasedPlacement for DynamicPlacement {
    fn layer_type(&self) -> &'static str {
        self.layer_type
    }

    fn begin_frame(&mut self) {
        self.active = 0;
    }

    fn collect(
        &mut self,
        key: usize,
        layer: &dyn RenderLayer,
        tiles: Option<FrameSourceTiles<'_>>,
        source: Option<SourceKey>,
    ) -> bool {
        let base = layer.base();
        let Some(params) = base.evaluation.placement else {
            return false;
        };
        let Some(source) = source else {
            return false;
        };
        let Some(tiles) = tiles else {
            return false;
        };
        let layer_id = base.style.base().id.as_str();
        let source_layer: Arc<str> = Arc::from(base.style.base().source_layer.as_str());

        let entry = self.next_layer(key, &base.style, params);
        for &FoundTile { tile: tile_index, view } in tiles.found(base.found()) {
            let Some(ViewPlace::Laid(laid_index)) = view else {
                continue;
            };
            let Some(render_tile) = tiles.tile(tile_index) else {
                continue;
            };
            let Some(TileContent::Tile(Contents::Geometry(geom))) = tiles.content(tile_index) else {
                continue;
            };
            let Some(laid) = geom.result.layer_render_data.laid(laid_index) else {
                continue;
            };
            let Some(bucket) = laid.bucket.downcast_ref::<DynamicBucket>() else {
                continue;
            };
            if bucket.collision_items.is_empty() {
                continue;
            }
            if !bucket.bucket_leader_id.is_empty() && bucket.bucket_leader_id != layer_id {
                continue;
            }
            let leader_id: Arc<str> = if bucket.bucket_leader_id.is_empty() {
                Arc::from(layer_id)
            } else {
                Arc::from(bucket.bucket_leader_id.as_str())
            };
            let bucket_key = BucketKey {
                source,
                tile: *render_tile.overscaled_tile_id(),
                slot: render_tile.slot(),
                bucket: laid.bucket_index,
            };
            entry.buckets.push(BucketPlacementData {
                bucket: bucket_key,
                tile: PlacedTile::new(render_tile),
                feature_index: Some(Arc::clone(&geom.result.feature_index)),
                source_layer: Arc::clone(&source_layer),
                leader_id,
            });
        }
        !entry.buckets.is_empty()
    }

    fn prepare(&mut self, layers: &[PlacingLayer], cx: &mut PrepareCx<'_>) -> Prepared {
        for layer in &mut self.layers[self.active..] {
            layer.buckets.clear();
        }
        self.buckets.clear();
        let mut added = false;
        for placing in layers.iter().rev() {
            let Some(layer) = self.layers[..self.active].iter().find(|l| l.key == placing.key) else {
                continue;
            };
            for data in &layer.buckets {
                let Some(bucket) = cx.buckets.get_mut::<DynamicBucket>(&data.bucket) else {
                    continue;
                };
                if bucket.bucket_instance_id == 0 {
                    bucket.bucket_instance_id = next_bucket_instance_id();
                    added = true;
                }
                self.buckets.push(PlacedDynamicBucket {
                    layer: placing.position,
                    layer_hash: layer.layer_hash,
                    params: layer.params,
                    instance_id: bucket.bucket_instance_id,
                    data: data.clone(),
                });
            }
        }
        let changed = self.placed.as_ref() != Some(&self.buckets);
        Prepared { added, changed }
    }

    fn begin(&mut self, cx: &mut PlaceCx<'_>) {
        let current = std::mem::take(&mut self.current);
        self.run.prev = (cx.mode == MapMode::Continuous).then_some(current);
        self.run.next.clear();
        self.run.cross_tile_winners.clear();
        self.run.crossing_handled.clear();
    }

    fn place_crossing(&mut self, layers: &[PlacingLayer], cx: &mut PlaceCx<'_>) {
        if cx.mode != MapMode::Tile {
            return;
        }
        for placing in layers {
            let group = placing.group;
            let start = self.buckets.partition_point(|bucket| bucket.layer < placing.position);
            let end = self.buckets.partition_point(|bucket| bucket.layer <= placing.position);
            let mut crossing: Vec<(i32, usize, usize, usize, EvaluatedBox)> = Vec::new();
            for (b_offset, placed_bucket) in self.buckets[start..end].iter().enumerate() {
                if placed_bucket.data.tile.hold_for_fade {
                    continue;
                }
                let Some(bucket) = cx.buckets.get::<DynamicBucket>(&placed_bucket.data.bucket) else {
                    continue;
                };
                let tile_edges = project_tile_boundaries(cx.index, &placed_bucket.data.tile.matrix);
                let order = sorted_item_indexes(&bucket.collision_items);
                for (sort_index, &item_index) in order.iter().enumerate() {
                    let item = &bucket.collision_items[item_index];
                    let Some(ev) = evaluate_item_box(
                        cx.index,
                        cx.view,
                        cx.ground,
                        &placed_bucket.data.tile,
                        &placed_bucket.params,
                        item,
                    ) else {
                        continue;
                    };
                    let b = [ev.bounds.min.x, ev.bounds.min.y, ev.bounds.max.x, ev.bounds.max.y];
                    if let Some(min_len) = border_intersection_min_length(&b, &tile_edges) {
                        crossing.push((min_len, start + b_offset, item_index, sort_index, ev));
                    }
                }
            }
            sort::sort_by_key(&mut crossing, |&(min_len, b_idx, _, sort_idx, _)| (min_len, b_idx, sort_idx));
            for (_, b_idx, item_index, sort_index, ev) in crossing {
                let placed_bucket = &self.buckets[b_idx];
                let Some(bucket) = cx.buckets.get::<DynamicBucket>(&placed_bucket.data.bucket) else {
                    continue;
                };
                self.run.crossing_handled.insert((placed_bucket.instance_id, item_index));
                try_place_item(
                    cx,
                    &mut self.run,
                    placed_bucket,
                    group,
                    ItemRef { item_index, sort_index, item: &bucket.collision_items[item_index] },
                    Some(ev),
                );
            }
        }
    }

    fn place(&mut self, layer: &PlacingLayer, cx: &mut PlaceCx<'_>) {
        let start = self.buckets.partition_point(|bucket| bucket.layer < layer.position);
        let end = self.buckets.partition_point(|bucket| bucket.layer <= layer.position);
        for b_idx in start..end {
            let placed_bucket = &self.buckets[b_idx];
            let Some(bucket) = cx.buckets.get::<DynamicBucket>(&placed_bucket.data.bucket) else {
                continue;
            };
            if placed_bucket.data.tile.hold_for_fade {
                // Tiles held for fade-out must not insert collision shapes or
                // claim cross-tile keys ahead of their replacement tiles.
                let wrap = placed_bucket.data.tile.id.wrap;
                for (item_index, item) in bucket.collision_items.iter().enumerate() {
                    let key = item_key(
                        placed_bucket.layer_hash,
                        wrap,
                        placed_bucket.instance_id,
                        item_index,
                        item.cross_tile_key,
                    );
                    self.run.next.entry(key).or_insert(RunPlacement { placed: false, offscreen: false });
                }
                continue;
            }
            let order = sorted_item_indexes(&bucket.collision_items);
            for (sort_index, &item_index) in order.iter().enumerate() {
                if self.run.crossing_handled.contains(&(placed_bucket.instance_id, item_index)) {
                    continue;
                }
                let item = &bucket.collision_items[item_index];
                let ev = evaluate_item_box(
                    cx.index,
                    cx.view,
                    cx.ground,
                    &placed_bucket.data.tile,
                    &placed_bucket.params,
                    item,
                );
                try_place_item(
                    cx,
                    &mut self.run,
                    placed_bucket,
                    layer.group,
                    ItemRef { item_index, sort_index, item },
                    ev,
                );
            }
        }
    }

    fn commit(&mut self, cx: &mut CommitCx<'_>) -> Placed {
        let prev_map = self.run.prev.take().unwrap_or_default();
        let next_run = std::mem::take(&mut self.run.next);
        let continuous = cx.mode == MapMode::Continuous;
        let mut next_current: HashMap<ItemKey, DynamicPlacementState> = HashMap::default();
        next_current.reserve(next_run.len());

        let mut changed = false;
        let mut settled = true;

        for (key, res) in next_run {
            let state = if !continuous {
                DynamicPlacementState { opacity: if res.placed { 1.0 } else { 0.0 }, placed: res.placed }
            } else if let Some(&prev) = prev_map.get(&key) {
                let next = fade_state(prev, cx.fade, res.placed);
                if prev.placed != next.placed {
                    changed = true;
                }
                next
            } else {
                let skip_fade = res.offscreen;
                let next = DynamicPlacementState {
                    opacity: if skip_fade && res.placed { 1.0 } else { 0.0 },
                    placed: res.placed,
                };
                if next.placed && !skip_fade {
                    changed = true;
                }
                next
            };
            if continuous {
                settled &= is_settled(state);
            }
            next_current.insert(key, state);
        }

        if continuous {
            for (key, prev) in prev_map {
                if next_current.contains_key(&key) {
                    continue;
                }
                let next = fade_state(prev, cx.fade, false);
                if prev.placed {
                    changed = true;
                }
                if next.opacity > 0.0 {
                    settled = false;
                    next_current.insert(key, next);
                }
            }
        }

        let prev_winners = std::mem::take(&mut self.cross_tile_winners);
        let mut next_winners = std::mem::take(&mut self.run.cross_tile_winners);
        if continuous {
            for (cross_key, prev_owner) in prev_winners {
                if next_winners.contains_key(&cross_key) {
                    continue;
                }
                let still_visible =
                    next_current.get(&ItemKey::CrossTile(cross_key)).is_some_and(|state| state.opacity > 0.0);
                if still_visible && self.buckets.iter().any(|bucket| bucket.instance_id == prev_owner.0) {
                    next_winners.insert(cross_key, prev_owner);
                }
            }
        }
        self.current = next_current;
        self.cross_tile_winners = next_winners;
        self.placed = Some(self.buckets.clone());
        Placed { changed, settled }
    }

    fn update(&mut self, cx: &mut UpdateCx<'_>) {
        for placed_bucket in &self.buckets {
            let Some(bucket) = cx.buckets.get_mut::<DynamicBucket>(&placed_bucket.data.bucket) else {
                continue;
            };
            let len = bucket.collision_items.len();
            let needs_init = bucket.placement_states.len() != len;
            if !cx.placed && !needs_init {
                continue;
            }
            let mut changed = needs_init;
            if needs_init {
                bucket.placement_states.resize(len, DynamicPlacementState::default());
            }
            let wrap = placed_bucket.data.tile.id.wrap;
            for (idx, item) in bucket.collision_items.iter().enumerate() {
                let won_cross_tile = item.cross_tile_key == 0
                    || self.cross_tile_winners.get(&(placed_bucket.layer_hash, wrap, item.cross_tile_key))
                        == Some(&(placed_bucket.instance_id, idx));
                let state = if won_cross_tile {
                    let key =
                        item_key(placed_bucket.layer_hash, wrap, placed_bucket.instance_id, idx, item.cross_tile_key);
                    self.current.get(&key).copied().unwrap_or_default()
                } else {
                    DynamicPlacementState::default()
                };
                if bucket.placement_states[idx] != state {
                    bucket.placement_states[idx] = state;
                    changed = true;
                }
            }
            if changed {
                bucket.placement_version += 1;
                if let Some(id) = cx.buckets.id(&placed_bucket.data.bucket) {
                    cx.changed.mark(id, BucketChanges { opacity: true, ..BucketChanges::default() });
                }
            }
        }
    }

    fn forget_buckets(&mut self) {
        self.placed = None;
    }

    fn forget_placement(&mut self) {
        self.current.clear();
        self.cross_tile_winners.clear();
        self.placed = None;
    }
}

#[cfg(test)]
mod tests {
    use mln_style::size::Size;
    use mln_style::tile_id::CanonicalTileID;

    use super::*;
    use crate::camera::transform::Transform;
    use crate::camera::{CameraOptions, ConstrainMode};
    use crate::draw::identity::SimpleIdentity;
    use crate::layer::bucket::{ErasedBucket, Stored};
    use crate::placement::{ChangedBuckets, LaidBuckets, Overlap, PlacementBuckets};

    struct TestBuckets(HashMap<BucketKey, Stored<DynamicBucket>>);

    impl TestBuckets {
        fn state(&self, key: &BucketKey, idx: usize) -> DynamicPlacementState {
            self.0[key].bucket.placement_states[idx]
        }
    }

    impl LaidBuckets for TestBuckets {
        fn id(&self, _key: &BucketKey) -> Option<SimpleIdentity> {
            None
        }

        fn bucket(&self, key: &BucketKey) -> Option<&dyn ErasedBucket> {
            self.0.get(key).map(|b| {
                let erased: &dyn ErasedBucket = b;
                erased
            })
        }

        fn bucket_mut(&mut self, key: &BucketKey) -> Option<&mut dyn ErasedBucket> {
            self.0.get_mut(key).map(|b| {
                let erased: &mut dyn ErasedBucket = b;
                erased
            })
        }
    }

    fn make_view() -> View {
        let mut transform = Transform::new(ConstrainMode::HeightOnly);
        transform.resize(Size::new(256, 256)).unwrap();
        transform.jump_to(&CameraOptions::default());
        transform.view().clone()
    }

    fn placed_bucket(
        layer: usize,
        layer_hash: u64,
        instance_id: u32,
        tile_id: OverscaledTileID,
        hold_for_fade: bool,
        view: &View,
        params: DynamicPlacementParams,
    ) -> (BucketKey, PlacedDynamicBucket) {
        let unwrapped = tile_id.to_unwrapped();
        let proj_matrix = view.projection_matrix();
        let projection = view.projection_data_with(&unwrapped, &proj_matrix);
        let matrix = view.tile_matrix(&unwrapped);
        let key = BucketKey { source: SourceKey(1), tile: tile_id, slot: Some(instance_id as usize), bucket: 0 };
        let pb = PlacedDynamicBucket {
            layer,
            layer_hash,
            params,
            instance_id,
            data: BucketPlacementData {
                bucket: key,
                tile: PlacedTile { id: unwrapped, overscaled_id: tile_id, hold_for_fade, projection, matrix },
                feature_index: None,
                source_layer: Arc::from("pts"),
                leader_id: Arc::from("layer"),
            },
        };
        (key, pb)
    }

    fn center_item(cross_tile_key: u64) -> DynamicCollisionItem {
        DynamicCollisionItem {
            anchor: [4096.0, 4096.0],
            elevation: 0.0,
            base_box_px: [-10.0, -10.0, 10.0, 10.0],
            sort_key: 1.0,
            cross_tile_key,
            feature_index: 0,
        }
    }

    fn run_round(
        placement: &mut DynamicPlacement,
        buckets: &mut TestBuckets,
        view: &View,
        layers: &[PlacingLayer],
        mode: MapMode,
        fade: f32,
    ) -> Placed {
        let mut index = CollisionIndex::new(view, mode);
        {
            let mut place_cx =
                PlaceCx { index: &mut index, view, mode, ground: None, buckets, records: None, tested: None };
            placement.begin(&mut place_cx);
            for layer in layers {
                placement.place(layer, &mut place_cx);
            }
        }
        let placed = {
            let mut commit_cx = CommitCx { mode, fade, buckets: PlacementBuckets::new(buckets) };
            placement.commit(&mut commit_cx)
        };
        let mut changed = ChangedBuckets::default();
        let mut update_cx = UpdateCx {
            view,
            mode,
            placed: true,
            ground: None,
            index: &mut index,
            buckets: PlacementBuckets::new(buckets),
            changed: &mut changed,
        };
        placement.update(&mut update_cx);
        placed
    }

    #[test]
    fn hold_for_fade_tile_does_not_block_or_steal_cross_tile_key() {
        let view = make_view();
        let layer_hash = hash_layer_id("markers");
        let params = DynamicPlacementParams { overlap: Overlap::Never, ..Default::default() };

        // Held tile appears BEFORE the replacement tile in bucket order.
        let (held_key, held_pb) = placed_bucket(
            0,
            layer_hash,
            1,
            OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)),
            true,
            &view,
            params,
        );
        let (live_key, live_pb) = placed_bucket(
            0,
            layer_hash,
            2,
            OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)),
            false,
            &view,
            params,
        );

        let mut held_bucket = DynamicBucket::default();
        held_bucket.collision_items.push(center_item(77));
        let mut live_bucket = DynamicBucket::default();
        live_bucket.collision_items.push(center_item(77));

        let mut buckets = TestBuckets(HashMap::from_iter([
            (held_key, Stored::new(held_bucket)),
            (live_key, Stored::new(live_bucket)),
        ]));
        let mut placement = DynamicPlacement::new("test:markers");
        placement.buckets = vec![held_pb, live_pb];

        let layers = [PlacingLayer { key: 0, position: 0, group: CollisionGroup::ALL }];
        run_round(&mut placement, &mut buckets, &view, &layers, MapMode::Continuous, 1.0);

        assert!(
            !buckets.state(&held_key, 0).placed,
            "held tile must stay unplaced and not steal cross_tile_key or collision space"
        );
        assert!(
            buckets.state(&live_key, 0).placed,
            "replacement tile must place cleanly despite held tile appearing earlier"
        );
    }

    #[test]
    fn cross_tile_item_retains_owner_while_fading_out_and_hides_duplicates() {
        let view = make_view();
        let layer_hash = hash_layer_id("markers");
        let blocker_hash = hash_layer_id("blocker");
        let params = DynamicPlacementParams { overlap: Overlap::Never, ..Default::default() };

        // Two buckets share cross_tile_key 99; bucket 1 wins, bucket 2 is a duplicate.
        let (owner_key, owner_pb) = placed_bucket(
            1,
            layer_hash,
            10,
            OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)),
            false,
            &view,
            params,
        );
        let (dup_key, dup_pb) = placed_bucket(
            1,
            layer_hash,
            11,
            OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)),
            false,
            &view,
            params,
        );
        let (blocker_key, blocker_pb) = placed_bucket(
            0,
            blocker_hash,
            12,
            OverscaledTileID::new(0, 0, CanonicalTileID::new(0, 0, 0)),
            false,
            &view,
            params,
        );

        let mut owner_bucket = DynamicBucket::default();
        owner_bucket.collision_items.push(center_item(99));
        let mut dup_bucket = DynamicBucket::default();
        dup_bucket.collision_items.push(center_item(99));
        let mut blocker_bucket = DynamicBucket::default();
        blocker_bucket.collision_items.push(center_item(0));

        let mut buckets = TestBuckets(HashMap::from_iter([
            (owner_key, Stored::new(owner_bucket)),
            (dup_key, Stored::new(dup_bucket)),
            (blocker_key, Stored::new(blocker_bucket)),
        ]));
        let mut placement = DynamicPlacement::new("test:markers");

        // Round 1 & 2: markers alone, fade to full opacity (1.0) on owner, hidden on duplicate.
        placement.buckets = vec![owner_pb.clone(), dup_pb.clone()];
        let markers_only = [PlacingLayer { key: 1, position: 1, group: CollisionGroup::ALL }];
        run_round(&mut placement, &mut buckets, &view, &markers_only, MapMode::Continuous, 0.0);
        run_round(&mut placement, &mut buckets, &view, &markers_only, MapMode::Continuous, 1.0);
        assert_eq!(buckets.state(&owner_key, 0), DynamicPlacementState { opacity: 1.0, placed: true });
        assert_eq!(buckets.state(&dup_key, 0), DynamicPlacementState::default());

        // Round 3: blocker appears above markers and blocks the item; half a fade step later,
        // the original owner must retain opacity > 0 while fading out and the duplicate stays hidden.
        placement.buckets = vec![blocker_pb, owner_pb, dup_pb];
        let with_blocker = [
            PlacingLayer { key: 0, position: 0, group: CollisionGroup::ALL },
            PlacingLayer { key: 1, position: 1, group: CollisionGroup::ALL },
        ];
        run_round(&mut placement, &mut buckets, &view, &with_blocker, MapMode::Continuous, 0.25);
        let owner_fading = buckets.state(&owner_key, 0);
        assert!(!owner_fading.placed, "blocked cross-tile item must transition to unplaced");
        assert!(owner_fading.opacity > 0.0, "owner must preserve non-zero opacity while fading out");
        assert_eq!(
            buckets.state(&dup_key, 0),
            DynamicPlacementState::default(),
            "duplicate copy must stay hidden while owner fades out"
        );

        // Round 4: after full fade-out, both settle to opacity 0.
        run_round(&mut placement, &mut buckets, &view, &with_blocker, MapMode::Continuous, 1.0);
        assert_eq!(buckets.state(&owner_key, 0), DynamicPlacementState::default());
        assert_eq!(buckets.state(&dup_key, 0), DynamicPlacementState::default());
    }

    #[test]
    fn cross_tile_deduplication_is_scoped_to_world_copy() {
        // Wide viewport at zoom 0 shows multiple world copies (wrap 0 and wrap 1).
        let mut transform = Transform::new(ConstrainMode::HeightOnly);
        transform.resize(Size::new(1536, 512)).unwrap();
        transform.jump_to(&CameraOptions::default());
        let view = transform.view().clone();

        let layer_hash = hash_layer_id("markers");
        let params = DynamicPlacementParams { overlap: Overlap::Never, ..Default::default() };

        let make_wrapped = |instance_id: u32, wrap: i16| {
            let tile_id = OverscaledTileID::new(0, wrap, CanonicalTileID::new(0, 0, 0));
            placed_bucket(0, layer_hash, instance_id, tile_id, false, &view, params)
        };

        let (wrap0_a_key, wrap0_a_pb) = make_wrapped(20, 0);
        let (wrap0_b_key, wrap0_b_pb) = make_wrapped(21, 0);
        let (wrap1_key, wrap1_pb) = make_wrapped(22, 1);

        let mut wrap0_a = DynamicBucket::default();
        wrap0_a.collision_items.push(center_item(555));
        let mut wrap0_b = DynamicBucket::default();
        wrap0_b.collision_items.push(center_item(555));
        let mut wrap1 = DynamicBucket::default();
        wrap1.collision_items.push(center_item(555));

        let mut buckets = TestBuckets(HashMap::from_iter([
            (wrap0_a_key, Stored::new(wrap0_a)),
            (wrap0_b_key, Stored::new(wrap0_b)),
            (wrap1_key, Stored::new(wrap1)),
        ]));
        let mut placement = DynamicPlacement::new("test:markers");
        placement.buckets = vec![wrap0_a_pb, wrap0_b_pb, wrap1_pb];

        let layers = [PlacingLayer { key: 0, position: 0, group: CollisionGroup::ALL }];
        run_round(&mut placement, &mut buckets, &view, &layers, MapMode::Static, 1.0);

        assert!(buckets.state(&wrap0_a_key, 0).placed, "first tile in wrap 0 must place");
        assert!(!buckets.state(&wrap0_b_key, 0).placed, "duplicate tile in same wrap 0 must be deduplicated");
        assert!(
            buckets.state(&wrap1_key, 0).placed,
            "separate visible world copy (wrap 1) must not be suppressed by wrap 0's cross_tile_key"
        );
    }
}
