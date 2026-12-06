//! A tile's layout, in two stages. [`discover`] evaluates what the tile's
//! layers need from glyphs and images; [`build`], given those, makes every
//! bucket and the feature index. Both read only their arguments, so a
//! layout can stop after `discover` to fetch what it needs and run
//! `discover` again later instead of keeping its result.

use std::sync::Arc;

use mln_style::collections::{VecMap, VecSet};
use mln_style::crs::WorldMapping;
use mln_style::error::Error;
use mln_style::expression::{GlobalStateMap, UnavailableImages};
use mln_style::hash::HashMap;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_wire::sorted;

use crate::image::image_store::{ImageDependencies, ImageType};
use crate::layer::bucket_parameters::BucketParameters;
use crate::layer::filter_groups::FilterGroups;
use crate::layer::group_by_layout::LayerGroup;
use crate::layer::layer_resource::{LayoutResource, LayoutResourceKey};
use crate::layer::layer_type::ErasedLayout;
use crate::layer::layout::LayoutParameters;
use crate::map::MapMode;
use crate::query::feature_index::FeatureIndexBuilder;
use crate::text::atlas::ImagePositions;
use crate::text::glyph::{FontFaces, GlyphDependencies, GlyphPositions};
use crate::text::glyph_store::ShapeResults;
use crate::text::tagged_string::font_stack_hash;
use crate::tile::{OverscaledTileID, TileData, TileLayers};
use crate::tile_store::contents::LayoutBuckets;

/// How a tile is laid out, apart from its style and data.
#[derive(Clone, Copy, Debug, mln_wire::Wire)]
pub(crate) struct LayoutParams {
    pub(crate) mode: MapMode,
    pub(crate) pixel_ratio: f32,
    pub(crate) subdivision_granularity: SubdivisionGranularitySetting,
    /// Whether the tile has had no layout yet.
    pub(crate) first_load: bool,
}

/// What a tile's layout reads, apart from its dependencies.
pub(crate) struct LayoutInput<'a> {
    pub(crate) id: OverscaledTileID,
    /// The tile's data, whose layers `discover` and `build` share, so that
    /// each is decoded once; `None` when the tile has no data.
    pub(crate) layers: Option<TileLayers<'a>>,
    /// The groups of the source's layers in group order, for every zoom: a
    /// layout lays out those of its tile's zoom.
    pub(crate) groups: &'a [LayerGroup],
    pub(crate) global_state: Option<&'a Arc<GlobalStateMap>>,
    pub(crate) font_faces: Option<&'a Arc<FontFaces>>,
    /// Whether the style has a `glyphs` URL.
    pub(crate) glyph_pbfs: bool,
    /// The mapping of the map's world square, which the tile divides.
    pub(crate) world: &'a WorldMapping,
    /// The images that exist, which `image` expressions branch on.
    pub(crate) available_images: &'a VecSet<String>,
    pub(crate) params: LayoutParams,
}

impl LayoutInput<'_> {
    fn bucket_parameters(&self) -> BucketParameters {
        BucketParameters {
            tile_id: self.id,
            mode: self.params.mode,
            pixel_ratio: self.params.pixel_ratio,
            global_state: self.global_state.cloned(),
            subdivision_granularity: self.params.subdivision_granularity,
            world: self.world.clone(),
        }
    }
}

/// What a tile's layout needs from glyphs and images.
#[derive(Clone, Debug, Default, mln_wire::Wire)]
pub(crate) struct Dependencies {
    /// The glyph ids per font stack, and the text that font faces shape.
    pub(crate) glyphs: GlyphDependencies,
    /// The icons and patterns. The images that `image` expressions found
    /// unavailable are icons here too, so that adding one lays the tile out
    /// again.
    #[wire(with = "sorted::map")]
    pub(crate) images: ImageDependencies,
    /// The images that `image` expressions found unavailable, which the
    /// layout branched on.
    pub(crate) unavailable_images: VecSet<String>,
    /// The files the layout reads, each carrying whether its URL came from
    /// tile data.
    pub(crate) layer_resources: VecSet<LayoutResourceKey>,
}

impl Dependencies {
    /// Whether `resolved` answers every one of these: each glyph has a
    /// position or is known missing, each text its shaping, each image a
    /// position of its type or is known missing, and each layout resource has
    /// settled.
    pub(crate) fn satisfied_by(&self, resolved: &Resolved) -> bool {
        let glyphs = self.glyphs.glyphs.iter().all(|(font_stack, ids)| {
            resolved
                .glyphs
                .get(&font_stack_hash(font_stack))
                .is_some_and(|positions| ids.iter().all(|id| positions.contains_key(id)))
        });
        let shapes = self.glyphs.shapes.iter().all(|(font_stack, types)| {
            let shaped = resolved.shaping.get(font_stack);
            types.iter().all(|(font, texts)| {
                let shaped = shaped.and_then(|shaped| shaped.get(font));
                texts.iter().all(|text| shaped.is_some_and(|shaped| shaped.contains_key(text)))
            })
        });
        let images = self.images.iter().all(|(id, kind)| {
            let positions = match kind {
                ImageType::Icon => &resolved.icons,
                ImageType::Pattern => &resolved.patterns,
            };
            positions.contains_key(id) || resolved.missing_images.contains(id)
        });
        let layer_resources = self.layer_resources.iter().all(|key| resolved.layer_resources.contains_key(key));
        glyphs && shapes && images && layer_resources
    }
}

/// What a layout's dependencies resolved to: where its glyphs and images are
/// in the atlas pages the render thread packed them into, the shaping of
/// the text that font faces draw, and any decoded layout resource data.
#[derive(Debug, Default, mln_wire::Wire)]
pub struct Resolved {
    /// `None` for a glyph that no font has, or whose range failed.
    pub(crate) glyphs: GlyphPositions,
    pub(crate) shaping: ShapeResults,
    #[wire(with = "sorted::map")]
    pub(crate) icons: ImagePositions,
    #[wire(with = "sorted::map")]
    pub(crate) patterns: ImagePositions,
    /// The requested images that are missing, which a layout lays out
    /// without.
    pub(crate) missing_images: VecSet<String>,
    /// Compact layout data for the files the layout reads; `None` for one
    /// that failed, which it lays out without.
    #[wire(with = "crate::layer::layer_resource::resolved_wire")]
    pub(crate) layer_resources: VecMap<LayoutResourceKey, Option<Arc<LayoutResource>>>,
}

impl Resolved {
    /// Where the glyphs the layout asked for are, by font stack; `None` for
    /// a glyph that no font has, or whose range failed.
    #[must_use]
    pub fn glyphs(&self) -> &GlyphPositions {
        &self.glyphs
    }

    /// The shaping of the text the layout asked font faces to shape.
    #[must_use]
    pub fn shaping(&self) -> &ShapeResults {
        &self.shaping
    }

    /// Where the icons the layout asked for are.
    #[must_use]
    pub fn icons(&self) -> &ImagePositions {
        &self.icons
    }
}

/// A tile's layer groups, as [`discover`] left them for [`build`].
pub(crate) struct Discovered {
    /// The groups whose source layer the data has, in group order.
    groups: Vec<DiscoveredGroup>,
    /// The filter selections the layouts made, which `build` reuses.
    filter_groups: FilterGroups,
    pub(crate) dependencies: Dependencies,
}

struct DiscoveredGroup {
    layers: LayerGroup,
    /// The layout of a group that can need glyphs or images, with its
    /// features selected and evaluated; `None` for a group that `build`
    /// lays out.
    layout: Option<Box<dyn ErasedLayout>>,
}

/// A tile's buckets and feature index.
pub struct Built {
    /// The buckets, and each layer's.
    pub(crate) buckets: LayoutBuckets,
    pub(crate) feature_index: FeatureIndexBuilder,
    /// Style images depended on during build (e.g. plugin `depend_on_image`).
    pub(crate) image_dependencies: ImageDependencies,
    /// Missing images observed by `["image", ...]` expressions during build.
    pub(crate) unavailable_images: UnavailableImages,
}

#[derive(PartialEq, Eq)]
enum FilterKeys<'a> {
    Equality(&'a str),
    Group(&'a [String]),
}

/// Builds the layouts of the groups that can need glyphs
/// or images ([`Layout::needs_resources`](crate::layer::layout::Layout::needs_resources)),
/// and records what they need. It builds no bucket.
pub(crate) fn discover(input: &LayoutInput<'_>) -> Result<Discovered, Error> {
    let mut discovered = Discovered {
        groups: Vec::new(),
        filter_groups: FilterGroups::default(),
        dependencies: Dependencies::default(),
    };
    let Some(tile_layers) = &input.layers else {
        return Ok(discovered);
    };
    let data = tile_layers.data();
    let unavailable_images = UnavailableImages::new();
    let bucket_parameters = input.bucket_parameters();

    let zoom = f64::from(input.id.overscaled_z);
    let mut active_groups: Vec<&LayerGroup> = Vec::with_capacity(input.groups.len());
    // Per source layer: (first filter's key set, whether >= 2 distinct key sets
    // appear on this source layer). Only source layers with multiple distinct
    // key sets benefit from extracting a shared MVT key-code table once.
    let mut seen: Vec<(&str, FilterKeys<'_>, bool)> = Vec::new();
    let collect_planned = matches!(data, TileData::Mvt(_));
    for layers in input.groups {
        let base = layers[0].style().base();
        let in_zoom = zoom >= base.min_zoom.floor() && zoom < base.max_zoom.ceil();
        if !in_zoom || !data.has_layer(&base.source_layer)? {
            continue;
        }
        if collect_planned {
            let fk = if let Some(equality) = base.filter.equality() {
                equality.operand.as_property_get().map(FilterKeys::Equality)
            } else {
                base.filter.property_keys().map(FilterKeys::Group)
            };
            if let Some(fk) = fk {
                if let Some((_, first, multi)) = seen.iter_mut().find(|(n, _, _)| *n == base.source_layer.as_str()) {
                    if *first != fk {
                        *multi = true;
                    }
                } else {
                    seen.push((base.source_layer.as_str(), fk, false));
                }
            }
        }
        active_groups.push(layers);
    }
    if collect_planned && seen.iter().any(|(_, _, multi)| *multi) {
        let mut planned: HashMap<String, Vec<String>> = HashMap::default();
        for layers in &active_groups {
            let base = layers[0].style().base();
            if !seen.iter().any(|(n, _, multi)| *multi && *n == base.source_layer.as_str()) {
                continue;
            }
            if let Some(equality) = base.filter.equality() {
                if let Some(prop) = equality.operand.as_property_get() {
                    let entry = planned.entry(base.source_layer.clone()).or_default();
                    if !entry.iter().any(|k| k == prop) {
                        entry.push(prop.to_owned());
                    }
                }
            } else if let Some(keys) = base.filter.property_keys() {
                let entry = planned.entry(base.source_layer.clone()).or_default();
                for key in keys {
                    if !entry.iter().any(|k| k == key) {
                        entry.push(key.clone());
                    }
                }
            }
        }
        if !planned.is_empty() {
            discovered.filter_groups = FilterGroups::with_planned_keys(planned);
        }
    }

    for layers in active_groups {
        let layer_type = layers[0].entry();
        let layout = if layer_type.needs_resources(layers) {
            let layout = layer_type.create_layout(
                layers,
                LayoutParameters {
                    bucket_parameters: &bucket_parameters,
                    tile_layers,
                    font_faces: input.font_faces,
                    glyph_pbfs: input.glyph_pbfs,
                    glyph_dependencies: &mut discovered.dependencies.glyphs,
                    image_dependencies: &mut discovered.dependencies.images,
                    layer_resource_dependencies: &mut discovered.dependencies.layer_resources,
                    available_images: input.available_images,
                    unavailable_images: &unavailable_images,
                    filter_groups: &mut discovered.filter_groups,
                },
            )?;
            // A type that needs resources lays out.
            debug_assert!(layout.is_some(), "a type that needs resources without a layout");
            layout
        } else {
            None
        };
        discovered.groups.push(DiscoveredGroup { layers: Arc::clone(layers), layout });
    }

    for id in unavailable_images.into_inner() {
        discovered.dependencies.images.entry(id.clone()).or_insert(ImageType::Icon);
        discovered.dependencies.unavailable_images.insert(id);
    }
    Ok(discovered)
}

/// Builds every bucket and the feature index, from what [`discover`] made of
/// the same `input` and what its dependencies resolved to. The feature index
/// gets the groups that use no glyphs or images first, then the others,
/// each in group order.
pub(crate) fn build(discovered: Discovered, input: &LayoutInput<'_>, resolved: &Resolved) -> Result<Built, Error> {
    let Discovered { groups, mut filter_groups, dependencies: _ } = discovered;
    let mut built = Built {
        buckets: LayoutBuckets::default(),
        feature_index: FeatureIndexBuilder::new(input.layers.as_ref().map(|layers| layers.data().clone())),
        image_dependencies: ImageDependencies::default(),
        unavailable_images: UnavailableImages::new(),
    };
    let Some(tile_layers) = &input.layers else {
        return Ok(built);
    };
    // Room for every layer of the groups, of which those with data keep it.
    built.buckets = LayoutBuckets::with_capacity(groups.iter().map(|group| group.layers.len()).sum());
    let LayoutParams { first_load, .. } = input.params;
    let bucket_parameters = input.bucket_parameters();

    let mut waiting = Vec::new();
    for DiscoveredGroup { layers, layout } in groups {
        let leader = layers[0].style();
        let layer_ids: Vec<String> = layers.iter().map(|layer| layer.style().base().id.clone()).collect();
        built.feature_index.set_bucket_layer_ids(&leader.base().id, &layer_ids);

        let layout = match layout {
            Some(layout) => Some(layout),
            // Layouts of groups that need no glyphs or images record nothing.
            None => layers[0].entry().create_layout(
                &layers,
                LayoutParameters {
                    bucket_parameters: &bucket_parameters,
                    tile_layers,
                    font_faces: input.font_faces,
                    glyph_pbfs: input.glyph_pbfs,
                    glyph_dependencies: &mut GlyphDependencies::default(),
                    image_dependencies: &mut ImageDependencies::default(),
                    layer_resource_dependencies: &mut VecSet::new(),
                    available_images: input.available_images,
                    unavailable_images: &UnavailableImages::new(),
                    filter_groups: &mut filter_groups,
                },
            )?,
        };
        // A group of a type that doesn't lay out has no bucket.
        let Some(layout) = layout else { continue };
        if layout.needs_resources() {
            waiting.push(layout);
        } else {
            layout.build(None, tile_layers, &mut built, &bucket_parameters, input.available_images, first_load)?;
        }
    }

    for layout in waiting {
        layout.build(
            Some(resolved),
            tile_layers,
            &mut built,
            &bucket_parameters,
            input.available_images,
            first_load,
        )?;
    }
    built.buckets.shrink_to_fit();
    Ok(built)
}

#[cfg(test)]
#[path = "tile_layout_test.rs"]
mod tests;
