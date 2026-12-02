use std::sync::Arc;

use mln_engine::MapMode;
use mln_engine::placement::Overlap;
use mln_engine::query::IndexedSubfeature;
use mln_engine::text::atlas::ImagePositions;
use mln_engine::text::glyph::Shaping;
use mln_engine::text::shaping::PositionedIcon;
use mln_style::constants::{EXTENT, TILE_SIZE_D};
use mln_style::feature::{GeometryCoordinates, GeometryTileFeature};
use mln_style::geometry::{FeatureType, Point};
use mln_style::layers::symbol_layer_properties::SymbolLayoutProperties;
use mln_style::padding::Padding;
use mln_style::types::{
    IconTextFitType, SymbolPlacementType, TextRotationAlignmentType, VariableAnchorOffsetCollection,
};

use super::shaping::ShapedFeature;
use super::{SymbolLayout, feature_context};
use crate::layers::symbol::anchor::Anchor;
use crate::layers::symbol::anchors::{LineLabel, center_anchor, line_anchors};
use crate::layers::symbol::bucket::{SortKeyRange, icon_rotates_with_map};
use crate::layers::symbol::clip_lines::clip_lines;
use crate::layers::symbol::feature::SymbolFeature;
use crate::layers::symbol::instance::{
    IconPart, Justification, LaidOutSymbol, SymbolInstance, SymbolInstancePools, SymbolQuadSet, TextPart, TextRuns,
};
use crate::layers::symbol::placement::collision_feature::{AlongLine, BoxLayout, CollisionBox, CollisionFeature};
use crate::layers::symbol::polylabel;
use crate::layers::symbol::pool::PoolRange;
use crate::layers::symbol::quads::{SymbolQuads, glyph_quads, icon_quads};

/// What the symbols of one feature share: its shapes, and how its quads and
/// collision boxes are laid out.
struct FeatureSymbols<'a> {
    shaped: &'a ShapedFeature,
    /// The icon fitted to the vertical text.
    vertical_icon: Option<&'a PositionedIcon>,
    values: &'a SymbolLayoutProperties::Values,
    icons: &'a ImagePositions,
    text_placement: SymbolPlacementType,
    /// Whether the feature's icon turns with the map.
    rotate_icon_with_map: bool,
    has_icon_text_fit: bool,
    allow_vertical_placement: bool,
    overscaling: f32,
    text_box_scale: f32,
    text_padding: f32,
    icon_box_scale: f32,
    icon_padding: Padding,
    variable_anchors: Option<VariableAnchorOffsetCollection>,
    height_offset: f32,
    indexed_feature: IndexedSubfeature,
    key: &'a str,
    feature_index: usize,
    data_feature_index: usize,
}

impl FeatureSymbols<'_> {
    /// The quads of the feature's symbols along `line`.
    fn quads(&self, line: GeometryCoordinates) -> Arc<SymbolQuadSet> {
        let text = &self.shaped.text;
        let glyphs = |shaping: &Shaping| {
            glyph_quads(
                shaping,
                self.shaped.text_offset,
                self.values,
                self.text_placement,
                self.icons,
                self.allow_vertical_placement,
            )
        };
        let icon = |icon: &PositionedIcon| {
            icon_quads(icon, self.shaped.icon_size, self.values.icon_rotate, self.has_icon_text_fit)
        };
        let mut horizontal: [SymbolQuads; 3] = Default::default();
        if text.single_line {
            if let Some(shaping) = text.any_horizontal() {
                horizontal[Justification::Right as usize] = glyphs(shaping);
            }
        } else {
            for justification in Justification::ALL {
                let shaping = text.get(justification);
                if !shaping.is_empty() {
                    horizontal[justification as usize] = glyphs(shaping);
                }
            }
        }
        Arc::new(SymbolQuadSet {
            line,
            single_line: text.single_line,
            horizontal,
            vertical: if text.vertical.is_empty() { SymbolQuads::new() } else { glyphs(&text.vertical) },
            icon: self.shaped.icon.as_ref().map(icon),
            vertical_icon: self.shaped.icon.as_ref().and(self.vertical_icon).map(icon),
        })
    }

    /// The feature's symbol at `anchor`, whose collision boxes and key go to
    /// `pools`.
    fn symbol(&self, anchor: Anchor, quads: Arc<SymbolQuadSet>, pools: &mut SymbolInstancePools) -> LaidOutSymbol {
        // Vertical text turns its boxes a quarter.
        const VERTICAL_ROTATION: f32 = 90.0;
        let line = &quads.line;
        let along_line = (self.text_placement != SymbolPlacementType::Point)
            .then_some(AlongLine { line, overscaling: self.overscaling });
        let text_feature = |shaping: &Shaping, rotate: f32, boxes: &mut Vec<CollisionBox>| {
            let layout = BoxLayout { scale: self.text_box_scale, padding: Padding::uniform(self.text_padding), rotate };
            CollisionFeature::new_text(&anchor, shaping, along_line, &layout, &self.indexed_feature, boxes)
        };
        let icon_feature = |icon: &PositionedIcon, rotate: f32, boxes: &mut Vec<CollisionBox>| {
            let layout = BoxLayout { scale: self.icon_box_scale, padding: self.icon_padding, rotate };
            CollisionFeature::new_icon(&anchor, Some(icon), &layout, &self.indexed_feature, boxes)
        };
        let text = &self.shaped.text;
        let vertical = self.allow_vertical_placement && !text.vertical.is_empty();
        let text_part = quads.has_text().then(|| TextPart {
            runs: TextRuns::default(),
            collision: text_feature(text.any(), self.values.text_rotate, &mut pools.collision_boxes),
            vertical_collision: vertical.then(|| {
                text_feature(&text.vertical, self.values.text_rotate + VERTICAL_ROTATION, &mut pools.collision_boxes)
            }),
            box_scale: self.text_box_scale,
            variable_anchors: self.variable_anchors.clone(),
        });
        let icon_part = self.shaped.icon.as_ref().map(|icon| IconPart {
            run: 0,
            vertical_run: None,
            collision: icon_feature(icon, self.values.icon_rotate, &mut pools.collision_boxes),
            vertical_collision: self.vertical_icon.filter(|_| vertical).map(|icon| {
                icon_feature(icon, self.values.icon_rotate + VERTICAL_ROTATION, &mut pools.collision_boxes)
            }),
            sdf: icon.image.sdf,
            rotate_with_map: self.rotate_icon_with_map,
        });
        LaidOutSymbol {
            symbol: SymbolInstance {
                anchor,
                key: PoolRange::extend(&mut pools.keys, self.key.bytes()),
                data_feature_index: self.data_feature_index,
                height_offset: self.height_offset,
                cross_tile_id: None,
                text: text_part,
                icon: icon_part,
            },
            quads,
            feature: self.feature_index,
            text_offset: self.shaped.text_offset,
            icon_offset: self.values.icon_offset,
        }
    }
}

impl SymbolLayout {
    /// Adds the symbols of `feature`, the layout's feature `feature_index`,
    /// at each of its anchors.
    pub(super) fn add_feature(
        &mut self,
        feature_index: usize,
        feature: &SymbolFeature,
        shaped: ShapedFeature,
        icons: &ImagePositions,
    ) {
        const GLYPH_SIZE: f32 = 24.0;
        let layout = Arc::clone(&self.layout);
        let context = feature_context(self.zoom, feature, &self.canonical_id, &self.world);
        let values = layout.evaluate_all(&context);

        // A text size from a high zoom level, the same for every zoom, so
        // that labels keep their anchors as the map zooms.
        let text_max_size = layout.text_size.evaluate(&feature_context(18.0, feature, &self.canonical_id, &self.world));
        let text_max_box_scale = self.tile_pixel_ratio * text_max_size / GLYPH_SIZE;
        let symbol_spacing = self.tile_pixel_ratio * *layout.symbol_spacing.uniform();
        let text_max_angle = layout.text_max_angle.uniform().to_radians();
        let placement = *layout.symbol_placement.uniform();
        let text_placement = if values.text_rotation_alignment == TextRotationAlignmentType::Viewport {
            SymbolPlacementType::Point
        } else {
            placement
        };

        let mut shaped = shaped;
        let has_icon_text_fit = values.icon_text_fit != IconTextFitType::None;
        let font_scale = shaped.text_size / GLYPH_SIZE;
        let icon_size = shaped.icon_size;
        let mut vertical_icon = None;
        if let Some(icon) = shaped.icon.as_mut()
            && has_icon_text_fit
        {
            let fit = |icon: &mut PositionedIcon, text: &Shaping| {
                icon.fit_to_text(
                    text,
                    values.icon_text_fit,
                    values.icon_text_fit_padding,
                    values.icon_offset,
                    font_scale,
                    icon_size,
                );
            };
            if self.allow_vertical_placement && !shaped.text.vertical.is_empty() {
                let mut vertical = icon.clone();
                fit(&mut vertical, &shaped.text.vertical);
                vertical_icon = Some(vertical);
            }
            if let Some(text) = shaped.text.any_horizontal() {
                fit(icon, text);
            }
        }

        let key: String =
            feature.formatted_text.as_ref().map_or_else(String::new, |text| text.logical_text().iter().collect());
        let symbols = FeatureSymbols {
            shaped: &shaped,
            vertical_icon: vertical_icon.as_ref(),
            values: &values,
            icons,
            text_placement,
            rotate_icon_with_map: icon_rotates_with_map(values.icon_rotation_alignment, placement),
            has_icon_text_fit,
            allow_vertical_placement: self.allow_vertical_placement,
            overscaling: self.overscaling,
            text_box_scale: self.tile_pixel_ratio * font_scale,
            text_padding: values.text_padding * self.tile_pixel_ratio,
            icon_box_scale: self.tile_pixel_ratio * shaped.icon_size,
            icon_padding: values.icon_padding * self.tile_pixel_ratio,
            variable_anchors: self.text_variable_anchor_offset(feature),
            // The spec raises only point-placed symbols.
            height_offset: if placement == SymbolPlacementType::Point { values.symbol_height_offset } else { 0.0 },
            indexed_feature: IndexedSubfeature {
                index: feature.index,
                source_layer_name: Arc::clone(&self.source_layer_name),
                bucket_leader_id: Arc::clone(&self.bucket_leader_id),
                sort_index: self.symbols.len(),
                bucket_instance_id: 0,
                collision_group_id: 0,
                overlap_mode: Overlap::Never,
                stands_at: None,
            },
            key: &key,
            feature_index,
            data_feature_index: feature.index,
        };

        let text_shaping =
            if shaped.text.vertical.is_empty() { shaped.text.any_horizontal() } else { Some(&shaped.text.vertical) };
        let line_label = LineLabel {
            text_width: text_shaping.map_or(0.0, |text| text.bounds.width()),
            icon_width: shaped.icon.as_ref().map_or(0.0, |icon| icon.bounds.width()),
            glyph_size: GLYPH_SIZE,
            box_scale: text_max_box_scale,
        };

        match placement {
            SymbolPlacementType::Line => {
                for line in clip_lines(&feature.geometry, 0, 0, EXTENT as i16, EXTENT as i16).iter() {
                    let anchors = line_anchors(line, &line_label, symbol_spacing, text_max_angle, self.overscaling);
                    let quads = symbols.quads(line.clone());
                    for anchor in anchors {
                        let too_close = feature.formatted_text.is_some()
                            && self.anchor_is_too_close(&key, symbol_spacing / 2.0, &anchor);
                        if !too_close {
                            self.add_symbol_instance(&symbols, feature, anchor, &quads);
                        }
                    }
                }
            }
            SymbolPlacementType::LineCenter => {
                // Each line takes a label at its center, unclipped; a line of
                // one point takes none.
                for line in feature.geometry.iter().filter(|line| line.len() > 1) {
                    let anchor = center_anchor(line, &line_label, text_max_angle);
                    if let Some(anchor) = anchor {
                        self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(line.clone()));
                    }
                }
            }
            SymbolPlacementType::Point => match feature.feature_type() {
                FeatureType::Polygon => {
                    for polygon in mln_style::feature::classify_rings(&feature.geometry) {
                        let rings: polylabel::Polygon<f64> = polygon
                            .iter()
                            .map(|ring| ring.iter().map(|p| Point::new(f64::from(p.x), f64::from(p.y))).collect())
                            .collect();
                        // To a pixel, in tile units.
                        let Some(poi) = polylabel::polylabel(&rings, f64::from(EXTENT) / TILE_SIZE_D) else {
                            continue;
                        };
                        let anchor = Anchor::new(poi.x as f32, poi.y as f32, 0.0, None);
                        self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(polygon[0].clone()));
                    }
                }
                FeatureType::LineString => {
                    for line in feature.geometry.iter() {
                        if let Some(start) = line.first() {
                            let anchor = Anchor::new(f32::from(start.x), f32::from(start.y), 0.0, None);
                            self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(line.clone()));
                        }
                    }
                }
                FeatureType::Point => {
                    for &point in feature.geometry.iter().flat_map(|points| points.iter()) {
                        let anchor = Anchor::new(f32::from(point.x), f32::from(point.y), 0.0, None);
                        self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(vec![point]));
                    }
                }
                FeatureType::Unknown => {}
            },
        }
    }

    /// Adds `symbols`' symbol at `anchor`. Outside tile mode, only a symbol
    /// anchored inside the tile is added: its neighbors add the others. Tile
    /// mode adds them all, so that the tile draws the symbols that reach
    /// into it and collides with its neighbors' symbols.
    fn add_symbol_instance(
        &mut self,
        symbols: &FeatureSymbols<'_>,
        feature: &SymbolFeature,
        anchor: Anchor,
        quads: &Arc<SymbolQuadSet>,
    ) {
        let tile = 0.0..EXTENT as f32;
        if self.mode != MapMode::Tile && !(tile.contains(&anchor.point.x) && tile.contains(&anchor.point.y)) {
            return;
        }
        self.symbols.push(symbols.symbol(anchor, Arc::clone(quads), &mut self.symbol_instance_pools));
        if self.sort_features_by_key {
            let len = self.symbols.len();
            match self.sort_key_ranges.last_mut() {
                Some(last) if last.sort_key == feature.sort_key => last.end = len,
                _ => self.sort_key_ranges.push(SortKeyRange { sort_key: feature.sort_key, start: len - 1, end: len }),
            }
        }
    }

    /// Whether a label of `text` was added within `repeat_distance` of
    /// `anchor`; if not, `anchor` counts from now on.
    fn anchor_is_too_close(&mut self, text: &str, repeat_distance: f32, anchor: &Anchor) -> bool {
        let anchors = self.compare_text.get_or_insert_with(text, Vec::new);
        if anchors.iter().any(|other| anchor.point.distance(other.point) < repeat_distance) {
            return true;
        }
        anchors.push(*anchor);
        false
    }
}
