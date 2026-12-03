// Rendered and source feature queries, symbol queries, and feature extensions.

use std::sync::Arc;

use mln_style::collections::VecSet;
use mln_style::error::Error;
use mln_style::expression::{EvaluationContext, with_geojson_feature};
use mln_style::feature::PropertyMap;
use mln_style::sort;

use super::RenderOrchestrator;
use crate::geo::ScreenCoordinate;
use crate::layer::render_layer::{OnTerrain, RenderLayer};
use crate::placement::PlacedSymbolData;
use crate::query::feature_index::{
    FeatureSelection, Found, QueryGround, QueryLayers, QueryResults, query_screen_geometry, tile_holding,
};
use crate::query::{FeatureExtensionValue, IndexedSubfeature, RenderedQueryOptions, SourceQueryOptions};
use crate::render::terrain::{TerrainElevation, TileGround};
use crate::tile::feature::Feature;
use crate::tile_store::contents::RenderedFeatureQuery;

impl RenderOrchestrator {
    /// Queries the rendered features in `geometry`. `Err` if the query fails
    /// (a malformed tile).
    pub(crate) fn query_rendered_features(
        &mut self,
        geometry: &[ScreenCoordinate],
        options: &RenderedQueryOptions,
    ) -> Result<Vec<Feature>, Error> {
        // A query answers from the layouts that arrived since the update.
        self.receive_tiles();
        let render_layers: Vec<&dyn RenderLayer> = match &options.layer_ids {
            Some(layer_ids) => layer_ids
                .iter()
                .filter_map(|id| self.layer_indexes.get(id))
                .map(|&index| &*self.layers[index])
                .collect(),
            None => self.layers.iter().map(AsRef::as_ref).collect(),
        };
        let mut layers = QueryLayers::default();
        for layer in render_layers {
            layers.entry(layer.id().to_owned()).or_insert(layer);
        }

        self.query_rendered_features_in(geometry, options, &layers)
    }

    /// Adds the symbols of `layers` whose placed shapes `geometry` touches
    /// to `results_by_layer`, but not those that the ground in front of them
    /// hides, over `ground` where the map has terrain.
    fn query_rendered_symbols(
        &self,
        results_by_layer: &mut QueryResults,
        geometry: &[ScreenCoordinate],
        ground: Option<&TerrainElevation>,
        layers: &QueryLayers<'_>,
        options: &RenderedQueryOptions,
    ) -> Result<(), Error> {
        let symbol_layers: QueryLayers<'_> = layers
            .iter()
            .filter(|(_, layer)| layer.base().evaluated_properties.entry().places())
            .map(|(id, layer)| (id.clone(), *layer))
            .collect();

        if symbol_layers.is_empty() {
            return Ok(());
        }
        let index = self.placements.index();
        let shows = |feature: &IndexedSubfeature| {
            let (Some(ground), Some((point, height))) = (ground, feature.stands_at) else {
                return true;
            };
            let Ok(data) = index.query_data(feature.bucket_instance_id) else {
                return true;
            };
            TileGround::new(ground, data.tile_id.to_unwrapped()).visibility(&self.view, point, height) >= 0.5
        };
        let mut rendered_symbols = index.query_rendered(geometry, shows);
        let mut bucket_query_data = Vec::with_capacity(rendered_symbols.len());
        for bucket_instance_id in rendered_symbols.keys() {
            bucket_query_data.push(index.query_data(*bucket_instance_id).map_err(Error::failed)?);
        }
        // Symbols sort only within their bucket, so the buckets go in the
        // order of their tiles for a predictable order of all of them.
        sort::sort_by_key(&mut bucket_query_data, |d| {
            (d.tile_id.canonical.z, d.tile_id.canonical.y, d.tile_id.wrap, d.tile_id.canonical.x)
        });

        for query_data in bucket_query_data {
            let Some(feature_index) = &query_data.feature_index else {
                continue;
            };
            let symbol_features = rendered_symbols.remove(&query_data.bucket_instance_id).unwrap_or_default();
            let selection = FeatureSelection {
                layers: &symbol_layers,
                options,
                global_state: self.global_state.as_deref(),
                tile_id: &query_data.tile_id,
                feature_state: self.tile_store.source(query_data.source).map(|source| &source.info.feature_state),
                world: self.view.world(),
            };
            let bucket_symbols = feature_index.lookup_symbol_features(
                &symbol_features,
                &selection,
                query_data.feature_sort_order.as_ref(),
            )?;

            for (layer_id, features) in bucket_symbols {
                results_by_layer.entry(layer_id).or_default().extend(features);
            }
        }
        Ok(())
    }

    /// Adds what `geometry` hits of what `layers` show other than their
    /// tiles' features ([`Layer::hit_frame`]), as of the last update, over
    /// `ground` where the map has terrain, that the query's filter takes,
    /// placed in a tile that holds each feature's geometry.
    ///
    /// [`Layer::hit_frame`]: crate::layer::Layer::hit_frame
    fn query_frame_hits(
        &self,
        results_by_layer: &mut QueryResults,
        geometry: &[ScreenCoordinate],
        ground: Option<&TerrainElevation>,
        layers: &QueryLayers<'_>,
        options: &RenderedQueryOptions,
    ) {
        let context = EvaluationContext::with_zoom_feature(self.view.zoom(), None)
            .with_global_state(self.global_state.as_deref());
        let mut hits = Vec::new();
        for (id, layer) in layers {
            layer.hit_frame(&self.view, geometry, ground, &mut hits);
            if let Some(filter) = &options.filter {
                hits.retain(|hit| {
                    let feature = hit.to_geojson_feature();
                    let tile = feature.geometry.as_ref().map(tile_holding);
                    let context = context.with_canonical_tile_id(tile.as_ref());
                    with_geojson_feature(&feature, context, |cx| filter.evaluate(cx))
                });
            }
            if hits.is_empty() {
                continue;
            }
            let source = &layer.base().style.base().source;
            for hit in &mut hits {
                source.clone_into(&mut hit.source);
            }
            #[expect(clippy::iter_with_drain, reason = "the next layer reuses `hits`")]
            results_by_layer.entry(id.clone()).or_default().extend(hits.drain(..).map(Found::from));
        }
    }

    fn query_rendered_features_in(
        &self,
        geometry: &[ScreenCoordinate],
        options: &RenderedQueryOptions,
        layers: &QueryLayers<'_>,
    ) -> Result<Vec<Feature>, Error> {
        let mut source_ids: VecSet<String> = VecSet::new();
        let mut filtered_layers = QueryLayers::default();
        for (id, layer) in layers {
            if !layer.needs_rendering() || !layer.supports_zoom(self.zoom_history.last_zoom) {
                continue;
            }
            filtered_layers.insert(id.clone(), *layer);
            source_ids.insert(layer.base().style.base().source.clone());
        }

        let proj_matrix = self.view.projection_matrix_with(self.view.near_z(), false);

        // Over terrain, a layer that drapes is found on the ground the frame
        // drew, where the query's lines of sight meet it. One whose points
        // stand on the ground is found wherever they show, raised, as its
        // hit test decides. The others draw flat, at sea level, and are
        // found there. A 3D layer is found where the lines of sight meet
        // what it draws, which stands on that ground.
        let elevation = self.terrain.ground().map(|ground| &**ground);
        let ground_of = |layer: &dyn RenderLayer| {
            let terrain = layer.terrain();
            let elevation = elevation.filter(|_| terrain != OnTerrain::Flat)?;
            let standing = terrain.stands() && !layer.volume();
            Some(QueryGround { elevation, standing })
        };
        // Traced once for every source. Symbols are found where they were
        // placed, on the screen, so they take the geometry as it is.
        let traced = query_screen_geometry(&self.view, geometry, elevation.is_some());
        let mut results_by_layer = QueryResults::default();
        // Flat, draped, then standing; the 3D layers apart, as their queries
        // reach along the lines of sight.
        let passes = [None, Some(false), Some(true)].into_iter().flat_map(|pass| [(pass, false), (pass, true)]);
        for (pass, volume) in passes {
            let layers: QueryLayers<'_> = filtered_layers
                .iter()
                .filter(|(_, layer)| {
                    ground_of(**layer).map(|ground| ground.standing) == pass && layer.volume() == volume
                })
                .map(|(id, layer)| (id.clone(), *layer))
                .collect();
            if layers.is_empty() {
                continue;
            }
            let ground = pass.and_then(|standing| elevation.map(|elevation| QueryGround { elevation, standing }));
            let query = RenderedFeatureQuery {
                screen: &traced,
                ground,
                view: &self.view,
                layers: &layers,
                options,
                global_state: self.global_state.as_deref(),
                proj_matrix: &proj_matrix,
            };
            for source_id in &source_ids {
                if let Some(source) = self.source_tiles(source_id) {
                    for (layer_id, features) in source.query_rendered_features(&query, volume)? {
                        results_by_layer.entry(layer_id).or_insert(features);
                    }
                }
            }
        }

        self.query_rendered_symbols(&mut results_by_layer, geometry, elevation, &filtered_layers, options)?;
        self.query_frame_hits(&mut results_by_layer, geometry, elevation, &filtered_layers, options);

        let mut result = Vec::new();
        if results_by_layer.is_empty() {
            return Ok(result);
        }

        // The results go from the topmost style layer down, except that the
        // 3D layers' features go nearest the camera first: at each 3D layer's
        // place go those of it and the 3D layers above it, nearest first, until
        // the nearest left is of a 3D layer below it.
        let layers = self.style.as_ref().map(|style| Arc::clone(style.layer_list())).unwrap_or_default();
        let is_volume = |id: &str| filtered_layers.get(id).is_some_and(|layer| layer.volume());
        // The 3D layers' features, by their layer's place, nearest first;
        // those as near as each other in their layers' order.
        let mut volumes: Vec<(usize, &str, Found)> = Vec::new();
        for (index, style_layer) in layers.iter().enumerate().rev() {
            let id = style_layer.id();
            if is_volume(id)
                && let Some(features) = results_by_layer.remove(id)
            {
                volumes.extend(features.into_iter().map(|found| (index, id, found)));
            }
        }
        let distance = |found: &Found| found.distance.unwrap_or(f64::INFINITY);
        sort::sort_by(&mut volumes, |(.., a), (.., b)| distance(a).total_cmp(&distance(b)));
        let mut volumes = volumes.into_iter().peekable();
        let mut push = |id: &str, mut found: Found| {
            id.clone_into(&mut found.feature.layer);
            result.push(found.feature);
        };
        for (index, style_layer) in layers.iter().enumerate().rev() {
            let id = style_layer.id();
            if !filtered_layers.contains_key(id) {
                continue;
            }
            if is_volume(id) {
                while let Some((_, id, found)) = volumes.next_if(|(nearest, ..)| *nearest >= index) {
                    push(id, found);
                }
            } else if let Some(features) = results_by_layer.remove(id) {
                for found in features {
                    push(id, found);
                }
            }
        }

        Ok(result)
    }

    /// A copy of the placed symbols' data (the placement is shared).
    pub(crate) fn placed_symbols_data(&self) -> Vec<PlacedSymbolData> {
        self.placements.placed_symbols_data().to_vec()
    }

    /// Queries the features of the source `source_id`. `Err`: as
    /// [`query_rendered_features`](Self::query_rendered_features).
    pub(crate) fn query_source_features(
        &mut self,
        source_id: &str,
        options: &SourceQueryOptions,
    ) -> Result<Vec<Feature>, Error> {
        self.receive_tiles();
        let Some(source) = self.source_tiles(source_id) else {
            return Ok(Vec::new());
        };

        source.query_source_features(options, self.global_state.as_deref(), self.view.world())
    }

    /// Queries a feature extension of the source `source_id`; a null value
    /// for a source the style doesn't have.
    pub(crate) fn query_feature_extensions(
        &self,
        source_id: &str,
        feature: &Feature,
        extension: &str,
        extension_field: &str,
        args: Option<&PropertyMap>,
    ) -> Result<FeatureExtensionValue, Error> {
        match self.render_sources.get(source_id) {
            Some(source) => source.query_feature_extensions(feature, extension, extension_field, args),
            None => Ok(FeatureExtensionValue::default()),
        }
    }
}
