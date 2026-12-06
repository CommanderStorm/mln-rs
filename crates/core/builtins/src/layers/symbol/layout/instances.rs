use std::sync::Arc;

use glam::Vec2;
use mln_engine::MapMode;
use mln_engine::placement::Overlap;
use mln_engine::query::IndexedSubfeature;
use mln_engine::text::atlas::ImagePositions;
use mln_engine::text::glyph::Shaping;
use mln_engine::text::shaping::PositionedIcon;
use mln_style::constants::{EXTENT, TILE_SIZE_D};
use mln_style::feature::{GeometryCoordinate, GeometryCoordinates, GeometryTileFeature};
use mln_style::geometry::{FeatureType, Point};
use mln_style::layers::symbol_layer_properties::SymbolLayoutProperties;
use mln_style::padding::Padding;
use mln_style::property::stage;
use mln_style::types::{
    IconTextFitType, SymbolPlacementType, TextRotationAlignmentType, VariableAnchorOffsetCollection,
};

use super::shaping::ShapedFeature;
use super::{CutTransform, SymbolLayout, evaluate_size, feature_context};
use crate::layers::symbol::anchor::{Anchor, line_around, line_length, point_along};
use crate::layers::symbol::anchors::{LineAnchor, LineLabel, center_anchor, line_anchors, line_anchors_where};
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
    values: &'a SymbolLayoutProperties<stage::Evaluated>,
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
        let text_max_size = evaluate_size(
            &self.text_size,
            &feature_context(18.0, feature, &self.canonical_id, &self.world),
            SymbolLayoutProperties::default_text_size(),
        );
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

        if let Some(cut) = self.cut
            && self.add_whole_feature(
                cut,
                &symbols,
                feature,
                (placement, &line_label, symbol_spacing, text_max_angle),
                &key,
            )
        {
            return;
        }

        match placement {
            SymbolPlacementType::Line => {
                for line in clip_lines(feature.geometry(), 0, 0, EXTENT as i16, EXTENT as i16).iter() {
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
                for line in feature.geometry().iter().filter(|line| line.len() > 1) {
                    let anchor = center_anchor(line, &line_label, text_max_angle);
                    if let Some(anchor) = anchor {
                        self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(line.clone()));
                    }
                }
            }
            SymbolPlacementType::Point => match feature.feature_type() {
                FeatureType::Polygon => {
                    for polygon in mln_style::feature::classify_rings(feature.geometry()) {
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
                    for line in feature.geometry().iter() {
                        if let Some(start) = line.first() {
                            let anchor = Anchor::new(f32::from(start.x), f32::from(start.y), 0.0, None);
                            self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(line.clone()));
                        }
                    }
                }
                FeatureType::Point => {
                    for &point in feature.geometry().iter().flat_map(|points| points.iter()) {
                        let anchor = Anchor::new(f32::from(point.x), f32::from(point.y), 0.0, None);
                        self.add_symbol_instance(&symbols, feature, anchor, &symbols.quads(vec![point]));
                    }
                }
                FeatureType::Unknown => {}
            },
        }
    }

    /// Adds the symbols of a cut tile's `feature`, whose geometry is whole,
    /// in the ancestor's units, where a layout of the ancestor would place
    /// them, if they're in the tile: along its lines, at their centers, or
    /// in its polygons. A label along a line takes the stretch of the line
    /// around it, in the tile's units. Returns whether the feature was laid
    /// out so; a feature that keeps its geometry in the tile wasn't.
    fn add_whole_feature(
        &mut self,
        cut: CutTransform,
        symbols: &FeatureSymbols<'_>,
        feature: &SymbolFeature,
        (placement, line_label, symbol_spacing, text_max_angle): (SymbolPlacementType, &LineLabel, f32, f32),
        key: &str,
    ) -> bool {
        let scale = cut.scale as f32;
        // In tile mode the tile keeps the symbols that reach into it, which
        // are no further away than a tile.
        let margin = if self.mode == MapMode::Tile { EXTENT as f32 } else { 0.0 };
        let keep = -margin..EXTENT as f32 + margin;
        let to_tile = |point: Vec2| cut.to_cut(point).round();
        let kept = |point: Vec2| {
            let point = to_tile(point);
            keep.contains(&point.x) && keep.contains(&point.y)
        };
        // The ancestor's layout, at this tile's zoom.
        let label = LineLabel { box_scale: line_label.box_scale / scale, ..*line_label };
        // The line around a label: twice its length on either side, and its
        // offset along the line, which holds its glyphs and collision circles
        // at any size it draws at nearby, but no more than a tile.
        // The text's size here may be larger than the one that spaces the
        // anchors, which comes from a high zoom.
        let text_box_scale = line_label.box_scale.max(symbols.text_box_scale) / scale;
        let text_length = LineLabel { box_scale: text_box_scale, ..*line_label }.length();
        let icon_length = line_label.icon_width * symbols.icon_box_scale / scale;
        let text_offset = symbols.shaped.text_offset[0].abs() * text_box_scale;
        let icon_offset = symbols.values.icon_offset[0].abs() * symbols.icon_box_scale / scale;
        let reach = (2.0 * text_length.max(icon_length) + text_offset.max(icon_offset)).min(EXTENT as f32 / scale);
        let add_along = |this: &mut Self, line: &[GeometryCoordinate], found: LineAnchor| {
            let (around, anchor) =
                line_around(line, found.distance, (reach, reach), found.anchor.angle, |point| cut.to_cut(point));
            // Labels repeated along a line keep apart from others of the
            // same text; a line's center label doesn't.
            let too_close = placement == SymbolPlacementType::Line
                && feature.formatted_text.is_some()
                && this.anchor_is_too_close(key, symbol_spacing / 2.0, &anchor);
            if !too_close {
                this.add_symbol_instance(symbols, feature, anchor, &symbols.quads(around));
            }
        };
        match placement {
            SymbolPlacementType::Line => {
                for line in clip_lines(feature.geometry(), 0, 0, EXTENT as i16, EXTENT as i16).iter() {
                    let spacing = symbol_spacing / scale;
                    let overscaling = self.overscaling * scale;
                    for found in line_anchors_where(line, &label, spacing, text_max_angle, overscaling, kept) {
                        add_along(self, line, found);
                    }
                }
            }
            SymbolPlacementType::LineCenter => {
                for line in feature.geometry().iter().filter(|line| line.len() > 1) {
                    let Some(anchor) = center_anchor(line, &label, text_max_angle) else { continue };
                    let distance = line_length(line) / 2.0;
                    if point_along(line, distance).is_some_and(kept) {
                        add_along(self, line, LineAnchor { anchor, distance });
                    }
                }
            }
            SymbolPlacementType::Point if feature.feature_type() == FeatureType::Polygon => {
                for polygon in mln_style::feature::classify_rings(feature.geometry()) {
                    let rings: polylabel::Polygon<f64> = polygon
                        .iter()
                        .map(|ring| ring.iter().map(|p| Point::new(f64::from(p.x), f64::from(p.y))).collect())
                        .collect();
                    // To a pixel of the ancestor, in its units, so that the
                    // label stays put as the map zooms past it.
                    let Some(poi) = polylabel::polylabel(&rings, f64::from(EXTENT) / TILE_SIZE_D) else {
                        continue;
                    };
                    let poi = Vec2::new(poi.x as f32, poi.y as f32);
                    if kept(poi) {
                        let point = to_tile(poi);
                        let anchor = Anchor::new(point.x, point.y, 0.0, None);
                        let at = GeometryCoordinate::new(point.x as i16, point.y as i16);
                        self.add_symbol_instance(symbols, feature, anchor, &symbols.quads(vec![at]));
                    }
                }
            }
            SymbolPlacementType::Point => return false,
        }
        true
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

#[cfg(test)]
mod tests {
    use geo_types::{Geometry, LineString, Polygon};
    use mln_engine::bench::TileLayout;
    use mln_engine::tile::TileData;
    use mln_engine::tile::cut::{Ancestor, Cut, CutData};
    use mln_style::bitmap::PremultipliedImage;
    use mln_style::feature::{Feature, Identifier, PropertyMap};
    use mln_style::image::StyleImage;
    use mln_style::size::Size;
    use mln_style::tile_id::CanonicalTileID;
    use mln_style::{Edit, Style};

    use super::*;
    use crate::layers::symbol::bucket::SymbolBucket;

    const ANCESTOR: (u8, u32, u32) = (14, 100, 200);

    fn style() -> Style {
        let icon = |placement: &str| {
            serde_json::json!({
                "icon-image": "marker", "icon-allow-overlap": true, "icon-ignore-placement": true,
                "text-field": ["get", "name"], "text-font": ["Test"], "text-allow-overlap": true,
                "text-ignore-placement": true, "symbol-placement": placement, "symbol-spacing": 120,
            })
        };
        let layer = |id: &str, placement: &str, kind: &str| {
            serde_json::json!({
                "id": id, "type": "symbol", "source": "source", "layout": icon(placement),
                "filter": ["==", ["geometry-type"], kind],
            })
        };
        let style = serde_json::json!({
            "version": 8,
            "glyphs": "local://glyphs/{fontstack}/{range}.pbf",
            "sources": {"source": {"type": "vector", "tiles": ["tiles"], "maxzoom": 14}},
            "layers": [
                layer("line", "line", "LineString"),
                layer("line-center", "line-center", "LineString"),
                layer("polygon", "point", "Polygon"),
                serde_json::json!({
                    "id": "primary", "type": "symbol", "source": "source", "layout": icon("line"),
                    "filter": ["==", ["get", "class"], "primary"],
                }),
            ],
        });
        let mut style = Style::from_json(crate::registry().style(), &style.to_string()).expect("the style");
        let marker = PremultipliedImage::new(Size::new(16, 16));
        let marker = StyleImage::new("marker".to_owned(), marker, 1.0, false, Vec::new(), Vec::new(), None, None, None);
        style.apply(Edit::AddImage(Arc::new(marker.expect("the marker")))).expect("the marker in the style");
        style
    }

    /// A z14 tile's features, all named alike: a winding line across the
    /// tile, two short lines side by side, a polygon over a few of the
    /// tiles cut from it at z16, and a road in pieces.
    fn ancestor() -> TileData {
        let name = PropertyMap::from_iter([("name".to_owned(), mln_style::feature::Value::String("ab".to_owned()))]);
        let feature =
            |geometry| Feature { geometry: Some(geometry), properties: Arc::new(name.clone()), id: Identifier::Null };
        let line = LineString::from(vec![(-100, 700), (2500, 1500), (3100, 4100), (5900, 3900), (8300, 7600)]);
        let polygon = Polygon::new(
            LineString::from(vec![(1000, 5000), (3500, 4600), (3900, 7700), (900, 7400), (1000, 5000)]),
            Vec::new(),
        );
        let short = |y| Geometry::LineString(LineString::from(vec![(6000, y), (7000, y)]));
        let piece = |points: Vec<(i16, i16)>| feature(Geometry::LineString(LineString::from(points)));
        let classed = |class: &str, points: Vec<(i16, i16)>| {
            let mut properties = name.clone();
            properties.insert("class".to_owned(), mln_style::feature::Value::String(class.to_owned()));
            Feature {
                geometry: Some(Geometry::LineString(LineString::from(points))),
                properties: Arc::new(properties),
                id: Identifier::Null,
            }
        };
        TileData::Features(Arc::new(vec![
            feature(Geometry::LineString(line)),
            feature(short(1000)),
            feature(short(1100)),
            feature(Geometry::Polygon(polygon)),
            // A road in three pieces, the last joining the first two: a cut
            // tile that only the first reaches merges the others into the
            // second.
            piece(vec![(5000, 6000), (3000, 6000)]),
            piece(vec![(6000, 6000), (5500, 6000)]),
            piece(vec![(5500, 6000), (5000, 6000)]),
            // A primary road that a road of another class leads into.
            classed("secondary", vec![(1000, 7000), (3000, 7000)]),
            classed("primary", vec![(3000, 7000), (5000, 7000)]),
        ]))
    }

    /// The anchors and angles of `layer`'s symbols in `data`, tile `tile`
    /// shown at zoom 16.
    fn anchors(style: &Style, layer: &str, tile: (u8, u32, u32), data: &TileData) -> Vec<Anchor> {
        let glyphs = std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("the package's directory"))
            .join("testdata/test/fixtures/resources/glyphs.pbf");
        let glyphs = std::fs::read(glyphs).expect("the glyphs");
        let load = |_: &str| Some(glyphs.clone());
        let layout = TileLayout::overscaled(&crate::registry(), style, "source", |_| true, tile, 16, data, load)
            .expect("a layout");
        let laid_out = layout.run(data.clone()).expect("the layout's buckets");
        laid_out
            .bucket::<SymbolBucket>(layer)
            .map_or_else(Vec::new, |bucket| bucket.state.symbol_instances.iter().map(|symbol| symbol.anchor).collect())
    }

    #[test]
    fn the_tiles_cut_from_a_tile_lay_out_its_labels_that_fall_in_them() {
        let style = style();
        let data = ancestor();
        let ancestor = Arc::new(Ancestor::new(data.clone()));
        let (z, x, y) = ANCESTOR;
        for layer in ["line", "line-center", "polygon", "primary"] {
            // Where the z14 tile's labels fall in the z16 tiles cut from it.
            let mut expected: Vec<_> = anchors(&style, layer, ANCESTOR, &data)
                .into_iter()
                .map(|anchor| (anchor.point * 4.0, anchor.angle))
                .collect();
            let mut found = Vec::new();
            for (dx, dy) in (0..4).flat_map(|dx| (0..4).map(move |dy| (dx, dy))) {
                let tile = CanonicalTileID::new(z + 2, x * 4 + dx, y * 4 + dy);
                let cut = CutData::new(Arc::clone(&ancestor), Cut::of(&tile, z).expect("a cut"));
                let origin = Vec2::new(dx as f32, dy as f32) * EXTENT as f32;
                found.extend(
                    anchors(&style, layer, (tile.z, tile.x, tile.y), &TileData::Cut(Arc::new(cut)))
                        .into_iter()
                        .map(|anchor| (anchor.point + origin, anchor.angle)),
                );
            }
            assert!(!expected.is_empty(), "{layer} has labels");
            let order = |a: &(Vec2, f32), b: &(Vec2, f32)| a.0.x.total_cmp(&b.0.x).then(a.0.y.total_cmp(&b.0.y));
            expected.sort_by(order);
            found.sort_by(order);
            assert_eq!(found.len(), expected.len(), "{layer}: {found:?} for {expected:?}");
            for ((point, angle), (expected_point, expected_angle)) in found.iter().zip(&expected) {
                // The z14 layout rounds its anchors to its units, four of
                // the cut tiles'.
                assert!(point.distance(*expected_point) <= 3.0, "{layer}: {point} for {expected_point}");
                assert!((angle - expected_angle).abs() < 1e-3, "{layer}: {angle} for {expected_angle}");
            }
        }
    }
}
