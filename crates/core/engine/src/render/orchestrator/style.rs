// Style diffing, layer/source evaluation, tile updates, and placement.

use std::sync::Arc;
use std::time::Duration;

use mln_style::collections::VecSet;
use mln_style::constants::DEFAULT_TRANSITION_DURATION;
use mln_style::diff::{ItemChanges, LayerChange, LayerChanges};
use mln_style::expression::{CameraContext, Dependency, GlobalStateMap, host_function_refs_intersect};
use mln_style::hash::{HashMap, HashSet};
use mln_style::image::StyleImage;
use mln_style::layer::{ErasedLayerStyle, SourceKind};
use mln_style::time::Instant;
use mln_style::{
    GlobalStateChange, Layer, LayerList, PropertyEvaluationParameters, Source, Style, TransitionOptions,
    TransitionParameters, layer,
};
use smallvec::SmallVec;

use super::{RenderOrchestrator, SourceContents, layer_source_id};
use crate::layer::layer_drawing::ChangedBuckets;
use crate::layer::render_layer::{FrameSourceTiles, LayerUpdateParameters, RenderLayer};
use crate::map::MapMode;
use crate::render::frame::Frame;
use crate::render::update_parameters::{HostExpressionEpochs, UpdateParameters};
use crate::source::render_source::{self, RenderSource, RenderTileParameters, TileOrder};
use crate::tile_store::tile_parameters::TileParameters;
use crate::{Registry, log_target};

/// The keys whose values differ between two global state snapshots. Values
/// of unchanged keys are copied verbatim between snapshots, so exact
/// equality is sufficient here.
fn diff_global_state_keys(previous: &GlobalStateMap, current: &GlobalStateMap) -> VecSet<String> {
    let mut keys = VecSet::new();
    for (key, value) in current {
        match previous.get(key) {
            Some(prev) if prev == value => {}
            _ => {
                keys.insert(key.clone());
            }
        }
    }
    for key in previous.keys() {
        if !current.contains_key(key) {
            keys.insert(key.clone());
        }
    }
    keys
}

fn ptr_eq_option<T: ?Sized>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Whether `layer` is visible and within its zoom range at `zoom`.
fn is_visible_at(layer: &dyn RenderLayer, zoom: f64) -> bool {
    layer.base().style.base().visibility != mln_style::types::VisibilityType::None && layer.supports_zoom(zoom)
}

/// The render layer of the layer `style`, from its type in `registry`. A
/// type that the registry lacks breaks the contract that a map and its
/// renderer register alike; the layer isn't drawn.
fn create_render_layer(registry: &Registry, style: &Arc<dyn ErasedLayerStyle>) -> Option<Box<dyn RenderLayer>> {
    let name = style.info().name;
    let render_layer = registry.layer_type(name).and_then(|layer_type| layer_type.create_render_layer(style));
    debug_assert!(render_layer.is_some(), "the renderer's registry has no layer type '{name}'");
    if render_layer.is_none() {
        tracing::error!(target: log_target::RENDER, name, "No render layer for the layer type");
    }
    render_layer
}

/// How an update evaluates and transitions the layers, the light and the
/// sky.
pub(super) struct FrameClock {
    /// Whether the map is continuous; a still image doesn't transition.
    pub(super) continuous: bool,
    zoom_changed: bool,
    camera_changed: bool,
    host_changed: bool,
    /// Host-dependent function names invalidated in this update, or `None` for all.
    invalidated_host_functions: Option<Arc<VecSet<String>>>,
    global_state_changed: bool,
    /// The global state keys whose values changed, if the update knows them.
    changed_global_state_keys: Option<Arc<VecSet<String>>>,
    /// How a layer added in this update transitions: from nothing.
    added_layer_transition: TransitionParameters,
    /// How a changed layer, light or sky transitions.
    transition: TransitionParameters,
    /// How the values that read a changed global state key transition,
    /// where nothing else changed.
    global_state_transition: Option<TransitionParameters>,
    evaluation: PropertyEvaluationParameters,
}

fn camera_context(view: &crate::camera::View) -> CameraContext {
    let camera = view.camera();
    let size = view.size();
    CameraContext {
        zoom: camera.zoom,
        bearing: camera.bearing,
        pitch: camera.pitch,
        roll: camera.roll,
        field_of_view: camera.fov,
        center: camera.center,
        center_altitude: camera.center_altitude,
        viewport_width: f64::from(size.width),
        viewport_height: f64::from(size.height),
        meters_per_pixel: view.meters_per_pixel_at(&camera.center),
        is_globe: view.is_globe(),
    }
}

/// Diffs two `HostExpressionEpochs` snapshots.
/// Returns `(changed, invalidated_names)` where `None` means all host functions.
fn diff_host_expression_epochs(
    previous: &HostExpressionEpochs,
    current: &HostExpressionEpochs,
) -> (bool, Option<Arc<VecSet<String>>>) {
    if previous.all != current.all {
        return (true, None);
    }
    let mut names = VecSet::new();
    for (name, epoch) in &current.by_name {
        if previous.by_name.get(name) != Some(epoch) {
            names.insert(name.clone());
        }
    }
    if names.is_empty() { (false, None) } else { (true, Some(Arc::new(names))) }
}

impl RenderOrchestrator {
    /// Brings the feature state of the enabled sources' tiles to the
    /// sources', recording the buckets it changes in `changed_buckets`, and
    /// computes their tiles' matrices for the frame. A source that a layer
    /// of the frame draws in [`TileOrder::ByY`] sorts its tiles so.
    pub(super) fn update_render_tiles(&mut self, frame: &Frame, changed_buckets: &mut ChangedBuckets) {
        let mut sorted_by_y: SmallVec<[&str; 4]> = SmallVec::new();
        for &index in &frame.layers {
            let layer = &*self.layers[index as usize];
            if let Some(source) = layer_source_id(layer)
                && layer.tile_order() == TileOrder::ByY
                && !sorted_by_y.contains(&source)
            {
                sorted_by_y.push(source);
            }
        }

        for (name, render_source) in &mut self.render_sources {
            if render_source.is_enabled() {
                if let Some((tiles, _)) = render_source.tiles().and_then(|key| self.tile_store.source_mut(key)) {
                    tiles.coalesce_feature_state(changed_buckets);
                }
                render_source.update_render_tiles(
                    &mut self.tile_store,
                    &RenderTileParameters {
                        transform: &frame.transform,
                        sort_by_y: sorted_by_y.contains(&name.as_str()),
                    },
                );
            } else {
                render_source.release_render_data();
            }
        }
    }

    /// Gives each layer of the frame its tiles, in the order it draws them,
    /// and the layers of the types that place to their participants.
    pub(super) fn update_layer_tiles(&mut self, update_parameters: &UpdateParameters, frame: &Frame) {
        let mut contents = SourceContents::default();
        self.found_tiles.clear();
        self.placements.begin_frame();
        for &index in &frame.layers {
            let index = index as usize;
            let source = layer_source_id(&*self.layers[index]).and_then(|id| self.render_sources.get_key_value(id));
            let render_layer = &mut self.layers[index];
            let source = source.map(|(id, source)| (id.as_str(), &**source));
            let source_contents = contents.of(source, &self.tile_store);
            let source = source.map(|(_, source)| source);
            render_layer.update(&mut LayerUpdateParameters {
                view: &frame.transform.view,
                update_parameters,
                source,
                contents: source_contents,
                images: self.tile_store.images(),
                found: &mut self.found_tiles,
            });
            let tiles =
                source.map(|source| FrameSourceTiles::new(source.render_tiles(), source_contents, &self.found_tiles));
            self.placements.collect(index, &**render_layer, tiles, source.and_then(RenderSource::tiles));
        }
    }

    /// Advances the zoom history and the global state to the update's, and
    /// says how the update evaluates and transitions the layers.
    pub(super) fn advance_clock(&mut self, update_parameters: &UpdateParameters) -> FrameClock {
        let continuous = update_parameters.mode == MapMode::Continuous;
        if !continuous {
            // Reset zoom history state.
            self.zoom_history.first = true;
        }

        // A zoom crossing while nothing fades shows as ended.
        let crossed_at = update_parameters.time_point.filter(|_| update_parameters.fades);
        let zoom_changed = self.zoom_history.update(update_parameters.view.zoom(), crossed_at);

        let style = &update_parameters.style;
        let transition_options = if continuous { style.transition_options() } else { TransitionOptions::default() };

        let transition_duration = transition_options.duration.unwrap_or(if continuous {
            DEFAULT_TRANSITION_DURATION
        } else {
            Duration::ZERO
        });

        let new_global_state = Some(Arc::clone(style.global_state()));
        let global_state_changed = !ptr_eq_option(self.global_state.as_ref(), new_global_state.as_ref());
        let mut changed_global_state_keys: Option<Arc<VecSet<String>>> = None;
        let mut global_state_change = None;
        if global_state_changed && let (Some(previous), Some(current)) = (&self.global_state, &new_global_state) {
            let changed_keys = Arc::new(diff_global_state_keys(previous, current));
            changed_global_state_keys = Some(Arc::clone(&changed_keys));
            global_state_change =
                Some(GlobalStateChange { prior_state: Arc::clone(previous), changed_keys, state_only: false });
        }
        self.global_state = new_global_state;

        // A layer added this frame has shown nothing yet, so a global-state
        // change leaves it nothing to transition from.
        let added_layer_transition = TransitionParameters::new(update_parameters.time_point, transition_options);
        let transition = TransitionParameters { global_state_change, ..added_layer_transition };

        // Transitions the values that read a changed global-state key, where
        // nothing else changed.
        let global_state_transition = transition.global_state_change.as_ref().map(|change| TransitionParameters {
            global_state_change: Some(GlobalStateChange { state_only: true, ..change.clone() }),
            ..transition.clone()
        });

        // Patterns cross-fade once the map fades, for its fade duration or
        // else the style's transitions'.
        let fade_duration = match update_parameters.fade_duration {
            _ if !continuous || !update_parameters.fades => Duration::ZERO,
            Some(fade_duration) => fade_duration,
            None => transition_duration,
        };
        self.cross_fade_duration = fade_duration;
        let camera = camera_context(&update_parameters.view);
        let camera_changed = self.last_camera != Some(camera);
        self.last_camera = Some(camera);

        let (host_changed, invalidated_host_functions) =
            if Arc::ptr_eq(&self.host_expression_epochs, &update_parameters.host_expression_epochs) {
                (false, None)
            } else {
                let diff = diff_host_expression_epochs(
                    &self.host_expression_epochs,
                    &update_parameters.host_expression_epochs,
                );
                self.host_expression_epochs = Arc::clone(&update_parameters.host_expression_epochs);
                diff
            };

        let mut evaluation = PropertyEvaluationParameters::with_zoom_history(
            self.zoom_history,
            update_parameters.time_point,
            fade_duration,
        );
        evaluation.zoom_changed = zoom_changed;
        evaluation.camera = Some(camera);
        evaluation.camera_changed = camera_changed;
        evaluation.host_changed = host_changed;
        evaluation.invalidated_host_functions = invalidated_host_functions.clone();
        evaluation.global_state = self.global_state.clone();
        evaluation.global_state_changed = global_state_changed;
        evaluation.changed_global_state_keys = changed_global_state_keys.clone();

        FrameClock {
            continuous,
            zoom_changed,
            camera_changed,
            host_changed,
            invalidated_host_functions,
            global_state_changed,
            changed_global_state_keys,
            added_layer_transition,
            transition,
            global_state_transition,
            evaluation,
        }
    }

    /// Transitions and evaluates the light and the sky, keeping the running
    /// transitions of a sky that changes.
    pub(super) fn update_light_and_sky(&mut self, style: &Style, clock: &mut FrameClock) {
        let light_changed = !Arc::ptr_eq(&self.render_light.light, style.light());

        if light_changed {
            self.render_light.light = Arc::clone(style.light());
            self.render_light.transition(&clock.transition);
        } else if let Some(parameters) = &clock.global_state_transition {
            self.render_light.transition(parameters);
        }

        let light_deps = self.render_light.dependencies();
        if light_changed
            || (clock.zoom_changed && light_deps.intersects(Dependency::ZOOM))
            || (clock.camera_changed && light_deps.intersects(Dependency::CAMERA))
            || (clock.host_changed && light_deps.intersects(Dependency::HOST))
            || (clock.global_state_changed && light_deps.intersects(Dependency::GLOBAL_STATE))
            || self.render_light.has_transition()
        {
            clock.evaluation.layer_changed = light_changed;
            clock.evaluation.has_crossfade = false;
            self.render_light.evaluate(&clock.evaluation);
        }

        let mut sky_changed = false;
        if let Some(sky) = style.sky() {
            match &mut self.render_sky {
                None => {
                    self.render_sky = Some(crate::render::sky::RenderSky::new(Arc::clone(sky)));
                    sky_changed = true;
                }
                Some(render_sky) if !Arc::ptr_eq(&render_sky.sky, sky) => {
                    render_sky.sky = Arc::clone(sky);
                    render_sky.transition(&clock.transition);
                    sky_changed = true;
                }
                Some(render_sky) => {
                    if let Some(parameters) = &clock.global_state_transition {
                        render_sky.transition(parameters);
                    }
                }
            }
        } else if self.render_sky.is_some() {
            self.render_sky = None;
            sky_changed = true;
        }

        if let Some(render_sky) = &mut self.render_sky {
            let sky_deps = render_sky.dependencies();
            if sky_changed
                || (clock.zoom_changed && sky_deps.intersects(Dependency::ZOOM))
                || (clock.camera_changed && sky_deps.intersects(Dependency::CAMERA))
                || (clock.host_changed && sky_deps.intersects(Dependency::HOST))
                || (clock.global_state_changed && sky_deps.intersects(Dependency::GLOBAL_STATE))
                || render_sky.has_transition()
            {
                clock.evaluation.layer_changed = sky_changed;
                clock.evaluation.has_crossfade = false;
                render_sky.evaluate(&clock.evaluation);
            }
        }
    }

    /// Adding or removing an image changes the layout of the tiles whose
    /// dependencies name it, and updating one does when its size or SDF
    /// flag changes. An update of the same size patches its atlas bins.
    pub(super) fn apply_image_diff(&mut self, image_diff: &ItemChanges<Arc<StyleImage>>, sprite_loaded: bool) {
        let images = self.tile_store.images_mut();
        images.begin_update();
        let mut relayout_images: HashSet<String> = HashSet::default();
        for id in image_diff.removed.keys() {
            images.remove_image(id);
            relayout_images.insert(id.clone());
        }
        for image in image_diff.added.values() {
            images.add_image(Arc::clone(image));
            relayout_images.insert(image.id.clone());
        }
        let mut patched = Vec::new();
        for image in image_diff.changed.values() {
            if images.update_image(Arc::clone(image)) {
                relayout_images.insert(image.id.clone());
            }
            patched.push(Arc::clone(image));
        }
        images.set_loaded(sprite_loaded);
        for image in patched {
            self.tile_store.atlas().patch_image(&image);
        }
        if !relayout_images.is_empty() {
            self.tile_store.images_changed(&relayout_images);
        }
    }

    /// Makes, removes and restyles the render layers for the layers that
    /// changed, and puts them in the style's order. Returns whether it made
    /// every render layer again, for new shaders.
    pub(super) fn apply_layer_changes(
        &mut self,
        layer_changes: &LayerChanges,
        layers: &LayerList,
        clock: &FrameClock,
    ) -> bool {
        // Make each render layer again from its layer, without the relayout
        // that adding the layer would take.
        let render_layers_remade = std::mem::take(&mut self.remake_render_layers);
        if render_layers_remade {
            for render_layer in &mut self.layers {
                let style = Arc::clone(&render_layer.base().style);
                let Some(mut new_layer) = create_render_layer(&self.registry, &style) else {
                    continue;
                };
                new_layer.transition(&clock.added_layer_transition);
                *render_layer = new_layer;
            }
        }

        if layer_changes.order_changed {
            let mut by_id: HashMap<String, Box<dyn RenderLayer>> =
                self.layers.drain(..).map(|layer| (layer.id().to_owned(), layer)).collect();

            // Remove render layers for removed layers.
            for (id, _) in layer_changes.iter().filter(|(_, change)| change.removes()) {
                by_id.remove(&**id);
            }

            // Create render layers for newly added layers.
            for (id, _) in layer_changes.iter().filter(|(_, change)| change.adds()) {
                let Some(layer) = layers.get(id) else { continue };
                if let Some(mut render_layer) = create_render_layer(&self.registry, layer.style()) {
                    render_layer.transition(&clock.added_layer_transition);
                    // A layer added twice keeps its first render layer.
                    by_id.entry(id.to_string()).or_insert(render_layer);
                }
            }

            // A layer type without a render layer is skipped.
            self.layers = layers.iter().filter_map(|layer| by_id.remove(layer.id())).collect();
            self.layer_indexes =
                self.layers.iter().enumerate().map(|(index, layer)| (layer.id().to_owned(), index)).collect();
        }

        // Update render layers for changed layers.
        for (id, _) in layer_changes.iter().filter(|(_, change)| change.restyles()) {
            if let (Some(&index), Some(layer)) = (self.layer_indexes.get(&**id), layers.get(id)) {
                let new_layer = layer.style();
                let render_layer = &mut self.layers[index];
                render_layer.restyle(&clock.transition, new_layer);
            }
        }

        if render_layers_remade || layer_changes.order_changed || !layer_changes.is_empty() {
            self.tile_store.glyphs().evict(&layer::font_stacks(layers.iter().map(Layer::style)));
        }
        render_layers_remade
    }

    /// Transitions and evaluates the layers whose values may have changed:
    /// the added and changed ones, the ones whose values depend on a zoom or
    /// global state that changed, the ones still transitioning or crossfading,
    /// and the visible ones that asked for another frame or reached their
    /// scheduled repaint time. Returns the ids of the layers whose evaluated
    /// constants changed, which lays their sources out again.
    pub(super) fn evaluate_layers(
        &mut self,
        layer_changes: &LayerChanges,
        render_layers_remade: bool,
        clock: &mut FrameClock,
    ) -> VecSet<String> {
        let zoom = self.zoom_history.last_zoom;
        let mut constants_mask_changed: VecSet<String> = VecSet::new();
        for layer in &mut self.layers {
            let layer_added_or_changed = render_layers_remade
                || layer_changes.get(layer.id()).is_some_and(|change| change != LayerChange::Removed);
            clock.evaluation.layer_changed = layer_added_or_changed;
            clock.evaluation.has_crossfade = layer.has_crossfade();

            // Only re-evaluate on change of zoom, camera, host, or global state
            // if the layer actually references it.
            let style_deps = layer.style_dependencies();
            let zoom_changed_and_matters =
                clock.zoom_changed && !layer_added_or_changed && style_deps.intersects(Dependency::ZOOM);
            let camera_changed_and_matters =
                clock.camera_changed && !layer_added_or_changed && style_deps.intersects(Dependency::CAMERA);
            let host_changed_and_matters =
                clock.host_changed && !layer_added_or_changed && style_deps.intersects(Dependency::HOST);
            let global_state_changed_and_matters = clock.global_state_changed
                && !layer_added_or_changed
                && style_deps.intersects(Dependency::GLOBAL_STATE);

            // A running transition may read the changed state too, from a
            // value the layer no longer has.
            if let Some(parameters) = &clock.global_state_transition
                && !layer_added_or_changed
                && (global_state_changed_and_matters || layer.has_transition())
            {
                layer.transition(parameters);
            }

            let repaint_due = is_visible_at(layer.as_ref(), zoom)
                && (layer.needs_repaint()
                    || layer.repaint_at().is_some_and(|at| clock.evaluation.now.is_none_or(|now| now >= at)));

            if layer_added_or_changed
                || zoom_changed_and_matters
                || camera_changed_and_matters
                || host_changed_and_matters
                || global_state_changed_and_matters
                || clock.evaluation.has_crossfade
                || layer.has_transition()
                || repaint_due
            {
                let previous_mask = layer.base().evaluated_properties.constants_mask();
                layer.evaluate(&clock.evaluation);
                if previous_mask != layer.base().evaluated_properties.constants_mask() {
                    constants_mask_changed.insert(layer.id().to_owned());
                }
            }
        }
        constants_mask_changed
    }

    /// Makes and removes the render sources for the sources that changed,
    /// and gives every source the update's feature state.
    pub(super) fn apply_source_diff(
        &mut self,
        source_diff: &ItemChanges<Source>,
        update_parameters: &UpdateParameters,
    ) {
        for id in source_diff.removed.keys() {
            if let Some(key) = self.render_sources.remove(id).and_then(|source| source.tiles()) {
                self.tile_store.remove_source(key);
            }
        }

        for (id, style_source) in &source_diff.added {
            if self.render_sources.contains_key(id) {
                continue;
            }
            let Some(render_source) = render_source::create(&self.registry, style_source, &mut self.tile_store) else {
                continue;
            };
            self.render_sources.insert(id.clone(), render_source);
        }

        // The update carries the map's whole feature state, so a render
        // source, whether new, kept or rebuilt after `clear_data`, shows the
        // state of the update it renders. A source whose state the update
        // didn't change does nothing.
        for (id, render_source) in &self.render_sources {
            if let Some((source, _)) = render_source.tiles().and_then(|key| self.tile_store.source_mut(key)) {
                source.info.feature_state.set_states(update_parameters.feature_states.get(id));
            }
        }
    }

    /// Chooses the layers the frame draws, into `frame`, and updates each
    /// source's tiles for the layers it has: whether it needs tiles at all,
    /// and whether they lay out again. Returns whether each layer draws.
    pub(super) fn update_sources(
        &mut self,
        update_parameters: &UpdateParameters,
        layers: &LayerList,
        layer_changes: &LayerChanges,
        constants_mask_changed: &VecSet<String>,
        clock: &FrameClock,
        frame: &mut Frame,
    ) -> Vec<bool> {
        let tile_parameters = TileParameters {
            pixel_ratio: update_parameters.pixel_ratio,
            view: &update_parameters.view,
            min_zoom: update_parameters.min_zoom,
            max_zoom: update_parameters.max_zoom,
            file_source: update_parameters.file_source.clone(),
            mode: update_parameters.mode,
            time: update_parameters.time_point,
            prefetch_zoom_delta: update_parameters.prefetch_zoom_delta,
            tile_lod_min_radius: update_parameters.tile_lod_min_radius,
            tile_lod_scale: update_parameters.tile_lod_scale,
            tile_lod_pitch_threshold: update_parameters.tile_lod_pitch_threshold,
            tile_lod_zoom_shift: update_parameters.tile_lod_zoom_shift,
            tile_lod_mode: update_parameters.tile_lod_mode,
            subdivision_granularity: update_parameters.subdivision_granularity,
            global_state: self.global_state.clone(),
            font_faces: update_parameters.font_faces.clone(),
            glyph_pbfs: !update_parameters.style.glyph_url().is_empty(),
            placement_commits: self.placements.commits(),
            terrain: self.terrain.cover(),
        };

        if !self.sources_by_id.is_empty() {
            self.filtered_layers_for_source.reserve(layers.len());
        }

        let mut will_render: Vec<bool> = vec![false; self.layers.len()];

        // Each source in turn takes its layers. The layers without a source
        // go with the first, and with no sources the loop runs once for
        // them.
        let source_count = std::cmp::max(self.sources_by_id.len(), 1);
        for source_index in 0..source_count {
            let style_source = self.sources_by_id.get(source_index).cloned();
            let mut source_needs_rendering = false;
            let mut source_needs_relayout = false;
            // The layers of a source type without a render source are
            // skipped.
            let has_render_source =
                style_source.as_ref().is_some_and(|style_source| self.render_sources.contains_key(style_source.id()));
            // The id of the source whose layers this pass takes, if it has a
            // render source.
            let render_source_id = style_source.as_ref().filter(|_| has_render_source).map(Source::id);

            for (index, layer) in self.layers.iter().enumerate() {
                let style = &layer.base().style;
                let layer_info = style.info();

                if layer_info.source != SourceKind::None {
                    // Every source's pass sees every layer, so the cheap
                    // source check goes before anything else is read.
                    if render_source_id == Some(style.base().source.as_str()) {
                        let layer_is_visible = style.base().visibility != mln_style::types::VisibilityType::None;
                        let zoom_fits_layer = layer.supports_zoom(self.zoom_history.last_zoom);
                        // A global state change requires a relayout of
                        // this layer's source if one of the changed state
                        // properties is referenced by anything that is
                        // baked into the tile's buckets.
                        let global_state_requires_relayout = {
                            if !clock.global_state_changed
                                || !(style.layout_dependencies()
                                    | layer.base().evaluated_properties.evaluated_dependencies())
                                .intersects(Dependency::GLOBAL_STATE)
                            {
                                false
                            } else if clock.changed_global_state_keys.is_none() {
                                true
                            } else {
                                let mut refs = VecSet::new();
                                style.collect_layout_global_state_refs(&mut refs);
                                layer.base().evaluated_properties.collect_evaluated_global_state_refs(&mut refs);
                                mln_style::expression::global_state_refs_intersect(
                                    Some(&refs),
                                    clock.changed_global_state_keys.as_deref(),
                                )
                            }
                        };
                        let host_requires_relayout = {
                            if !clock.host_changed
                                || !(style.layout_dependencies()
                                    | layer.base().evaluated_properties.evaluated_dependencies())
                                .intersects(Dependency::HOST)
                            {
                                false
                            } else if clock.invalidated_host_functions.is_none() {
                                true
                            } else {
                                let mut refs = VecSet::new();
                                style.collect_layout_host_function_refs(&mut refs);
                                layer.base().evaluated_properties.collect_evaluated_host_function_refs(&mut refs);
                                host_function_refs_intersect(Some(&refs), clock.invalidated_host_functions.as_deref())
                            }
                        };
                        source_needs_relayout = source_needs_relayout
                            || constants_mask_changed.contains(layer.id())
                            || layer_changes.get(layer.id()).is_some_and(LayerChange::relayouts)
                            || global_state_requires_relayout
                            || host_requires_relayout;
                        if layer_is_visible {
                            self.filtered_layers_for_source.push(Arc::clone(&layer.base().evaluated_properties));
                            if zoom_fits_layer {
                                source_needs_rendering = true;
                                will_render[index] = true;
                            }
                        }
                    }
                    continue;
                }

                // Handle layers without source.
                let is_first_source = source_index == 0;
                if is_first_source
                    && style.base().visibility != mln_style::types::VisibilityType::None
                    && layer.supports_zoom(self.zoom_history.last_zoom)
                {
                    // On the globe the background is a sphere mesh, not the
                    // backdrop, over terrain it drapes, and routed it draws
                    // into a shared target, so it stays a layer. Past the
                    // horizon the frame stays clear, so it covers only the
                    // ground there.
                    if self.background_layer_as_color
                        && !self.routing.routes(index)
                        && frame.sky.is_none()
                        && !update_parameters.view.is_globe()
                        && !update_parameters.view.shows_horizon()
                        && !frame.terrain
                        && layers.first().is_some_and(|first| Arc::ptr_eq(style, first.style()))
                        && let Some(solid_background) = layer.base().evaluation.solid
                    {
                        frame.background_color = solid_background;
                        continue; // This layer is shown with background color,
                        // and it shall not be added to render items.
                    }
                    will_render[index] = true;
                }
            }
            if let Some(style_source) = &style_source {
                let filtered_layers = std::mem::take(&mut self.filtered_layers_for_source);
                if let Some(source) = self.render_sources.get_mut(style_source.id()) {
                    source.update(
                        &mut self.tile_store,
                        style_source.clone(),
                        &filtered_layers,
                        source_needs_rendering,
                        source_needs_relayout,
                        &tile_parameters,
                    );
                }
                self.filtered_layers_for_source = filtered_layers;
                self.filtered_layers_for_source.clear();
            }
        }
        frame.layers = (0..).zip(&will_render).filter_map(|(index, &draws)| draws.then_some(index)).collect();
        will_render
    }

    /// The frame's placement step: places across tiles for a continuous
    /// map, when the last placement isn't recent, or all at once for a still
    /// image. Sets the frame's fade and repaint parameters, and returns
    /// whether the frame placed, or dropped the placement.
    pub(super) fn place(&mut self, update_parameters: &Arc<UpdateParameters>, frame: &mut Frame) -> bool {
        let fading_tiles = self.tile_store.has_fading_tiles();
        let reads_collision_shapes = frame.layers.iter().any(|&index| {
            self.layers.get(index as usize).is_some_and(|layer| layer.base().evaluation.reads_collision_shapes)
        });
        self.placements.record_tested(reads_collision_shapes);
        let placed =
            self.placements.place(update_parameters, self.terrain.ground(), &mut self.tile_store, fading_tiles);
        frame.collision_shapes = self.placements.tested();
        frame.placement_changed = placed.changed;
        frame.symbol_fade_change = placed.fade;
        if update_parameters.mode == MapMode::Continuous {
            let layer_repaint_at = self.layer_repaint_at();
            frame.repaint_at = match (placed.repaint_at, layer_repaint_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            frame.needs_repaint = self.has_transitions(update_parameters.time_point);
        }
        placed.changed
    }

    /// The earliest scheduled repaint requested by a visible layer at the
    /// current zoom whose last evaluation didn't already ask for an immediate
    /// repaint.
    fn layer_repaint_at(&self) -> Option<Instant> {
        let zoom = self.zoom_history.last_zoom;
        self.layers
            .iter()
            .filter(|layer| is_visible_at(layer.as_ref(), zoom) && !layer.needs_repaint())
            .filter_map(|layer| layer.repaint_at())
            .min()
    }

    pub(crate) fn has_transitions(&self, time_point: Option<Instant>) -> bool {
        if self.render_light.has_transition() {
            return true;
        }

        if self.render_sky.as_ref().is_some_and(crate::render::sky::RenderSky::has_transition) {
            return true;
        }

        let zoom = self.zoom_history.last_zoom;
        if self
            .layers
            .iter()
            .any(|layer| layer.has_transition() || (is_visible_at(layer.as_ref(), zoom) && layer.needs_repaint()))
        {
            return true;
        }

        // What cross-fades follows the zoom history rather than a property's
        // transition: the map draws until the fade ends.
        if self.zoom_history.cross_fading(time_point, self.cross_fade_duration) {
            return true;
        }

        if self.placements.has_transitions(time_point) {
            return true;
        }

        self.tile_store.has_fading_tiles() || self.tile_store.has_tile_fades()
    }

    pub(crate) fn is_loaded(&self) -> bool {
        // do the simple boolean check before iterating over all the tiles in
        // all the sources
        if !self.tile_store.images().is_loaded() {
            return false;
        }

        for source in self.render_sources.values() {
            if !source.is_loaded(&self.tile_store) {
                return false;
            }
        }

        true
    }
}
