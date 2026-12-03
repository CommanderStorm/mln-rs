use mln_engine::draw::ground::{FrameGround, StandingDraw};
use mln_engine::draw::projection::{TileTransform, globe_extrude_scale, tile_projection};
use mln_engine::draw::{
    Draw, Draws, LayerFrame, MeshDesc, RenderPass, RenderTile, Textures, VertexBinding, refresh_paint_attributes,
};
use mln_engine::layer::binders::PaintBinders as _;
use mln_engine::layer::{
    EvaluateCx, EvaluatedLayer, Evaluation, Features, FrameTile, Hit, Layer, LayerValues, OnTerrain, PrepareCx,
    QueryRegion, TileCx, TileData, bucket_indexes, bucket_vertices, paint_vertices,
};
use mln_engine::tile::OverscaledTileID;
use mln_gfx::shaders::layer_ubo::ProjectionUBO;
use mln_gfx::{ColorMode, CullFaceMode, DrawMode};
use mln_style::color::Color;
use mln_style::expression::EvaluationContext;
use mln_style::geometry::Point;
use mln_style::layers::Circle;
use mln_style::types::{AlignmentType, CirclePitchScaleType};

use crate::layers::circle::bucket::{CircleBinders, CircleLayoutVertex};
use crate::layers::circle::layout::CircleLayout;
use crate::layers::circle::programs;
use crate::layers::circle::ubo::{CircleDrawableUBO, CircleEvaluatedPropsUBO};
use crate::layers::segments::SegmentBase;

/// The slots of the programs' textures that the draws bind.
const GROUND_DEPTH_SLOT: usize = programs::CIRCLE.texture_slot("ground_depth");

/// The pass the layer's draws draw in.
const RENDER_PASS: RenderPass = RenderPass::TRANSLUCENT;

// query
/// Where `p`, in tile units, `elevation` meters up, shows in the view of
/// `region`, in whole pixels from its bottom left.
fn project_point(region: &QueryRegion<'_>, p: Point<f64>, elevation: f64) -> mln_style::feature::GeometryCoordinate {
    let pos = region.viewport_point(p, elevation);
    mln_style::feature::GeometryCoordinate::new(pos.x as i16, pos.y as i16)
}

/// `screen`, points from the top left of a view of `size`, in pixels from
/// its bottom left.
fn viewport_geometry(
    screen: &[mln_engine::geo::ScreenCoordinate],
    size: mln_style::size::Size,
) -> mln_style::feature::GeometryCoordinates {
    let height = f64::from(size.height);
    screen.iter().map(|p| mln_style::feature::GeometryCoordinate::new(p.x as i16, (height - p.y) as i16)).collect()
}

pub(crate) struct RenderCircleLayer;

impl RenderCircleLayer {
    /// The block of the draw of `tile_id`, whose bucket's binders are
    /// `binders`, with the layer's values `layer`: its matrix, the scales of
    /// its circles' extrusion, and the interpolation of the layer's values;
    /// and its projection.
    fn uniforms(
        layer: &EvaluatedLayer<Circle>,
        tile_id: &OverscaledTileID,
        binders: &CircleBinders,
        frame: &LayerFrame<'_>,
    ) -> (CircleDrawableUBO, ProjectionUBO) {
        let evaluated = &layer.paint;
        let zoom = frame.view.zoom() as f32;
        let tile_id = tile_id.to_unwrapped();
        let projection = tile_projection(
            &tile_id,
            frame,
            TileTransform {
                translate: *evaluated.circle_translate.uniform(),
                anchor: *evaluated.circle_translate_anchor.uniform(),
                ..TileTransform::NONE
            },
        );

        let pitch_with_map = *evaluated.circle_pitch_alignment.uniform() == AlignmentType::Map;
        let pixels_to_tile_units = tile_id.pixels_to_tile_units(1.0, zoom);
        let draw_ubo = CircleDrawableUBO {
            matrix: projection.fallback_matrix.as_mat4().to_cols_array(),
            extrude_scale: if pitch_with_map {
                [pixels_to_tile_units, pixels_to_tile_units]
            } else {
                frame.pixels_to_gl_units
            },
            color_t: binders.circle_color.interpolation_factor(zoom),
            radius_t: binders.circle_radius.interpolation_factor(zoom),
            blur_t: binders.circle_blur.interpolation_factor(zoom),
            opacity_t: binders.circle_opacity.interpolation_factor(zoom),
            stroke_color_t: binders.circle_stroke_color.interpolation_factor(zoom),
            stroke_width_t: binders.circle_stroke_width.interpolation_factor(zoom),
            stroke_opacity_t: binders.circle_stroke_opacity.interpolation_factor(zoom),
            globe_extrude_scale: globe_extrude_scale(frame.view, &tile_id),
            pad2: 0.0,
            pad3: 0.0,
        };
        (draw_ubo, projection.ubo())
    }

    /// The block of the layer's values that its draws share.
    fn props(layer: &EvaluatedLayer<Circle>) -> CircleEvaluatedPropsUBO {
        let evaluated = &layer.paint;
        CircleEvaluatedPropsUBO {
            color: evaluated.circle_color.uniform().to_premultiplied(),
            stroke_color: evaluated.circle_stroke_color.uniform().to_premultiplied(),
            radius: *evaluated.circle_radius.uniform(),
            blur: *evaluated.circle_blur.uniform(),
            opacity: *evaluated.circle_opacity.uniform(),
            stroke_width: *evaluated.circle_stroke_width.uniform(),
            stroke_opacity: *evaluated.circle_stroke_opacity.uniform(),
            scale_with_map: i32::from(*evaluated.circle_pitch_scale.uniform() == CirclePitchScaleType::Map),
            pitch_with_map: i32::from(*evaluated.circle_pitch_alignment.uniform() == AlignmentType::Map),
            pad1: 0.0,
        }
    }
}

impl Layer for RenderCircleLayer {
    type Style = Circle;
    type Input = Features<CircleLayout>;

    fn query_radius(data: TileData<'_, RenderCircleLayer>, layer: &EvaluatedLayer<Circle>) -> f32 {
        data.bucket.query_radius(layer)
    }
    type Tile = StandingDraw;

    const TERRAIN: OnTerrain = OnTerrain::Stands { hides_behind_ground: true };

    fn new(_values: &LayerValues<Circle>) -> Self {
        RenderCircleLayer
    }

    fn evaluate(&mut self, cx: EvaluateCx<'_, Self>) -> Evaluation {
        let evaluated = &cx.evaluated.paint;
        if (evaluated.circle_radius.constant_or(&1.0) > 0.0 || evaluated.circle_stroke_width.constant_or(&1.0) > 0.0)
            && (evaluated.circle_color.constant_or(&Color::black()).alpha() > 0.0
                || evaluated.circle_stroke_color.constant_or(&Color::black()).alpha() > 0.0)
            && (evaluated.circle_opacity.constant_or(&1.0) > 0.0
                || evaluated.circle_stroke_opacity.constant_or(&1.0) > 0.0)
        {
            Evaluation::TRANSLUCENT
        } else {
            Evaluation::NONE
        }
    }

    /// The draw of a tile's circles.
    fn tile(
        &mut self,
        cx: &mut TileCx<'_, '_, Self>,
        tile: FrameTile<'_, RenderCircleLayer>,
        _data: TileData<'_, RenderCircleLayer>,
        _previous: Option<StandingDraw>,
    ) -> Option<StandingDraw> {
        let render_data = tile.data_for_pass(RENDER_PASS)?;
        let bucket = render_data.bucket;
        let binders = bucket.paint_property_binders.get(&cx.base.style.base().id)?;
        let geometry = render_data.geometry();
        if bucket.vertices.is_empty() {
            return None;
        }
        let (vertices, indexes) =
            (bucket_vertices(geometry, &bucket.vertices)?, bucket_indexes(geometry, &bucket.triangles)?);
        let res = &mut cx.res;
        let buffer = &binders.interleaved_vertex_buffer;
        let paint = paint_vertices(res, geometry, buffer, binders.depends_on_feature_state());
        let paint = binders.paint(&cx.values.evaluated.paint, paint.as_ref());
        let vertex_count = if bucket.segments.is_empty() { 0 } else { bucket.vertices.len() };
        let shader = res.shader_key(&programs::CIRCLE, paint.uniforms, cx.base.projection_variant);
        let mesh = res.mesh(MeshDesc {
            shader,
            color_mode: ColorMode::alpha_blended(),
            cull_face_mode: CullFaceMode::disabled(),
            mode: DrawMode::Triangles(),
            vertices: [VertexBinding::of::<CircleLayoutVertex>(&vertices)].into_iter().chain(paint.vertices).collect(),
            vertex_count,
            instances: None,
            indexes,
            ranges: bucket.segments.iter().map(SegmentBase::range).collect(),
            textures: Textures::default(),
        });
        Some(StandingDraw::new(mesh))
    }

    /// Pushes the frame's draws of the layer, one of each of its tiles.
    fn prepare(
        &mut self,
        cx: &mut PrepareCx<'_, '_, Self>,
        render_tiles: &[FrameTile<'_, RenderCircleLayer>],
        out: &mut Draws,
    ) {
        let layer_id = cx.base.style.base().id.as_str();
        let layer = &*cx.values.evaluated;
        let evaluated = &layer.paint;
        // Over terrain, the circles stand on the frame's ground and hide
        // behind it.
        let ground = cx.frame.ground.as_deref();
        for tile in render_tiles {
            let tile_id = tile.id();
            let Some(render_data) = tile.data_for_pass(RENDER_PASS) else {
                continue;
            };
            let bucket = render_data.bucket;
            let Some(binders) = bucket.paint_property_binders.get(layer_id) else {
                continue;
            };
            let Some(mut entry) = cx.tiles.entry(&tile_id) else {
                continue;
            };
            // The draw's attributes read the bucket's vertices in the
            // context's store, which upload again when they change.
            let changes = entry.take_changes();
            let Some(draw) = entry.value.as_mut() else {
                continue;
            };
            let res = &mut cx.res;
            refresh_paint_attributes(&draw.mesh, res, changes, |res| {
                let geometry = render_data.geometry();
                let buffer = &binders.interleaved_vertex_buffer;
                let paint = paint_vertices(res, geometry, buffer, binders.depends_on_feature_state());
                binders.paint(evaluated, paint.as_ref()).vertices
            });
            draw.stand(res, ground, tile_id.to_unwrapped(), "ground_height", &bucket.centers);
            draw.mesh.set_texture(res, GROUND_DEPTH_SLOT, ground.and_then(FrameGround::depth));
            let (draw_ubo, projection) = Self::uniforms(layer, &tile_id, binders, cx.frame);
            // The draws keep the order they're pushed in, the tiles'.
            out.main().push_at(&draw.mesh, tile_id, &projection, Draw::DEFAULT, draw_ubo);
        }
        out.main().block(&Self::props(layer));
    }

    // query
    fn hit(
        &self,
        values: &LayerValues<Circle>,
        region: &QueryRegion<'_>,
        feature: &dyn mln_style::feature::GeometryTileFeature,
        geometry: &mln_style::feature::GeometryCollection,
        feature_state: &mln_style::feature::FeatureState,
    ) -> Hit {
        let QueryRegion { geometry: query_geometry, screen, ground, view, projector, pixels_to_tile_units, .. } =
            *region;
        let zoom = view.zoom();
        let evaluated = &values.evaluated.paint;
        let translate = *evaluated.circle_translate.uniform();
        let anchor = *evaluated.circle_translate_anchor.uniform();
        // Translate query geometry
        let translated = mln_engine::query::translate_query_geometry(
            query_geometry,
            translate,
            anchor,
            view.angle() as f32,
            pixels_to_tile_units,
        );
        let translated_query_geometry = translated.as_ref().unwrap_or(query_geometry);

        // Evaluate functions
        let radius = evaluated.circle_radius.evaluate(&EvaluationContext::with_zoom_feature_state(
            zoom,
            Some(feature),
            Some(feature_state),
        ));
        let stroke = evaluated.circle_stroke_width.evaluate(&EvaluationContext::with_zoom_feature_state(
            zoom,
            Some(feature),
            Some(feature_state),
        ));
        let size = radius + stroke;

        // For pitch-alignment: map, compare feature geometry to query geometry in
        // the plane of the tile Otherwise, compare geometry in the plane of the
        // viewport A circle with fixed scaling relative to the viewport gets larger
        // in tile space as it moves into the distance A circle with fixed scaling
        // relative to the map gets smaller in viewport space as it moves into the
        // distance
        //
        // Over terrain, a circle stands at the height of the ground under its
        // center: aligned with the map, it lies in the plane at that height,
        // where the query's lines of sight meet it; aligned with the
        // viewport, it shows where it draws, which the query's screen points
        // test, wherever their lines of sight meet the ground.
        let align_with_map = *evaluated.circle_pitch_alignment.uniform() == AlignmentType::Map;
        let projected;
        let viewport_query_geometry = if align_with_map {
            translated_query_geometry
        } else {
            projected = if ground.is_some() {
                viewport_geometry(screen, view.size())
            } else {
                let tile_point =
                    |p: &mln_style::feature::GeometryCoordinate| Point::new(f64::from(p.x), f64::from(p.y));
                translated_query_geometry.iter().map(|p| project_point(region, tile_point(p), 0.0)).collect()
            };
            &projected
        };
        let transformed_size = if align_with_map { size * pixels_to_tile_units } else { size };

        // The shader hides a circle whose center the horizon covers where it
        // draws it: translated, and through the projection as blended. The
        // query finds none there either.
        // That test traces the ground, so it runs only for a point whose
        // outline meets the query.
        let drawn_translation = RenderTile::tile_unit_translation(projector.tile_id(), translate, anchor, view);
        let pitch_scale = *evaluated.circle_pitch_scale.uniform();
        let pitch_alignment = *evaluated.circle_pitch_alignment.uniform();
        for ring in geometry.iter() {
            for point in ring {
                let elevation = region.ground_height(*point);
                let drawn = Point::new(
                    f64::from(f32::from(point.x) + drawn_translation[0]),
                    f64::from(f32::from(point.y) + drawn_translation[1]),
                );
                let plane;
                let transformed_query_geometry = if align_with_map && ground.is_some() {
                    plane = region.plane_geometry(elevation, translate, anchor);
                    &plane
                } else {
                    viewport_query_geometry
                };
                let transformed_point = if align_with_map {
                    *point
                } else if ground.is_some() {
                    project_point(region, drawn, elevation)
                } else {
                    project_point(region, Point::new(f64::from(point.x), f64::from(point.y)), 0.0)
                };
                // On the globe, a circle aligned with the map draws the same
                // size everywhere, which spans more tile units away from the
                // equator.
                let size = if align_with_map {
                    transformed_size * projector.map_aligned_scale_at(&drawn) as f32
                } else {
                    transformed_size
                };
                let adjusted_size = region.pitch_scaled_size(size, *point, elevation, pitch_scale, pitch_alignment);

                if mln_engine::geo::intersection_tests::polygon_intersects_buffered_point(
                    transformed_query_geometry,
                    transformed_point,
                    adjusted_size,
                ) && region.shows(drawn, elevation)
                {
                    return Hit::InPlace;
                }
            }
        }

        Hit::Miss
    }
}
