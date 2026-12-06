// GPU uploads, draw-list construction, shared targets, and render passes.

use mln_gfx::gpu::{Gpu, Scissor};
use mln_style::time::Instant;

use super::{RenderOrchestrator, SourceContents, layer_source};
use crate::draw::context::Context;
use crate::draw::draws::{ClipLayerDepth, DrawOrder, Group, depth_range_size};
use crate::draw::resources::Resources;
use crate::layer::render_layer::RenderLayer;
use crate::map::MapMode;
use crate::render::frame::Frame;
use crate::render::paint_parameters::PaintParameters;
use crate::render::pass::RenderPass;
use crate::render::shared_targets::Run;
use crate::render::terrain::{DrapeStacks, Draped};
use crate::render::update_parameters::UpdateParameters;

impl RenderOrchestrator {
    /// Makes the GPU textures of the tiles' atlas, and uploads what it
    /// queued.
    pub(crate) fn upload_atlas(&mut self, gpu: &mut dyn Gpu, context: &mut Context) {
        self.tile_store.atlas().upload(gpu, context);
    }

    /// Visits the groups of the layers' draws of the frame, in drawing order.
    pub(crate) fn visit_draw_groups<'a>(&'a self, mut visit: impl FnMut(&'a Group)) {
        for layer in &self.layers {
            layer.visit_draw_groups(&mut visit);
        }
    }

    /// Cutoffs for the main map's draw groups: [`PassCutoffs::depth_test`]
    /// counts groups above the lowest unrouted 3D volume layer, and
    /// [`PassCutoffs::opaque_pass`] counts groups above the lowest unrouted
    /// layer that draws 3D volume geometry or bypasses depth testing. Routed
    /// layers still count their group slots in the main pass without
    /// triggering its cutoffs.
    pub(crate) fn pass_cutoffs(&self) -> PassCutoffs {
        pass_cutoffs_of(self.layers.iter().map(|layer| (layer.as_ref(), !layer.is_routed())))
    }

    /// Uploads the GPU objects of the frame's draws: the layers' draw
    /// groups and what draws into their targets, in drawing order, the
    /// globe's depth, the terrain, the sky and the atmosphere.
    pub(crate) fn upload_draws(
        &mut self,
        gpu: &mut dyn Gpu,
        context: &mut Context,
        draw_groups_count: usize,
        cutoffs: PassCutoffs,
        clip_layer_depth: bool,
    ) {
        let main_depth_range_size = depth_range_size(draw_groups_count);
        let mut current_layer = (draw_groups_count as u32).wrapping_sub(1);
        for layer in &mut self.layers {
            let mut groups = 0u32;
            layer.visit_draw_groups(&mut |_| groups += 1);
            if !layer.is_routed() {
                let depth = (clip_layer_depth && groups > 0 && current_layer >= cutoffs.depth_test)
                    .then_some(ClipLayerDepth { depth_range_size: main_depth_range_size, current_layer });
                layer.upload(gpu, context, depth);
            }
            for _ in 0..groups {
                current_layer = current_layer.saturating_sub(1);
            }
        }
        for run_index in 0..self.shared.order().len() {
            let Run::Shared(target) = self.shared.order()[run_index] else { continue };
            let mut groups = 0u32;
            for index in self.shared.writers(target) {
                self.layers[index].visit_draw_groups(&mut |_| groups += 1);
            }
            let target_depth_range_size = depth_range_size(groups as usize);
            let target_cutoffs = pass_cutoffs_of(self.shared.writers(target).map(|index| (&*self.layers[index], true)));
            let writers: smallvec::SmallVec<[usize; 8]> = self.shared.writers(target).collect();
            let mut target_layer = groups.wrapping_sub(1);
            for index in writers {
                let layer = &mut self.layers[index];
                let mut layer_groups = 0u32;
                layer.visit_draw_groups(&mut |_| layer_groups += 1);
                let depth =
                    (clip_layer_depth && layer_groups > 0 && target_layer >= target_cutoffs.depth_test).then_some(
                        ClipLayerDepth { depth_range_size: target_depth_range_size, current_layer: target_layer },
                    );
                layer.upload(gpu, context, depth);
                for _ in 0..layer_groups {
                    target_layer = target_layer.saturating_sub(1);
                }
            }
        }
        self.globe_depth_pass.upload(gpu, context);
        self.terrain.upload(gpu, context);
        if let Some(sky) = self.sky_pass.sky() {
            sky.upload(gpu, context);
        }
        if let Some(atmosphere) = self.sky_pass.atmosphere() {
            atmosphere.upload(gpu, context);
        }
    }

    /// Draws the pass's draws of the layers' draw groups into the open pass
    /// of `gpu`, the context's, in `order`, each at the depth of
    /// `parameters.current_layer`, which `order` steps after each group.
    /// The translucent pass draws each stack's surface under the stack's
    /// first layer, where it draws in the frame.
    pub(crate) fn render_draw_groups(
        &mut self,
        gpu: &mut dyn Gpu,
        parameters: &mut PaintParameters<'_>,
        order: DrawOrder,
    ) {
        match order {
            DrawOrder::BottomUp if parameters.pass == RenderPass::TRANSLUCENT && !self.stacks.is_empty() => {
                let mut starts = self.stacks.starts().enumerate().peekable();
                for (index, layer) in self.layers.iter_mut().enumerate() {
                    if let Some((stack, _)) = starts.next_if(|&(_, start)| start as usize == index) {
                        self.terrain.render(stack, gpu, parameters);
                    }
                    layer.render(gpu, parameters, order, false);
                }
            }
            DrawOrder::BottomUp => {
                for layer in &mut self.layers {
                    layer.render(gpu, parameters, order, false);
                }
            }
            DrawOrder::TopDown => {
                for layer in self.layers.iter_mut().rev() {
                    layer.render(gpu, parameters, order, false);
                }
            }
        }
    }

    /// Draws what the frame draws before its passes, outside any pass of
    /// `gpu`, the context's: the layers' draws into their own targets and
    /// what they do with the frame's commands before the passes, bottom to
    /// top, and the passes of the shared targets that layers draw into or
    /// read, each where the frame's routes order it.
    pub(crate) fn before_passes(&mut self, gpu: &mut dyn Gpu, parameters: &mut PaintParameters<'_>) {
        if self.shared.order().is_empty() {
            for layer in &mut self.layers {
                layer.before_passes(gpu, parameters);
            }
            return;
        }
        for index in 0..self.shared.order().len() {
            match self.shared.order()[index] {
                Run::Own(layer) => self.layers[layer].before_passes(gpu, parameters),
                Run::Shared(target) => self.render_shared_target(gpu, parameters, target),
            }
        }
    }

    /// Draws the pass of the shared target at `target`: the draws of the
    /// layers routed into it, as the frame draws its layers, in the opaque
    /// pass and then the translucent one, with a depth and stencil of the
    /// targets' own.
    fn render_shared_target(&mut self, gpu: &mut dyn Gpu, parameters: &mut PaintParameters<'_>, target: usize) {
        let pass = match self.shared.pass(gpu, parameters.context, target) {
            Ok(pass) => pass,
            Err(error) => {
                parameters.context.fail(format!("Beginning a shared target's pass failed: {error}"));
                return;
            }
        };
        let target_size = pass.size;
        if let Err(error) = parameters.begin_pass(gpu, pass) {
            parameters.context.fail(format!("Beginning a shared target's pass failed: {error}"));
            return;
        }
        let RenderOrchestrator { shared, layers, .. } = self;
        let mut groups = 0u32;
        for index in shared.writers(target) {
            layers[index].visit_draw_groups(&mut |_| groups += 1);
        }
        let frame = (
            parameters.pass,
            parameters.depth_range_size,
            parameters.current_layer,
            parameters.depth_test_cutoff,
            parameters.opaque_pass_cutoff,
            parameters.scissor_rect,
        );
        if target_size != parameters.renderable_size {
            let sx = f64::from(target_size.width) / f64::from(parameters.renderable_size.width.max(1));
            let sy = f64::from(target_size.height) / f64::from(parameters.renderable_size.height.max(1));
            let base = frame.5;
            parameters.scissor_rect = Scissor {
                x: (f64::from(base.x) * sx).round() as u32,
                y: (f64::from(base.y) * sy).round() as u32,
                width: (f64::from(base.width) * sx).round() as u32,
                height: (f64::from(base.height) * sy).round() as u32,
            };
        }
        let stencil = parameters.begin_own_stencil();
        parameters.depth_range_size = depth_range_size(groups as usize);
        let cutoffs = pass_cutoffs_of(shared.writers(target).map(|index| (&*layers[index], true)));
        parameters.depth_test_cutoff = cutoffs.depth_test;
        parameters.opaque_pass_cutoff = cutoffs.opaque_pass;
        parameters.pass = RenderPass::OPAQUE;
        if parameters.view.is_globe() {
            parameters.current_layer = groups.wrapping_sub(1);
            for index in shared.writers(target) {
                layers[index].render(gpu, parameters, DrawOrder::BottomUp, true);
            }
        } else {
            parameters.current_layer = 0;
            for index in shared.writers(target).rev() {
                layers[index].render(gpu, parameters, DrawOrder::TopDown, true);
            }
        }
        parameters.pass = RenderPass::TRANSLUCENT;
        parameters.current_layer = groups.wrapping_sub(1);
        for index in shared.writers(target) {
            layers[index].render(gpu, parameters, DrawOrder::BottomUp, true);
        }
        parameters.end_own_stencil(stencil);
        (
            parameters.pass,
            parameters.depth_range_size,
            parameters.current_layer,
            parameters.depth_test_cutoff,
            parameters.opaque_pass_cutoff,
            parameters.scissor_rect,
        ) = frame;
        if let Err(error) = parameters.end_pass(gpu) {
            parameters.context.fail(format!("Ending a shared target's pass failed: {error}"));
        }
    }

    /// Readies the buckets of the frame's sources for the frame's draws.
    pub(crate) fn upload_sources(&mut self, context: &mut Context) {
        for source in self.render_sources.values_mut() {
            if source.is_enabled() {
                source.upload(&mut self.tile_store, context);
            }
        }
    }

    /// Makes the draws of the layers the frame draws, of the terrain, and of
    /// the sky and globe depth passes. Over terrain, the layers that drape
    /// over it make theirs in the terrain's drapes rather than in the frame,
    /// and those that stand on it stand on the frame's ground, whose depth
    /// draws first where a layer hides behind it.
    ///
    /// Returns any repaint request raised by layers during draw preparation
    /// (`needs_repaint`, earliest `repaint_at`) in continuous mode.
    pub(crate) fn update_layer_draws(
        &mut self,
        gpu: &mut dyn Gpu,
        update_parameters: &UpdateParameters,
        paint_parameters: &mut PaintParameters<'_>,
        frame: &Frame,
    ) -> (bool, Option<Instant>) {
        let continuous = update_parameters.mode == MapMode::Continuous;
        let mut prepare_needs_repaint = false;
        let mut prepare_repaint_at: Option<Instant> = None;
        let size = paint_parameters.renderable_size;
        let pixel_ratio = paint_parameters.pixel_ratio;
        self.shared.begin_frame(&mut Resources::new(gpu, paint_parameters.context), &self.routing, size, pixel_ratio);
        let routes = self.shared.is_active();
        if routes {
            for &index in &frame.layers {
                let layer = &mut *self.layers[index as usize];
                let route = self.shared.route(&self.routing, index as usize, layer);
                layer.set_route(route);
            }
        }
        // A layer stands on the ground in its shared target as on the map,
        // since a target is of the frame's size and projection.
        let layers = || frame.layers.iter().map(|&index| &*self.layers[index as usize]);
        let stands = frame.terrain && layers().any(|layer| layer.terrain().stands());
        let hides = layers().any(|layer| layer.terrain().hides_behind_ground());
        paint_parameters.ground = self.terrain.update_ground(paint_parameters, stands, hides);
        // Whether a 3D layer draws before the terrain's first surface, which
        // writes the depth of the ground and of the planet.
        let mut needs_depth = false;
        let mut surface = false;
        let mut contents = SourceContents::default();
        for &index in &frame.layers {
            let layer_source = layer_source(
                &*self.layers[index as usize],
                &self.render_sources,
                &self.tile_store,
                &self.found_tiles,
                &mut contents,
            );
            let render_layer = &mut self.layers[index as usize];
            // Over terrain, a layer that drapes draws nothing onto the frame,
            // and its tile values draw in the drapes.
            let drapes = frame.terrain && render_layer.terrain().drapes();
            let route = if routes { render_layer.base().route } else { None };
            if drapes && route.is_none() {
                render_layer.remove_frame_draws();
                surface = true;
                continue;
            }
            let scaled_target = route
                .map(|target| self.shared.size(target))
                .filter(|&target_size| target_size != paint_parameters.renderable_size);
            if routes {
                self.shared.begin_layer(index as usize, route);
            }
            paint_parameters.shared_target_size = scaled_target;
            render_layer.update_draws(gpu, paint_parameters, layer_source, &mut self.shared, self.tile_store.images());
            paint_parameters.shared_target_size = None;
            if continuous {
                if render_layer.needs_repaint() {
                    prepare_needs_repaint = true;
                } else if let Some(at) = render_layer.repaint_at() {
                    prepare_repaint_at = Some(prepare_repaint_at.map_or(at, |prev| prev.min(at)));
                }
            }
            if routes && !self.shared.end_layer(render_layer.id()) {
                // The layer draws on the map as it would unrouted: over
                // terrain, one that drapes draws in the drapes.
                render_layer.set_route(None);
                if drapes {
                    render_layer.remove_frame_draws();
                    surface = true;
                    continue;
                }
                if scaled_target.is_some() {
                    render_layer.update_draws(
                        gpu,
                        paint_parameters,
                        layer_source,
                        &mut self.shared,
                        self.tile_store.images(),
                    );
                }
            }
            needs_depth = needs_depth || (render_layer.volume() && !surface);
        }
        if routes {
            self.shared.finish_frame();
        }
        self.stacks = if frame.terrain {
            let layers = &mut self.layers;
            let draped = |&index: &u32| {
                let layer = &mut layers[index as usize];
                // A routed layer draws in its shared target's pass, in no
                // stack.
                if layer.base().route.is_some() {
                    return None;
                }
                let draped = layer.terrain().drapes().then(|| match layer.surface_light(paint_parameters) {
                    Some(light) => Draped::Lit(light),
                    None if layer.blends() => Draped::Blends,
                    None => Draped::Plain,
                });
                Some((index, draped))
            };
            DrapeStacks::of(frame.layers.iter().filter_map(draped))
        } else {
            DrapeStacks::default()
        };
        self.terrain.update_dems(paint_parameters, |id| self.tile_store.source(self.render_sources.get(id)?.tiles()?));
        if let Some(drapes) = self.terrain.begin_drapes(paint_parameters, self.stacks.len()) {
            let mut contents = SourceContents::default();
            for stack in 0..self.stacks.len() {
                for index in self.stacks.layers(stack) {
                    let layer_source = layer_source(
                        &*self.layers[*index as usize],
                        &self.render_sources,
                        &self.tile_store,
                        &self.found_tiles,
                        &mut contents,
                    );
                    let lit = self.stacks.light(stack).is_some();
                    drapes.key_layer(stack, &*self.layers[*index as usize], layer_source, lit);
                }
            }
            let allow_defer = update_parameters.mode == MapMode::Continuous && !update_parameters.still_image_request;
            drapes.choose(
                paint_parameters,
                update_parameters.style.global_state(),
                update_parameters.time_point,
                allow_defer,
            );
            let mut drape_prepare_repaint = false;
            for stack in 0..self.stacks.len() {
                for index in self.stacks.layers(stack) {
                    let layer_source = layer_source(
                        &*self.layers[*index as usize],
                        &self.render_sources,
                        &self.tile_store,
                        &self.found_tiles,
                        &mut contents,
                    );
                    let render_layer = &mut *self.layers[*index as usize];
                    let lit = self.stacks.light(stack).is_some();
                    drapes.update_layer(
                        stack,
                        gpu,
                        paint_parameters,
                        render_layer,
                        layer_source,
                        lit,
                        self.tile_store.images(),
                    );
                    if continuous {
                        if render_layer.needs_repaint() {
                            prepare_needs_repaint = true;
                            drape_prepare_repaint = true;
                        } else if let Some(at) = render_layer.repaint_at() {
                            prepare_repaint_at = Some(prepare_repaint_at.map_or(at, |prev| prev.min(at)));
                            drape_prepare_repaint = true;
                        }
                    }
                }
            }
            drapes.finish_update(paint_parameters.context);
            if drape_prepare_repaint {
                drapes.redraw();
            }
        }
        self.sky_pass.update(gpu, paint_parameters, frame.sky.as_ref());
        // Where the terrain's surface draws, its depth is the planet's: a
        // sea-level planet would hide the ground below sea level and the
        // drawn ground's limb. The 3D layers before the first surface stand
        // behind the surface's depth, drawn first.
        let needs_globe_depth = (needs_depth || self.sky_pass.has_atmosphere()) && !surface;
        self.globe_depth_pass.update(
            gpu,
            paint_parameters.context,
            paint_parameters.view,
            update_parameters,
            needs_globe_depth,
        );
        let fog = crate::render::terrain::terrain_fog(frame.sky.as_ref(), paint_parameters.view);
        let ground = paint_parameters.ground.as_ref().is_some_and(|ground| ground.depth().is_some());
        self.terrain.update_draws(gpu, paint_parameters, &self.stacks, fog, (needs_depth && surface, ground));
        (prepare_needs_repaint, prepare_repaint_at)
    }
}

/// Layer-index cutoffs for a pass's draw groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PassCutoffs {
    /// Draw groups above the lowest active 3D volume layer, which draw without
    /// sublayer depth testing.
    pub(crate) depth_test: u32,
    /// Draw groups above the lowest active layer that draws 3D volume geometry,
    /// bypasses depth testing (`Depth::Off`) or is lent the pass
    /// ([`LendAt::Pass`](crate::draw::draws::LendAt::Pass)), which draw in the
    /// translucent pass rather than ahead of it in the opaque pass.
    pub(crate) opaque_pass: u32,
}

/// Steps `cutoff`, the count of draw groups above the lowest that ends the
/// opaque pass's reach ([`PassCutoffs::opaque_pass`]), past a group, which
/// starts the count where it `ends` the reach and none did below it.
pub(crate) fn step_opaque_cutoff(cutoff: &mut Option<u32>, ends: bool) {
    match cutoff {
        Some(above) => *above += 1,
        None if ends => *cutoff = Some(0),
        None => {}
    }
}

/// Computes [`PassCutoffs`] for `layers`, where each `(layer, active)` pair
/// tells whether `layer` actually draws in this pass. Inactive (routed-away)
/// layers still advance an already-triggered cutoff by their group count
/// because `draws.skip` steps `current_layer` past their slots, but they do
/// not trigger cutoffs for this pass.
fn pass_cutoffs_of<'a>(layers: impl IntoIterator<Item = (&'a dyn RenderLayer, bool)>) -> PassCutoffs {
    let mut depth_test: Option<u32> = None;
    let mut opaque_pass: Option<u32> = None;
    for (layer, active) in layers {
        let mut groups = 0u32;
        layer.visit_draw_groups(&mut |group| {
            groups += 1;
            step_opaque_cutoff(&mut opaque_pass, active && group.bypasses_depth());
        });
        let volume = active && layer.volume();
        match &mut depth_test {
            Some(above) => *above += groups,
            None if groups > 0 && volume => depth_test = Some(0),
            None => {}
        }
        // The lent pass draws after the layer's main group, which still draws
        // in the opaque pass.
        if (volume || active && layer.lends_in_pass()) && groups > 0 && opaque_pass.is_none() {
            opaque_pass = Some(0);
        }
    }
    PassCutoffs { depth_test: depth_test.unwrap_or(0), opaque_pass: opaque_pass.unwrap_or(0) }
}
