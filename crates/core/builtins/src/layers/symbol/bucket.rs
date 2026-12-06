// The bucket is built on a worker and then owned by its tile's contents on
// the render thread, where placement, cross-tile indexing and sorting
// change its `state` in the frame's update.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::Arc;

use glam::Vec2;
use mln_engine::layer::binders::{PaintBinders as _, PaintPropertyBinder};
use mln_engine::layer::{Bucket, EvaluatedLayer, GeometryVec, Upload};
use mln_style::collections::VecMap;
use mln_style::color::Color;
use mln_style::expression::EvaluationContext;
use mln_style::feature::{GeometryCoordinate, GeometryCoordinates, GeometryTileFeature};
use mln_style::layers::Symbol;
use mln_style::layers::symbol_layer::SymbolLayerPaintPropertyOverrides;
use mln_style::layers::symbol_layer_properties::{SymbolLayoutProperties, SymbolPaintProperties};
use mln_style::property::expression::PropertyExpression;
use mln_style::property::stage::PossiblyEvaluated;
use mln_style::property::value::PropertyValue;
use mln_style::range::Range;
use mln_style::tile_id::CanonicalTileID;
use mln_style::types::{AlignmentType, SymbolPlacementType, TextWritingModeType};
use mln_wire::payload::pod;

use crate::layers::segments::SegmentBase;
use crate::layers::symbol::instance::{SymbolInstance, SymbolInstancePools, WritingMode};
use crate::layers::symbol::placement::PositionsStamp;
use crate::layers::symbol::pool::PoolRange;
use crate::layers::symbol::quads::SymbolQuad;

mln_engine::paint_property_binders!(
    pub struct SymbolIconBinders for SymbolPaintProperties<PossiblyEvaluated> {
        icon_opacity: PaintPropertyBinder<f32> => ["opacity"],
        icon_color: PaintPropertyBinder<Color> => ["fill_color"],
        icon_halo_color: PaintPropertyBinder<Color> => ["halo_color"],
        icon_halo_width: PaintPropertyBinder<f32> => ["halo_width"],
        icon_halo_blur: PaintPropertyBinder<f32> => ["halo_blur"],
    }
);

mln_engine::paint_property_binders!(
    pub struct SymbolTextBinders for SymbolPaintProperties<PossiblyEvaluated> {
        text_opacity: PaintPropertyBinder<f32> => ["opacity"],
        text_color: PaintPropertyBinder<Color> => ["fill_color"],
        text_halo_color: PaintPropertyBinder<Color> => ["halo_color"],
        text_halo_width: PaintPropertyBinder<f32> => ["halo_width"],
        text_halo_blur: PaintPropertyBinder<f32> => ["halo_blur"],
    }
);

/// The layout attributes of a symbol quad's vertex, and the quad's atlas
/// origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(crate) struct SymbolLayoutVertex {
    pub(crate) a1: [i16; 4],
    pub(crate) a2: [u16; 4],
    pub(crate) a3: [i16; 4],
    /// The top-left of the quad's atlas rectangle, the same on all four of its
    /// vertices. The shaders interpolate the texture coordinate relative to it
    /// and add it back per fragment, as interpolating the absolute coordinate
    /// rounds differently at different atlas positions, and which tile reserves
    /// an image first, and so its position, varies from run to run.
    pub(crate) a4: [u16; 2],
    /// The symbol's `symbol-height-offset`, in meters.
    pub(crate) a5: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(crate) struct SymbolDynamicLayoutVertex {
    /// Where the glyph draws, its angle, and, for a label along a line
    /// pitched with the map, the height above sea level, in meters, that
    /// the shaders raise the glyph to.
    pub(crate) a1: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(crate) struct SymbolOpacityVertex {
    pub(crate) a1: [f32; 1],
}

/// A corner of a quad: its offset from the anchor, its texture coordinate
/// and its pixel offset.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuadCorner {
    pub(crate) offset: Vec2,
    pub(crate) tex: [u16; 2],
    pub(crate) pixel_offset: Vec2,
}

pub(crate) const MAX_GLYPH_ICON_SIZE: u16 = 255;
pub(crate) const SIZE_PACK_FACTOR: u16 = 128;
pub(crate) const MAX_PACKED_SIZE: u16 = MAX_GLYPH_ICON_SIZE * SIZE_PACK_FACTOR;

#[derive(Clone, Copy, Debug, PartialEq, mln_wire::Wire)]
pub(crate) struct SortKeyRange {
    pub(crate) sort_key: f32,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// What a symbol's size depends on.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub(crate) enum SizeKind {
    /// Neither the zoom nor the feature.
    #[default]
    Constant,
    /// The zoom: a camera expression.
    Camera,
    /// The feature: a source function.
    Source,
    /// Both: a composite function.
    Composite,
}

impl SizeKind {
    pub(crate) fn is_zoom_constant(self) -> bool {
        matches!(self, SizeKind::Constant | SizeKind::Source)
    }

    pub(crate) fn is_feature_constant(self) -> bool {
        matches!(self, SizeKind::Constant | SizeKind::Camera)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ZoomEvaluatedSize {
    pub(crate) kind: SizeKind,
    pub(crate) size_t: f32,
    pub(crate) size: f32,
    pub(crate) layout_size: f32,
}

/// Evaluates a symbol's `text-size` or `icon-size`: a constant, a source
/// function or a composite function.
#[derive(Clone, Debug, mln_wire::Wire)]
pub(crate) enum SymbolSizeBinder {
    Constant {
        layout_size: f32,
        covering_ranges: Option<(Range<f64>, Range<f32>)>,
        expression: Option<PropertyExpression<f32>>,
        default_value: f32,
        canonical: Option<CanonicalTileID>,
    },
    SourceFunction {
        expression: PropertyExpression<f32>,
        default_value: f32,
    },
    CompositeFunction {
        expression: PropertyExpression<f32>,
        default_value: f32,
        layout_zoom: f64,
        covering_zoom_stops: Range<f64>,
    },
}

impl SymbolSizeBinder {
    #[must_use]
    pub(crate) fn create(
        tile_zoom: f64,
        canonical: CanonicalTileID,
        size_property: &PropertyValue<f32>,
        default_value: f32,
    ) -> Self {
        let expression = match size_property {
            PropertyValue::Undefined => {
                return SymbolSizeBinder::Constant {
                    layout_size: default_value,
                    covering_ranges: None,
                    expression: None,
                    default_value,
                    canonical: None,
                };
            }
            PropertyValue::Constant(layout_size) => {
                return SymbolSizeBinder::Constant {
                    layout_size: *layout_size,
                    covering_ranges: None,
                    expression: None,
                    default_value,
                    canonical: None,
                };
            }
            PropertyValue::Expression(expression) => expression.clone(),
        };
        if expression.is_feature_constant() {
            let layout_size = expression.evaluate(
                &EvaluationContext::new(tile_zoom + 1.0).with_canonical_tile_id(Some(&canonical)),
                default_value,
            );
            // A feature-constant expression without a zoom dependency (e.g.
            // one that only depends on the global state) has no zoom curve.
            let covering_ranges = if expression.is_zoom_constant() {
                None
            } else {
                let zoom_levels = expression.covering_stops(tile_zoom, tile_zoom + 1.0);
                Some((
                    zoom_levels,
                    Range {
                        min: expression.evaluate(
                            &EvaluationContext::new(zoom_levels.min).with_canonical_tile_id(Some(&canonical)),
                            default_value,
                        ),
                        max: expression.evaluate(
                            &EvaluationContext::new(zoom_levels.max).with_canonical_tile_id(Some(&canonical)),
                            default_value,
                        ),
                    },
                ))
            };
            SymbolSizeBinder::Constant {
                layout_size,
                covering_ranges,
                expression: Some(expression),
                default_value,
                canonical: Some(canonical),
            }
        } else if expression.is_zoom_constant() {
            SymbolSizeBinder::SourceFunction { expression, default_value }
        } else {
            let covering_zoom_stops = expression.covering_stops(tile_zoom, tile_zoom + 1.0);
            SymbolSizeBinder::CompositeFunction {
                expression,
                default_value,
                layout_zoom: tile_zoom + 1.0,
                covering_zoom_stops,
            }
        }
    }

    pub(crate) fn vertex_size_data(
        &self,
        feature: &dyn GeometryTileFeature,
        canonical: &CanonicalTileID,
    ) -> Range<f32> {
        match self {
            SymbolSizeBinder::Constant { .. } => Range { min: 0.0, max: 0.0 },
            SymbolSizeBinder::SourceFunction { expression, default_value } => {
                let size = expression.evaluate(
                    &EvaluationContext::from_feature(Some(feature)).with_canonical_tile_id(Some(canonical)),
                    *default_value,
                );
                Range { min: size, max: size }
            }
            SymbolSizeBinder::CompositeFunction { expression, default_value, covering_zoom_stops, .. } => Range {
                min: expression.evaluate(
                    &EvaluationContext::with_zoom_feature(covering_zoom_stops.min, Some(feature))
                        .with_canonical_tile_id(Some(canonical)),
                    *default_value,
                ),
                max: expression.evaluate(
                    &EvaluationContext::with_zoom_feature(covering_zoom_stops.max, Some(feature))
                        .with_canonical_tile_id(Some(canonical)),
                    *default_value,
                ),
            },
        }
    }

    #[must_use]
    pub(crate) fn evaluate_for_zoom(&self, current_zoom: f64) -> ZoomEvaluatedSize {
        let unused = 0.0_f32;
        match self {
            SymbolSizeBinder::Constant { layout_size, covering_ranges, expression, default_value, canonical } => {
                let mut size = *layout_size;
                let kind = if covering_ranges.is_some() || expression.is_some() {
                    SizeKind::Camera
                } else {
                    SizeKind::Constant
                };
                if let (Some((zoom_levels, size_levels)), Some(expression)) = (covering_ranges, expression) {
                    // Even though we could get the exact value of the camera
                    // function at the current zoom, we intentionally do not:
                    // instead, we interpolate between the camera function
                    // values at a pair of zoom stops covering [tile zoom,
                    // tile zoom + 1] in order to be consistent with this
                    // restriction on composite functions.
                    let t = mln_style::math::clamp_f32(
                        expression.interpolation_factor(*zoom_levels, current_zoom),
                        0.0,
                        1.0,
                    );
                    size = size_levels.min + t * (size_levels.max - size_levels.min);
                } else if let Some(expression) = expression {
                    size = expression.evaluate(
                        &EvaluationContext::new(current_zoom).with_canonical_tile_id(canonical.as_ref()),
                        *default_value,
                    );
                }
                ZoomEvaluatedSize { kind, size_t: unused, size, layout_size: *layout_size }
            }
            SymbolSizeBinder::SourceFunction { .. } => {
                ZoomEvaluatedSize { kind: SizeKind::Source, size_t: unused, size: unused, layout_size: unused }
            }
            SymbolSizeBinder::CompositeFunction { expression, covering_zoom_stops, .. } => {
                let size_interpolation_t = mln_style::math::clamp_f32(
                    expression.interpolation_factor(*covering_zoom_stops, current_zoom),
                    0.0,
                    1.0,
                );
                ZoomEvaluatedSize {
                    kind: SizeKind::Composite,
                    size_t: size_interpolation_t,
                    size: unused,
                    layout_size: unused,
                }
            }
        }
    }
}

/// A run of a buffer's quads that shows together: the glyphs of a symbol's
/// text at one justification or orientation, or its icon.
#[derive(Clone, Debug, mln_wire::Wire)]
pub(crate) struct PlacedSymbol {
    pub(crate) anchor_point: Vec2,
    pub(crate) segment: usize,
    pub(crate) lower_size: f32,
    pub(crate) upper_size: f32,
    pub(crate) line_offset: [f32; 2],
    pub(crate) writing_modes: WritingMode,
    /// The line the symbol is placed along, in its buffer's `pools.lines`.
    pub(crate) line: PoolRange,
    /// The distance along `line` from the anchor to each vertex, in its
    /// buffer's `pools.tile_distances`. Empty for icons.
    pub(crate) tile_distances: PoolRange,
    /// The x offset of each glyph, or of the icon, in its buffer's
    /// `pools.glyph_offsets`. There are four vertices for each.
    pub(crate) glyph_offsets: PoolRange,
    /// The index of the run's first vertex.
    pub(crate) start_index: usize,
    pub(crate) angle: f32,
    /// The symbol's `symbol-height-offset`, in meters above the ground.
    pub(crate) height_offset: f32,
    /// Faded out or a duplicate, as the last opacity update found it.
    pub(crate) hidden: bool,
}

#[derive(Clone, Debug, Default, mln_wire::Wire)]
pub(crate) struct Buffer {
    pub(crate) attribute_data: GeometryVec<SymbolLayoutVertex>,
    #[wire(with = "pod")]
    pub(crate) dynamic_attribute_data: Vec<SymbolDynamicLayoutVertex>,
    /// Positions for each layer that shares the bucket at another
    /// translation than its leader's. A layer keeps them for the bucket's
    /// life: draws moved back to the shared positions would keep bindings
    /// to these. Placement makes them once the bucket is on the
    /// map side, so they don't cross with it from a worker.
    #[wire(skip)]
    pub(crate) layer_dynamic_attribute_data: BTreeMap<String, Vec<SymbolDynamicLayoutVertex>>,
    #[wire(with = "pod")]
    pub(crate) opacity_attribute_data: Vec<SymbolOpacityVertex>,
    /// The height above sea level, in meters, of each vertex's symbol, where
    /// the placement's symbols stand on the ground over terrain: the ground
    /// under the symbol's anchor and its `symbol-height-offset`. Empty
    /// otherwise, where the layout vertices' offsets are the heights.
    #[wire(skip)]
    pub(crate) elevation_attribute_data: Vec<f32>,
    /// Whether every placed symbol in this buffer was hidden on the last
    /// opacity update. Lets moving frames skip redundant line-label
    /// reprojection and dynamic buffer uploads when nothing is visible.
    #[wire(skip)]
    pub(crate) all_hidden: bool,
    /// The triangles of the quads, but those of icons that rotate with the
    /// map.
    pub(crate) triangles: Triangles,
    /// The triangles of the icons that rotate with the map, which draw apart
    /// from the others, with their own alignment. Empty for text.
    pub(crate) map_triangles: Triangles,
    pub(crate) placed_symbols: Vec<PlacedSymbol>,
    pub(crate) pools: PlacedSymbolPools,
}

/// Triangles over a buffer's vertices, and the segments that draw them.
#[derive(Clone, Debug, Default, mln_wire::Wire)]
pub(crate) struct Triangles {
    /// Three indices per triangle.
    #[wire(with = "pod")]
    pub(crate) indexes: Vec<u16>,
    pub(crate) segments: Vec<SegmentBase>,
}

/// The geometry of a buffer's placed symbols, which they hold ranges of.
#[derive(Clone, Debug, Default, mln_wire::Wire)]
pub(crate) struct PlacedSymbolPools {
    pub(crate) lines: GeometryCoordinates,
    #[wire(with = "pod")]
    pub(crate) tile_distances: Vec<f32>,
    #[wire(with = "pod")]
    pub(crate) glyph_offsets: Vec<f32>,
}

impl PlacedSymbolPools {
    pub(crate) fn line(&self, symbol: &PlacedSymbol) -> &[GeometryCoordinate] {
        symbol.line.of(&self.lines)
    }

    pub(crate) fn tile_distances(&self, symbol: &PlacedSymbol) -> &[f32] {
        symbol.tile_distances.of(&self.tile_distances)
    }

    pub(crate) fn glyph_offsets(&self, symbol: &PlacedSymbol) -> &[f32] {
        symbol.glyph_offsets.of(&self.glyph_offsets)
    }
}

impl Buffer {
    /// The positions `layer_id` draws: its own when it has them, the
    /// leader's otherwise.
    pub(crate) fn dynamic_attribute_data_for(&self, layer_id: &str) -> &Vec<SymbolDynamicLayoutVertex> {
        self.layer_dynamic_attribute_data.get(layer_id).unwrap_or(&self.dynamic_attribute_data)
    }

    /// The positions placement lays out, the leader's or, with a layer ID,
    /// that layer's (made on first use), with the placed symbols they are
    /// for and their pools.
    pub(crate) fn positions_and_symbols(
        &mut self,
        layer_id: Option<&str>,
    ) -> (&mut Vec<SymbolDynamicLayoutVertex>, &[PlacedSymbol], &PlacedSymbolPools) {
        let positions = match layer_id {
            None => &mut self.dynamic_attribute_data,
            Some(layer_id) => self.layer_dynamic_attribute_data.entry(layer_id.to_owned()).or_default(),
        };
        (positions, &self.placed_symbols, &self.pools)
    }

    /// Whether any of the `count` opacity vertices from `offset` can draw. A
    /// range that placement hasn't filled yet counts as visible.
    pub(crate) fn has_visible_vertices(&self, offset: usize, count: usize) -> bool {
        let Some(range) = offset.checked_add(count).and_then(|end| self.opacity_attribute_data.get(offset..end)) else {
            return true;
        };
        // Zero is an unplaced symbol at zero opacity. A placed symbol whose
        // fade-in starts at zero, and one still fading out, are not zero.
        range.iter().any(|vertex| vertex.a1[0] != 0.0)
    }

    /// Whether the draw of `segment` of the triangles of icons that rotate
    /// with the map or not (`map_aligned`), one segment or `None` for all of
    /// them, has any vertex that can draw.
    pub(crate) fn segment_has_visible_vertices(&self, map_aligned: bool, segment: Option<usize>) -> bool {
        let segments = &self.triangles(map_aligned).segments;
        let visible = |segment: &SegmentBase| self.has_visible_vertices(segment.vertex_offset, segment.vertex_length);
        match segment {
            Some(i) => segments.get(i).is_none_or(visible),
            None => segments.iter().any(visible),
        }
    }

    /// The triangles of the icons that rotate with the map, or of the rest
    /// of the quads.
    pub(crate) fn triangles(&self, map_aligned: bool) -> &Triangles {
        if map_aligned { &self.map_triangles } else { &self.triangles }
    }

    /// Whether the buffer has icons that turn with the map and icons that
    /// don't, which draw segment by segment in the features' order.
    pub(crate) fn mixes_alignments(&self) -> bool {
        !self.triangles.segments.is_empty() && !self.map_triangles.segments.is_empty()
    }

    /// Whether the buffer draws any triangles.
    pub(crate) fn has_triangles(&self) -> bool {
        !self.triangles.segments.is_empty() || !self.map_triangles.segments.is_empty()
    }
}

/// The paint property binders of one layer.
#[derive(Clone, Debug, mln_wire::Wire)]
pub(crate) struct PaintProperties {
    pub(crate) icon_binders: SymbolIconBinders,
    pub(crate) text_binders: SymbolTextBinders,
}

/// The state of a `SymbolBucket` that placement, cross-tile indexing and
/// sorting change on the render thread.
#[derive(Clone, Debug, Default, mln_wire::Wire)]
pub(crate) struct SymbolBucketState {
    pub(crate) sorted_angle: f32,
    // Set and used by placement.
    pub(crate) just_reloaded: bool,
    pub(crate) has_variable_placement: bool,
    pub(crate) has_uninitialized_symbols: bool,
    /// Counts the times the cross-tile index changed the ids of the
    /// bucket's symbols, which placement keys its symbols by.
    pub(crate) cross_tile_ids_revision: u32,
    /// The tile-unit translations the leader's dynamic positions carry,
    /// which layers sharing the bucket compare.
    pub(crate) dynamic_text_translation: Vec2,
    pub(crate) dynamic_icon_translation: Vec2,
    /// What placement laid the leader's dynamic positions out from, and
    /// each layer's own; `None` until it lays them out.
    #[wire(skip)]
    pub(crate) positions_stamp: Option<PositionsStamp>,
    #[wire(skip)]
    pub(crate) layer_positions_stamps: BTreeMap<String, PositionsStamp>,

    pub(crate) symbol_instances: Vec<SymbolInstance>,
    pub(crate) symbol_instance_pools: SymbolInstancePools,

    pub(crate) text: Buffer,
    pub(crate) icon: Buffer,
    pub(crate) sdf_icon: Buffer,

    pub(crate) feature_sort_order: Option<Arc<Vec<usize>>>,
}

impl SymbolBucketState {
    pub(crate) fn has_layer_dynamic_attribute_data(&self, layer_id: &str) -> bool {
        self.text.layer_dynamic_attribute_data.contains_key(layer_id)
            || self.icon.layer_dynamic_attribute_data.contains_key(layer_id)
            || self.sdf_icon.layer_dynamic_attribute_data.contains_key(layer_id)
    }
}

/// The style of a bucket's symbol layers at its tile's zoom.
pub(crate) struct SymbolBucketStyle<'a> {
    pub(crate) layout: Arc<SymbolLayoutProperties<PossiblyEvaluated>>,
    pub(crate) paint_properties: &'a VecMap<String, Arc<EvaluatedLayer<Symbol>>>,
    pub(crate) text_size: &'a PropertyValue<f32>,
    pub(crate) icon_size: &'a PropertyValue<f32>,
    pub(crate) zoom: f32,
    pub(crate) canonical: CanonicalTileID,
    pub(crate) tile_pixel_ratio: f32,
    pub(crate) leader_id: Arc<str>,
}

/// What layout found of a bucket's symbols that drawing and placement read.
#[derive(Clone, Debug, Default)]
pub(crate) struct SymbolLayoutFlags {
    pub(crate) icons_need_linear: bool,
    pub(crate) sort_features_by_y: bool,
    pub(crate) icons_in_text: bool,
    pub(crate) allow_vertical_placement: bool,
    pub(crate) placement_modes: Vec<TextWritingModeType>,
}

#[derive(Clone, mln_wire::Wire)]
pub(crate) struct SymbolBucket {
    pub(crate) layout: Arc<SymbolLayoutProperties<PossiblyEvaluated>>,
    pub(crate) bucket_leader_id: Arc<str>,

    // Flags
    pub(crate) icons_need_linear: bool,
    pub(crate) sort_features_by_y: bool,
    pub(crate) icons_in_text: bool,

    pub(crate) sort_key_ranges: Vec<SortKeyRange>,

    pub(crate) paint_properties: VecMap<String, PaintProperties>,

    pub(crate) text_size_binder: SymbolSizeBinder,
    pub(crate) icon_size_binder: SymbolSizeBinder,

    pub(crate) tile_pixel_ratio: f32,
    /// The highest `symbol-height-offset` of the bucket's symbols, in meters.
    pub(crate) max_height_offset: f32,
    /// The id by which the cross-tile index and placement tell symbol
    /// buckets apart, which the index gives the bucket the first time it
    /// indexes it; 0 until then.
    #[wire(skip)]
    pub(crate) bucket_instance_id: u32,
    pub(crate) allow_vertical_placement: bool,
    pub(crate) placement_modes: Vec<TextWritingModeType>,

    /// What placement, cross-tile indexing and sorting change.
    pub(crate) state: SymbolBucketState,
}

impl std::fmt::Debug for SymbolBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SymbolBucket").field("bucket_leader_id", &self.bucket_leader_id).finish_non_exhaustive()
    }
}

impl SymbolBucket {
    #[must_use]
    pub(crate) fn new(
        style: SymbolBucketStyle<'_>,
        flags: SymbolLayoutFlags,
        symbol_instances: Vec<SymbolInstance>,
        symbol_instance_pools: SymbolInstancePools,
        sort_key_ranges: Vec<SortKeyRange>,
    ) -> Self {
        let SymbolBucketStyle {
            layout,
            paint_properties,
            text_size,
            icon_size,
            zoom,
            canonical,
            tile_pixel_ratio,
            leader_id,
        } = style;
        let icon_size_data_driven_or_zoom =
            icon_size.as_expression().is_some_and(|e| !e.is_feature_constant() || !e.is_zoom_constant());
        let mut binders = VecMap::new();
        for (id, properties) in paint_properties {
            let evaluated = &properties.paint;
            binders.entry(id.clone()).or_insert_with(|| PaintProperties {
                icon_binders: SymbolIconBinders::new(evaluated, zoom),
                text_binders: SymbolTextBinders::new(evaluated, zoom),
            });
        }
        let max_height_offset = max_height_offset(&symbol_instances);
        SymbolBucket {
            layout,
            bucket_leader_id: leader_id,
            icons_need_linear: flags.icons_need_linear || icon_size_data_driven_or_zoom,
            sort_features_by_y: flags.sort_features_by_y,
            icons_in_text: flags.icons_in_text,
            sort_key_ranges,
            paint_properties: binders,
            text_size_binder: SymbolSizeBinder::create(
                f64::from(zoom),
                canonical,
                text_size,
                SymbolLayoutProperties::default_text_size(),
            ),
            icon_size_binder: SymbolSizeBinder::create(
                f64::from(zoom),
                canonical,
                icon_size,
                SymbolLayoutProperties::default_icon_size(),
            ),
            tile_pixel_ratio,
            max_height_offset,
            bucket_instance_id: 0,
            allow_vertical_placement: flags.allow_vertical_placement,
            placement_modes: flags.placement_modes,
            state: SymbolBucketState {
                sorted_angle: f32::MAX,
                symbol_instances,
                symbol_instance_pools,
                ..Default::default()
            },
        }
    }

    /// Whether the bucket has any text or icons to draw.
    #[must_use]
    pub(crate) fn has_data(&self) -> bool {
        self.has_text_data() || self.has_icon_data() || self.has_sdf_icon_data()
    }

    pub(crate) fn has_text_data(&self) -> bool {
        self.state.text.has_triangles()
    }
    pub(crate) fn has_icon_data(&self) -> bool {
        self.state.icon.has_triangles()
    }
    pub(crate) fn has_sdf_icon_data(&self) -> bool {
        self.state.sdf_icon.has_triangles()
    }

    pub(crate) fn has_format_section_overrides(&self) -> bool {
        SymbolLayerPaintPropertyOverrides::has_overrides(&self.layout.text_field)
    }

    pub(crate) fn has_variable_text_anchors(&self) -> bool {
        // A value that differs by feature may have offsets for some.
        let has_text_variable_anchor_offset =
            self.layout.text_variable_anchor_offset.constant().is_none_or(|offsets| !offsets.is_empty());
        has_text_variable_anchor_offset || !self.layout.text_variable_anchor.uniform().is_empty()
    }

    /// Sorts the symbols by their position along the screen's y axis at
    /// the map's bearing `angle`, where the layout asks for that, and
    /// returns whether that changed the order of the triangles.
    pub(crate) fn sort_features(&mut self, angle: f32) -> bool {
        if !self.sort_features_by_y {
            return false;
        }
        debug_assert!(angle != f32::MAX);

        let state = &mut self.state;
        if state.sorted_angle == angle {
            return false;
        }

        state.sorted_angle = angle;

        // The current approach to sorting doesn't sort across text and icon
        // segments so don't try. Sorting within segments separately seemed
        // not to be worth the complexity. Icons of both alignments draw in
        // segments that keep the features' order, which sorting would have
        // to regroup, so they keep it.
        let buffers = [&state.text, &state.icon, &state.sdf_icon];
        if buffers.iter().any(|buffer| {
            !buffer.mixes_alignments()
                && (buffer.triangles.segments.len() > 1 || buffer.map_triangles.segments.len() > 1)
        }) {
            return false;
        }
        let sorts_icons = !state.icon.mixes_alignments();
        let sorts_sdf_icons = !state.sdf_icon.mixes_alignments();

        state.text.triangles.indexes.clear();
        for buffer in [sorts_icons.then_some(&mut state.icon), sorts_sdf_icons.then_some(&mut state.sdf_icon)]
            .into_iter()
            .flatten()
        {
            buffer.triangles.indexes.clear();
            buffer.map_triangles.indexes.clear();
        }

        let mut symbols_sort_order = Vec::with_capacity(state.symbol_instances.len());

        // If the symbols are allowed to overlap sort them by their vertical
        // screen position. The index array buffer is rewritten to reference
        // the (unchanged) vertices in the sorted order.
        for index in symbols_by_viewport_y(&state.symbol_instances, angle) {
            let symbol = &state.symbol_instances[index];
            symbols_sort_order.push(symbol.data_feature_index);
            if let Some(text) = &symbol.text {
                for (run, _) in text.runs.all() {
                    add_placed_symbol(&mut state.text.triangles.indexes, &state.text.placed_symbols[run]);
                }
            }
            if let Some(icon) = symbol.icon.as_ref().filter(|icon| if icon.sdf { sorts_sdf_icons } else { sorts_icons })
            {
                let buffer = if icon.sdf { &mut state.sdf_icon } else { &mut state.icon };
                for (run, _) in icon.runs() {
                    let triangles =
                        if icon.rotate_with_map { &mut buffer.map_triangles } else { &mut buffer.triangles };
                    add_placed_symbol(&mut triangles.indexes, &buffer.placed_symbols[run]);
                }
            }
        }

        state.feature_sort_order = Some(Arc::new(symbols_sort_order));
        true
    }

    /// The indices into `symbol_instances` of a sort key range, or all
    /// `count` of them if `range` is `None` or invalid.
    #[expect(clippy::unused_self, reason = "the bucket's view of its sort key ranges")]
    pub(crate) fn symbols_in(&self, range: Option<&SortKeyRange>, count: usize) -> std::ops::Range<usize> {
        match range {
            Some(range) if range.start < range.end && range.end <= count => range.start..range.end,
            _ => 0..count,
        }
    }

    /// The layout vertex of `corner` of `quad`, of a symbol at `anchor`
    /// whose size is `size`, `height_offset` meters up.
    #[must_use]
    pub(crate) fn layout_vertex(
        anchor: Vec2,
        quad: &SymbolQuad,
        corner: QuadCorner,
        size: Range<f32>,
        height_offset: f32,
    ) -> SymbolLayoutVertex {
        let pack = |size: f32| MAX_PACKED_SIZE.min((size * f32::from(SIZE_PACK_FACTOR)) as u16);
        let QuadCorner { offset, tex, pixel_offset } = corner;
        SymbolLayoutVertex {
            // The position and the offset share an attribute, as some
            // devices take only eight.
            a1: [
                anchor.x as i16,
                anchor.y as i16,
                // In 1/32 pixels.
                (offset.x * 32.0).round() as i16,
                ((offset.y + quad.glyph_offset.y) * 32.0).round() as i16,
            ],
            a2: [tex[0], tex[1], (pack(size.min) << 1).wrapping_add(u16::from(quad.is_sdf)), pack(size.max)],
            a3: [
                (pixel_offset.x * 16.0) as i16,
                (pixel_offset.y * 16.0) as i16,
                (quad.min_font_scale.x * 256.0) as i16,
                (quad.min_font_scale.y * 256.0) as i16,
            ],
            a4: [quad.tex.x, quad.tex.y],
            a5: height_offset,
        }
    }

    #[must_use]
    pub(crate) fn dynamic_layout_attributes(
        anchor_point: Vec2,
        label_angle: f32,
        height: f32,
    ) -> SymbolDynamicLayoutVertex {
        SymbolDynamicLayoutVertex { a1: [anchor_point.x, anchor_point.y, label_angle, height] }
    }

    #[must_use]
    pub(crate) fn opacity_attributes(placed: bool, opacity: f32) -> SymbolOpacityVertex {
        SymbolOpacityVertex { a1: [((u32::from((opacity * 127.0) as u8) << 1) | u32::from(placed)) as f32] }
    }
}

/// Whether an icon whose `icon-rotation-alignment` is `alignment`, of a
/// layer placed as `placement`, turns with the map: `auto` turns the icons
/// that follow lines.
#[must_use]
pub(crate) fn icon_rotates_with_map(alignment: AlignmentType, placement: SymbolPlacementType) -> bool {
    match alignment {
        AlignmentType::Map => true,
        AlignmentType::Viewport => false,
        AlignmentType::Auto => placement != SymbolPlacementType::Point,
    }
}

/// Whether the icons of `layout` that turn with the map, or don't
/// (`rotate_with_map`), pitch with it: as `icon-pitch-alignment` says, or
/// where that is `auto`, as they turn.
#[must_use]
pub(crate) fn icons_pitch_with_map(layout: &SymbolLayoutProperties<PossiblyEvaluated>, rotate_with_map: bool) -> bool {
    match *layout.icon_pitch_alignment.uniform() {
        AlignmentType::Map => true,
        AlignmentType::Viewport => false,
        AlignmentType::Auto => rotate_with_map,
    }
}

/// The highest `symbol-height-offset` of `symbol_instances`, and 0 for none.
#[must_use]
pub(crate) fn max_height_offset(symbol_instances: &[SymbolInstance]) -> f32 {
    symbol_instances.iter().map(|symbol| symbol.height_offset).fold(0.0, f32::max)
}

/// Adds the two triangles of each quad of `placed_symbol`.
fn add_placed_symbol(triangles: &mut Vec<u16>, placed_symbol: &PlacedSymbol) {
    let start = placed_symbol.start_index;
    for quad in (start..start + placed_symbol.glyph_offsets.len() * 4).step_by(4) {
        let [a, b, c, d] = [quad, quad + 1, quad + 2, quad + 3].map(|i| i as u16);
        triangles.extend_from_slice(&[a, b, c, b, c, d]);
    }
}

/// Returns the indices of `symbol_instances`, sorted by viewport Y at
/// `angle`, then by descending data feature index. Equal keys keep their
/// index order.
#[must_use]
pub(crate) fn symbols_by_viewport_y(symbol_instances: &[SymbolInstance], angle: f32) -> Vec<usize> {
    let mut result = Vec::new();
    symbols_by_viewport_y_into(symbol_instances, angle, &mut result);
    result
}

/// [`symbols_by_viewport_y`], into `result`, which it clears first.
pub(crate) fn symbols_by_viewport_y_into(symbol_instances: &[SymbolInstance], angle: f32, result: &mut Vec<usize>) {
    result.clear();
    result.extend(0..symbol_instances.len());
    let sin = angle.sin();
    let cos = angle.cos();
    // Ties keep the symbols' order, as a stable sort would, without its
    // buffer.
    result.sort_unstable_by_key(|&i| {
        let s = &symbol_instances[i];
        let p = s.anchor.point;
        ((sin * p.x + cos * p.y).round() as i64, Reverse(s.data_feature_index), i)
    });
}

impl Bucket for SymbolBucket {
    fn upload(&mut self, up: &mut Upload<'_>) {
        let state = &mut self.state;
        for buffer in [&mut state.text, &mut state.icon, &mut state.sdf_icon] {
            up.vec(&mut buffer.attribute_data);
        }
        for (layer_id, paint) in &mut self.paint_properties {
            up.paint(layer_id, &mut paint.icon_binders);
            up.paint(layer_id, &mut paint.text_binders);
        }
    }

    fn max_elevation(&self) -> f32 {
        self.max_height_offset
    }
}

#[cfg(test)]
mod tests {
    use geo_types::{Geometry, Point};
    use mln_engine::bench::TileLayout;
    use mln_engine::tile::TileData;
    use mln_style::bitmap::PremultipliedImage;
    use mln_style::feature::{Feature, Identifier, PropertyMap, Value};
    use mln_style::image::StyleImage;
    use mln_style::size::Size;
    use mln_style::{Edit, Style};

    use super::*;

    #[test]
    fn a_range_draws_unless_every_symbol_in_it_is_hidden() {
        let mut buffer = Buffer::default();
        // Without placement results, leave rendering enabled.
        assert!(buffer.has_visible_vertices(0, 1));

        buffer.opacity_attribute_data.extend([
            SymbolBucket::opacity_attributes(false, 0.0),
            SymbolBucket::opacity_attributes(true, 0.0),
            SymbolBucket::opacity_attributes(false, 0.5),
            SymbolBucket::opacity_attributes(true, 1.0),
        ]);
        assert!(!buffer.has_visible_vertices(0, 1));
        assert!(buffer.has_visible_vertices(1, 1)); // Just starting to fade in.
        assert!(buffer.has_visible_vertices(2, 1)); // Still fading out.
        assert!(buffer.has_visible_vertices(3, 1));
        assert!(buffer.has_visible_vertices(0, 4)); // Mixed visibility in one segment.
        assert!(buffer.has_visible_vertices(4, 1)); // Not placed yet.
        assert!(buffer.has_visible_vertices(usize::MAX, 2));
    }

    #[test]
    fn segment_visibility_reads_the_segment_range() {
        let mut buffer = Buffer::default();
        buffer.opacity_attribute_data.extend([
            SymbolBucket::opacity_attributes(false, 0.0),
            SymbolBucket::opacity_attributes(false, 0.0),
            SymbolBucket::opacity_attributes(true, 1.0),
            SymbolBucket::opacity_attributes(true, 1.0),
        ]);
        buffer.triangles.segments.push(SegmentBase::with_lengths(0, 0, 2, 0));
        buffer.map_triangles.segments.push(SegmentBase::with_lengths(2, 0, 2, 0));
        assert!(!buffer.segment_has_visible_vertices(false, Some(0)));
        assert!(!buffer.segment_has_visible_vertices(false, None));
        assert!(buffer.segment_has_visible_vertices(true, Some(0)));
        assert!(buffer.segment_has_visible_vertices(true, None));
        // An unknown segment draws.
        assert!(buffer.segment_has_visible_vertices(false, Some(1)));
    }

    #[test]
    fn a_buckets_elevation_is_its_highest_symbols_height_offset() {
        let style = serde_json::json!({
            "version": 8,
            "sources": {"source": {"type": "vector", "tiles": ["tiles"]}},
            "layers": [{
                "id": "symbol", "type": "symbol", "source": "source",
                "layout": {"icon-image": "marker", "icon-allow-overlap": true, "symbol-height-offset": ["get", "height"]}
            }],
        });
        let registry = crate::registry();
        let mut style = Style::from_json(registry.style(), &style.to_string()).expect("the style");
        let marker = PremultipliedImage::new(Size::new(16, 16));
        let marker = StyleImage::new("marker".to_owned(), marker, 1.0, false, Vec::new(), Vec::new(), None, None, None);
        style.apply(Edit::AddImage(Arc::new(marker.expect("the marker")))).expect("the marker in the style");
        let features = [2.0, 0.0, 1.0]
            .into_iter()
            .enumerate()
            .map(|(i, height)| Feature {
                geometry: Some(Geometry::Point(Point::new(100 * (i as i16 + 1), 100))),
                properties: Arc::new(PropertyMap::from_iter([("height".to_owned(), Value::Double(height))])),
                id: Identifier::Null,
            })
            .collect();
        let data = TileData::Features(Arc::new(features));
        let layout =
            TileLayout::new(&registry, &style, "source", |_| true, (0, 0, 0), &data, |_| None).expect("a layout");
        let laid_out = layout.run(data).expect("the layout's buckets");
        assert_eq!(laid_out.bucket::<SymbolBucket>("symbol").unwrap().max_elevation(), 2.0);
    }

    #[test]
    fn tile_dependent_symbol_placement_and_size_binder_receive_canonical_tile_id() {
        use mln_style::expression::functions::Params;
        use mln_style::expression::{
            Dependency, DynamicEvaluator, DynamicOverload, EvaluationError, EvaluationResult, Expr, Type,
            Value as ExprValue,
        };

        #[derive(Debug)]
        struct TileX;
        impl DynamicEvaluator for TileX {
            fn evaluate(&self, _args: &[Expr], cx: &EvaluationContext<'_>) -> EvaluationResult {
                let id = cx.canonical.ok_or_else(|| EvaluationError::new("missing canonical tile"))?;
                Ok(ExprValue::Number(f64::from(id.x)))
            }
        }

        let mut builder = mln_engine::RegistryBuilder::new();
        crate::register_builtins(&mut builder).unwrap();
        builder
            .functions_mut()
            .add_dynamic(
                "test:tile-x",
                vec![DynamicOverload {
                    result: Type::Number,
                    params: Params::Fixed(vec![]),
                    dependencies: Dependency::TILE,
                    eval: Arc::new(TileX),
                }],
            )
            .unwrap();
        let registry = builder.build();
        let style = serde_json::json!({
            "version": 8,
            "sources": {"source": {"type": "vector", "tiles": ["tiles"]}},
            "layers": [
                {
                    "id": "rising",
                    "type": "symbol",
                    "source": "source",
                    "layout": {
                        "text-field": ["format", ["image", "marker"]],
                        "text-allow-overlap": true,
                        "symbol-placement": ["case", ["==", ["test:tile-x"], 3], "line", "point"],
                        "text-size": ["interpolate", ["linear"], ["zoom"], 4, 0, 5, ["+", 1, ["test:tile-x"]]]
                    }
                },
                {
                    "id": "falling",
                    "type": "symbol",
                    "source": "source",
                    "layout": {
                        "text-field": ["format", ["image", "marker"]],
                        "text-allow-overlap": true,
                        "text-size": ["interpolate", ["linear"], ["zoom"], 4, ["+", 1, ["test:tile-x"]], 5, 0]
                    }
                }
            ],
        });
        let mut style = Style::from_json(registry.style(), &style.to_string()).expect("the style");
        let marker = PremultipliedImage::new(Size::new(16, 16));
        let marker = StyleImage::new("marker".to_owned(), marker, 1.0, false, Vec::new(), Vec::new(), None, None, None);
        style.apply(Edit::AddImage(Arc::new(marker.expect("the marker")))).expect("the marker in the style");
        let line = geo_types::LineString::from(vec![Point::new(100, 100), Point::new(500, 100)]);
        let features = vec![Feature {
            geometry: Some(Geometry::LineString(line)),
            properties: Arc::new(PropertyMap::new()),
            id: Identifier::Null,
        }];
        let data = TileData::Features(Arc::new(features));
        let layout =
            TileLayout::new(&registry, &style, "source", |_| true, (4, 3, 2), &data, |_| None).expect("a layout");
        let laid_out = layout.run(data).expect("the layout's buckets");

        let rising = laid_out.bucket::<SymbolBucket>("rising").expect("a rising symbol bucket");
        assert_eq!(*rising.layout.symbol_placement.uniform(), SymbolPlacementType::Line);
        // At bucket zoom 4, text-size ramps from 0 (z=4) to 4 (z=5). Shaping
        // must evaluate at z=5 (not freeze at z=4) and avoid div-by-zero on
        // inline images.
        assert!(rising.has_text_data(), "shaping must keep TILE|ZOOM text rising from 0 at bucket zoom");
        assert!(
            rising.state.text.pools.glyph_offsets.iter().all(|o| o.is_finite())
                && rising
                    .state
                    .text
                    .attribute_data
                    .data()
                    .iter()
                    .all(|v| v.a1[2].abs() < i16::MAX && v.a1[3].abs() < i16::MAX),
            "inline image shaping must not produce non-finite coordinates when bucket zoom size is 0"
        );
        assert_eq!(rising.text_size_binder.evaluate_for_zoom(4.0).size, 0.0);
        assert_eq!(rising.text_size_binder.evaluate_for_zoom(5.0).size, 4.0);

        let falling = laid_out.bucket::<SymbolBucket>("falling").expect("a falling symbol bucket");
        // At bucket zoom 4, text-size ramps from 4 (z=4) to 0 (z=5). Shaping
        // must keep the label drawable for z4 rather than dropping it on z5==0.
        assert!(falling.has_text_data(), "shaping must keep TILE|ZOOM text falling to 0 at bucket zoom + 1");
        assert_eq!(falling.text_size_binder.evaluate_for_zoom(4.0).size, 4.0);
        assert_eq!(falling.text_size_binder.evaluate_for_zoom(5.0).size, 0.0);
    }
}
