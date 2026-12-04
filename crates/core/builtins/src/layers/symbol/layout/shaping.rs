use std::sync::Arc;

use mln_engine::text::atlas::ImagePositions;
use mln_engine::text::constants::ONE_EM;
use mln_engine::text::glyph::{GlyphFont, GlyphPositions, Shaping};
use mln_engine::text::shaping::{PositionedIcon, ShapingOptions, anchor_justification, shape_text};
use mln_engine::text::tagged_string::SectionIndex;
use mln_engine::text::{ShapeResults, ShapedText, TaggedString, starts_right_to_left};
use mln_style::layers::symbol_layer_properties::SymbolLayoutProperties;
use mln_style::types::{
    AnchorOffsetPair, SymbolAnchorType, SymbolPlacementType, TextJustifyType, TextRotationAlignmentType,
    TextVariableAnchorType, TextWritingModeType, VariableAnchorOffsetCollection,
};
use mln_style::{StyleValue as _, i18n};

use super::{SymbolLayout, evaluate_size, feature_context};
use crate::layers::symbol::feature::SymbolFeature;
use crate::layers::symbol::instance::{Justification, ShapedTextOrientations};

// The radial offset is to the edge of the text box. In the horizontal
// direction, the edge of the text box is where glyphs start. But in the
// vertical direction, the glyphs appear to "start" at the baseline. We don't
// actually load baseline data, but we assume an offset of ONE_EM - 17, as
// the shaping does.
const BASELINE_OFFSET: f32 = 7.0;

fn evaluate_radial_offset(anchor: SymbolAnchorType, radial_offset: f32) -> [f32; 2] {
    let mut result = [0.0_f32, 0.0_f32];
    let radial_offset = mln_style::math::fmaxf(radial_offset, 0.0); // Ignore negative offset.
    // Solve for r where r^2 + r^2 = radial_offset^2.
    let hypotenuse = radial_offset / std::f32::consts::SQRT_2;

    match anchor {
        SymbolAnchorType::TopRight | SymbolAnchorType::TopLeft => result[1] = hypotenuse - BASELINE_OFFSET,
        SymbolAnchorType::BottomRight | SymbolAnchorType::BottomLeft => result[1] = -hypotenuse + BASELINE_OFFSET,
        SymbolAnchorType::Bottom => result[1] = -radial_offset + BASELINE_OFFSET,
        SymbolAnchorType::Top => result[1] = radial_offset - BASELINE_OFFSET,
        _ => {}
    }

    match anchor {
        SymbolAnchorType::TopRight | SymbolAnchorType::BottomRight => result[0] = -hypotenuse,
        SymbolAnchorType::TopLeft | SymbolAnchorType::BottomLeft => result[0] = hypotenuse,
        SymbolAnchorType::Left => result[0] = radial_offset,
        SymbolAnchorType::Right => result[0] = -radial_offset,
        _ => {}
    }

    result
}

fn evaluate_variable_offset(anchor: SymbolAnchorType, offset: Option<[f32; 2]>, radial_offset: f32) -> [f32; 2] {
    let Some(mut offset) = offset else {
        return evaluate_radial_offset(anchor, radial_offset);
    };
    let mut result = [0.0_f32, 0.0_f32];
    offset[0] = offset[0].abs();
    offset[1] = offset[1].abs();

    match anchor {
        SymbolAnchorType::TopRight | SymbolAnchorType::TopLeft | SymbolAnchorType::Top => {
            result[1] = offset[1] - BASELINE_OFFSET;
        }
        SymbolAnchorType::BottomRight | SymbolAnchorType::BottomLeft | SymbolAnchorType::Bottom => {
            result[1] = -offset[1] + BASELINE_OFFSET;
        }
        SymbolAnchorType::Center | SymbolAnchorType::Left | SymbolAnchorType::Right => {}
    }

    match anchor {
        SymbolAnchorType::TopRight | SymbolAnchorType::BottomRight | SymbolAnchorType::Right => {
            result[0] = -offset[0];
        }
        SymbolAnchorType::TopLeft | SymbolAnchorType::BottomLeft | SymbolAnchorType::Left => {
            result[0] = offset[0];
        }
        SymbolAnchorType::Center | SymbolAnchorType::Top | SymbolAnchorType::Bottom => {}
    }

    result
}

/// What `prepare_symbols` made of a feature: its text shaped and its icon
/// placed in the image atlas.
pub(super) struct ShapedFeature {
    pub(super) text: ShapedTextOrientations,
    pub(super) icon: Option<PositionedIcon>,
    pub(super) text_offset: [f32; 2],
    /// `text-size` and `icon-size` a zoom level up, which size the symbols'
    /// collision boxes.
    pub(super) text_size: f32,
    pub(super) icon_size: f32,
}

impl SymbolLayout {
    /// The feature's variable anchors and offsets, from either
    /// `text-variable-anchor` or `text-variable-anchor-offset`, with the
    /// offsets converted from ems to pixels.
    pub(super) fn text_variable_anchor_offset(
        &self,
        feature: &SymbolFeature,
    ) -> Option<VariableAnchorOffsetCollection> {
        let zoom = self.zoom;
        let (canonical, world) = (&self.canonical_id, &self.world);
        // If style specifies text-variable-anchor-offset, just return it
        if !self.text_variable_anchor_offset.is_undefined() {
            let variable_anchor_offset =
                self.layout.text_variable_anchor_offset.evaluate(&feature_context(zoom, feature, canonical, world));
            if variable_anchor_offset.is_empty() {
                return None;
            }
            let mut anchor_offsets = Vec::with_capacity(variable_anchor_offset.len());
            // Convert offsets from EM to PX, and apply baseline shift
            for anchor_offset in &variable_anchor_offset {
                let mut variable_text_offset = [anchor_offset.offset[0] * ONE_EM, anchor_offset.offset[1] * ONE_EM];
                match anchor_offset.anchor_type {
                    SymbolAnchorType::TopRight | SymbolAnchorType::TopLeft | SymbolAnchorType::Top => {
                        variable_text_offset[1] -= BASELINE_OFFSET;
                    }
                    SymbolAnchorType::BottomRight | SymbolAnchorType::BottomLeft | SymbolAnchorType::Bottom => {
                        variable_text_offset[1] += BASELINE_OFFSET;
                    }
                    SymbolAnchorType::Center | SymbolAnchorType::Left | SymbolAnchorType::Right => {}
                }
                anchor_offsets
                    .push(AnchorOffsetPair { anchor_type: anchor_offset.anchor_type, offset: variable_text_offset });
            }
            return Some(VariableAnchorOffsetCollection::new(anchor_offsets));
        }

        let variable_text_anchor: Vec<TextVariableAnchorType> =
            self.layout.text_variable_anchor.evaluate(&feature_context(zoom, feature, canonical, world));
        if variable_text_anchor.is_empty() {
            return None;
        }
        let (variable_text_offset, radial_offset) = if self.text_radial_offset.is_undefined() {
            let text_offset = self.layout.text_offset.evaluate(&feature_context(zoom, feature, canonical, world));
            (Some([text_offset[0] * ONE_EM, text_offset[1] * ONE_EM]), 0.0)
        } else {
            let radial_offset =
                self.layout.text_radial_offset.evaluate(&feature_context(zoom, feature, canonical, world));
            (None, radial_offset * ONE_EM)
        };

        let anchor_offset_pairs = variable_text_anchor
            .into_iter()
            .map(|anchor| AnchorOffsetPair {
                anchor_type: anchor,
                offset: evaluate_variable_offset(anchor, variable_text_offset, radial_offset),
            })
            .collect();
        Some(VariableAnchorOffsetCollection::new(anchor_offset_pairs))
    }

    /// Applies the shaping of the text that font files draw,
    /// before `prepare_symbols`.
    pub(super) fn finalize_symbols(&mut self, results: &ShapeResults) {
        let unshaped = Arc::new(ShapedText::default());
        for feature in &mut self.features {
            if feature.geometry().is_empty() {
                continue;
            }

            let Some(formatted_text) = &feature.formatted_text else {
                continue;
            };
            if !formatted_text.has_font_sections() || formatted_text.is_shaped() {
                continue;
            }

            let mut shaped_string = TaggedString::default();

            let sections = formatted_text.sections();
            let style_text = formatted_text.styled_text();

            let mut sub_string: Vec<char> = Vec::new();
            let mut section_index = style_text.styles.first().copied().unwrap_or(0);

            let apply_sub_string =
                |sub_string: &[char], section_index: SectionIndex, shaped_string: &mut TaggedString| {
                    if sub_string.is_empty() {
                        return;
                    }
                    let section = &sections[section_index as usize];
                    if let Some(image_id) = &section.image_id {
                        shaped_string.add_image_section(image_id, section.vertical_align);
                    } else if section.font == GlyphFont::FontPBF {
                        shaped_string.add_text_section(sub_string, section.clone());
                    } else {
                        let shaped = results
                            .get(&section.font_stack)
                            .and_then(|types| types.get(&section.font))
                            .and_then(|strings| strings.get(sub_string))
                            .unwrap_or(&unshaped);

                        shaped_string.add_shaped_section(shaped, starts_right_to_left(sub_string), section.clone());
                    }
                };

            for (ch, sec) in style_text.text.iter().zip(style_text.styles.iter()) {
                if section_index != *sec {
                    apply_sub_string(&sub_string, section_index, &mut shaped_string);

                    sub_string.clear();
                    section_index = *sec;
                }

                sub_string.push(*ch);
            }

            apply_sub_string(&sub_string, section_index, &mut shaped_string);

            shaped_string.set_unshaped_text(style_text.text.clone());
            feature.formatted_text = Some(shaped_string);
        }

        self.has_font_text = false;
    }

    /// Prepares the symbols once their glyphs and images are available.
    pub(super) fn prepare_symbols(&mut self, glyphs: &GlyphPositions, icons: &ImagePositions) {
        let layout = Arc::clone(&self.layout);
        let zoom = self.zoom;
        let canonical = self.canonical_id;
        let world = self.world.clone();
        let is_point_placement = *layout.symbol_placement.uniform() == SymbolPlacementType::Point;
        let text_along_line =
            *layout.text_rotation_alignment.uniform() != TextRotationAlignmentType::Viewport && !is_point_placement;

        let mut features = std::mem::take(&mut self.features);
        for (feature_index, feature) in features.iter_mut().enumerate() {
            if feature.geometry().is_empty() {
                continue;
            }

            let mut shaped_text_orientations = ShapedTextOrientations::default();
            let mut shaped_icon: Option<PositionedIcon> = None;
            let mut text_offset = [0.0_f32, 0.0_f32];
            let layout_text_size = evaluate_size(
                &self.text_size,
                &feature_context(zoom + 1.0, feature, &canonical, &world),
                SymbolLayoutProperties::Defaults::text_size(),
            );
            let layout_text_size_at_bucket_zoom_level = evaluate_size(
                &self.text_size,
                &feature_context(zoom, feature, &canonical, &world),
                SymbolLayoutProperties::Defaults::text_size(),
            );
            let layout_icon_size = evaluate_size(
                &self.icon_size,
                &feature_context(zoom + 1.0, feature, &canonical, &world),
                SymbolLayoutProperties::Defaults::icon_size(),
            );
            let shaping_text_size =
                if layout_text_size > 0.0 { layout_text_size } else { layout_text_size_at_bucket_zoom_level };
            let shaping_bucket_text_size = if layout_text_size_at_bucket_zoom_level > 0.0 {
                layout_text_size_at_bucket_zoom_level
            } else {
                shaping_text_size
            };

            if let Some(text) = feature.formatted_text.as_ref()
                && shaping_text_size > 0.0
            {
                let line_height = *layout.text_line_height.uniform() * ONE_EM;
                let spacing = if i18n::allows_letter_spacing(text.logical_text()) {
                    layout.text_letter_spacing.evaluate(&feature_context(zoom, feature, &canonical, &world)) * ONE_EM
                } else {
                    0.0
                };
                let max_width = if is_point_placement {
                    layout.text_max_width.evaluate(&feature_context(zoom, feature, &canonical, &world)) * ONE_EM
                } else {
                    // A label along a line stays on one line.
                    f32::INFINITY
                };

                let variable_anchor_offsets = self.text_variable_anchor_offset(feature);
                let text_anchor = layout.text_anchor.evaluate(&feature_context(zoom, feature, &canonical, &world));
                if variable_anchor_offsets.as_ref().is_none_or(VariableAnchorOffsetCollection::is_empty) {
                    // Layers with variable anchors use the
                    // `text-radial-offset` property and the [x, y] offset
                    // vector is calculated at placement time instead of
                    // layout time
                    let radial_offset =
                        layout.text_radial_offset.evaluate(&feature_context(zoom, feature, &canonical, &world));
                    if radial_offset > 0.0 {
                        // The style spec says don't use `text-offset` and
                        // `text-radial-offset` together but doesn't actually
                        // specify what happens if you use both. We go with
                        // the radial offset.
                        text_offset = evaluate_radial_offset(text_anchor, radial_offset * ONE_EM);
                    } else {
                        let offset = layout.text_offset.evaluate(&feature_context(zoom, feature, &canonical, &world));
                        text_offset = [offset[0] * ONE_EM, offset[1] * ONE_EM];
                    }
                }
                let mut text_justify = if text_along_line {
                    TextJustifyType::Center
                } else {
                    layout.text_justify.evaluate(&feature_context(zoom, feature, &canonical, &world))
                };

                let allow_vertical_placement = self.allow_vertical_placement;
                let apply_shaping = |formatted_text: &TaggedString,
                                     writing_mode: TextWritingModeType,
                                     anchor: SymbolAnchorType,
                                     justify: TextJustifyType,
                                     offset: &[f32; 2]|
                 -> Shaping {
                    let options = ShapingOptions {
                        max_width,
                        line_height,
                        anchor,
                        justify,
                        spacing,
                        offset: *offset,
                        writing_mode,
                        allow_vertical_placement,
                        text_size: shaping_text_size,
                        text_size_at_bucket_zoom: shaping_bucket_text_size,
                    };
                    shape_text(formatted_text, &options, glyphs, icons)
                };

                let Some(formatted_text) = feature.formatted_text.as_mut() else {
                    continue;
                };

                // If this layer uses text-variable-anchor, generate shapings
                // for all justification possibilities.
                if !text_along_line
                    && let Some(variable_anchor_offsets) = variable_anchor_offsets.as_ref().filter(|v| !v.is_empty())
                {
                    let mut justifications: Vec<TextJustifyType> = Vec::new();
                    if text_justify == TextJustifyType::Auto {
                        for anchor_offset in variable_anchor_offsets {
                            justifications.push(anchor_justification(anchor_offset.anchor_type));
                        }
                    } else {
                        justifications.push(text_justify);
                    }
                    for justification in justifications.into_iter().filter_map(Justification::of) {
                        if !shaped_text_orientations.get(justification).is_empty() {
                            continue;
                        }
                        // If using text-variable-anchor for the layer, we use
                        // a center anchor for all shapings and apply the
                        // offsets for the anchor in the placement step.
                        let shaping = apply_shaping(
                            formatted_text,
                            TextWritingModeType::Horizontal,
                            SymbolAnchorType::Center,
                            justification.into(),
                            &text_offset,
                        );
                        if !shaping.is_empty() {
                            let single = shaping.lines.len() == 1;
                            *shaped_text_orientations.get_mut(justification) = shaping;
                            if single {
                                shaped_text_orientations.single_line = true;
                                break;
                            }
                        }
                    }
                } else {
                    if text_justify == TextJustifyType::Auto {
                        text_justify = anchor_justification(text_anchor);
                    }

                    // Horizontal point or line label.
                    let shaping = apply_shaping(
                        formatted_text,
                        TextWritingModeType::Horizontal,
                        text_anchor,
                        text_justify,
                        &text_offset,
                    );
                    if !shaping.is_empty() {
                        *shaped_text_orientations.get_mut(Justification::Right) = shaping;
                    }

                    // Verticalized line label.
                    if text_along_line && formatted_text.allows_vertical_writing_mode() {
                        formatted_text.verticalize_punctuation();
                        shaped_text_orientations.vertical = apply_shaping(
                            formatted_text,
                            TextWritingModeType::Vertical,
                            text_anchor,
                            text_justify,
                            &text_offset,
                        );
                    }
                }

                // Vertical point label shaping where the layer allows vertical
                // placement. Vertical POI label placement targets vertical
                // scripts, so Left justification is used.
                if allow_vertical_placement && formatted_text.allows_vertical_writing_mode() {
                    formatted_text.verticalize_punctuation();
                    shaped_text_orientations.vertical = apply_shaping(
                        formatted_text,
                        TextWritingModeType::Vertical,
                        text_anchor,
                        TextJustifyType::Left,
                        &text_offset,
                    );
                }
            }

            if let Some(icon) = &feature.icon
                && let Some(image) = icons.get(icon.id())
            {
                shaped_icon = Some(PositionedIcon::new(
                    image,
                    layout.icon_offset.evaluate(&feature_context(zoom, feature, &canonical, &world)),
                    layout.icon_anchor.evaluate(&feature_context(zoom, feature, &canonical, &world)),
                ));
                if image.pixel_ratio != self.pixel_ratio || layout.icon_rotate.constant_or(&1.0) != 0.0 {
                    self.icons_need_linear = true;
                }
            }

            let text = shaped_text_orientations.any_horizontal();
            self.icons_in_text |= text.is_some_and(|text| text.icons_in_text);
            if text.is_some() || shaped_icon.is_some() {
                let shaped = ShapedFeature {
                    text: shaped_text_orientations,
                    icon: shaped_icon,
                    text_offset,
                    text_size: shaping_text_size,
                    icon_size: layout_icon_size,
                };
                self.add_feature(feature_index, feature, shaped, icons);
            }
        }
        self.features = features;

        self.compare_text.clear();
    }
}
