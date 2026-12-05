//! Shared targets: textures of the frame's size that extensions declare for
//! the frames of a style ([`Router`]), which the draws of any layer, a
//! built-in's too, can draw into instead of the map, and which layers read
//! ([`PrepareCx::read_target`](crate::layer::PrepareCx::read_target)).
//!
//! Each frame draws a pass into each shared target that a layer draws into
//! or reads, cleared to transparent, with the draws of every layer routed
//! into it in the layers' order. The passes draw before the frame's: a
//! target's after the passes of the targets that its layers read and after
//! its layers' own targets ([`Draws::target`](crate::draw::Draws::target)),
//! and before the layers that read it, so that a layer reads a target as
//! every layer routed into it draws it in the frame, wherever they are among
//! the layers. Layers read the targets for their draws over the map, in the
//! map's frame, not in a drape.
//!
//! A route that doesn't fit is refused, with a warning, and the layer draws
//! on the map: a route into a target the frame doesn't have, of a layer
//! whose type doesn't route ([`Layer::ROUTES`]) or whose blend reads what is
//! behind it, or one that would make a target read what it draws. Over
//! terrain, a routed layer that drapes draws flat into its target instead,
//! since a drape draws into the terrain tiles' textures, and one that stands
//! on the ground stands on it in its target as on the map.
//!
//! [`Layer::ROUTES`]: crate::layer::Layer::ROUTES

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

use mln_gfx::gpu::{DepthStencilAttachment, Gpu, GpuError, LoadOp, TargetFormats, TextureFormat};
use mln_gfx::types::TextureChannelDataType;
use mln_gfx::{Rgba, Size};
use mln_style::Style;
use mln_style::collections::VecMap;
use mln_style::hash::HashMap;

use crate::draw::context::Context;
use crate::draw::resources::{GpuTexture, Resources};
use crate::draw::store::Texture;
use crate::draw::target::Target;
use crate::layer::render_layer::RenderLayer;
use crate::log_target;
use crate::render::paint_parameters::OpenPass;

/// An extension's part in the frames of a style: it declares the frames'
/// shared targets and routes layers' draws into them, from the style's
/// values, such as its extension members
/// ([`mln_style::member`]). An extension registers it with
/// [`RegistryBuilder::add_router`](crate::RegistryBuilder::add_router).
pub trait Router: Send + Sync {
    /// Declares the shared targets of the frames of `style` and routes its
    /// layers into them. The renderer asks again for each version of the
    /// style it draws.
    fn route(&self, style: &Style, routes: &mut Routes);
}

impl Router for &'static dyn Router {
    fn route(&self, style: &Style, routes: &mut Routes) {
        (**self).route(style, routes);
    }
}

/// Computes a shared target's pixel size from the frame's device pixel
/// `frame_size`, `pixel_ratio`, and optional `max_scale` cap (texels per
/// logical pixel).
///
/// `None` (or a non-positive/non-finite cap) uses the full device framebuffer
/// size; a positive cap clamps the effective scale to `pixel_ratio.min(cap)`
/// and clamps width and height to at least `1`.
#[must_use]
pub(crate) fn resolve_target_size(frame_size: Size, pixel_ratio: f32, max_scale: Option<f32>) -> Size {
    let full = Size::new(frame_size.width.max(1), frame_size.height.max(1));
    let Some(cap) = max_scale.filter(|s| s.is_finite() && *s > 0.0) else {
        return full;
    };
    let ratio = if pixel_ratio.is_finite() && pixel_ratio > 0.0 { pixel_ratio } else { 1.0 };
    let effective = ratio.min(cap);
    let rel = effective / ratio;
    if (rel - 1.0).abs() <= 1e-6 {
        full
    } else {
        let w = ((frame_size.width as f32 * rel).round() as u32).max(1);
        let h = ((frame_size.height as f32 * rel).round() as u32).max(1);
        Size::new(w, h)
    }
}

/// What the routers declare for the frames of a style: the shared targets,
/// and the layers routed into them.
#[derive(Default)]
pub struct Routes {
    targets: Vec<(Arc<str>, TextureChannelDataType, Option<f32>)>,
    /// Each route by layer id, the last given for a layer.
    routes: VecMap<Box<str>, Arc<str>>,
}

impl Routes {
    /// Declares the shared target `name`, whose texture's channels are of
    /// `kind`, at full device resolution. A second declaration of a name
    /// changes nothing.
    pub fn target(&mut self, name: &str, kind: TextureChannelDataType) {
        self.target_with_max_scale(name, kind, None);
    }

    /// Declares the shared target `name`, whose texture's channels are of
    /// `kind` and whose effective scale is optionally capped to `max_scale`
    /// texels per logical pixel (`None` leaves it uncapped at native device
    /// resolution). A second declaration of a name changes nothing.
    pub fn target_with_max_scale(&mut self, name: &str, kind: TextureChannelDataType, max_scale: Option<f32>) {
        let max_scale = max_scale.filter(|s| s.is_finite() && *s > 0.0);
        if !self.targets.iter().any(|(declared, _, _)| **declared == *name) {
            self.targets.push((Arc::from(name), kind, max_scale));
        }
    }

    /// Routes the draws of the layer `layer` into the shared target `target`
    /// instead of the map, in place of an earlier route of the layer.
    pub fn route(&mut self, layer: &str, target: &str) {
        self.routes.insert(Box::from(layer), Arc::from(target));
    }
}

/// The routers' routes of a version of the style, by layer index.
#[derive(Default)]
pub(crate) struct Routing {
    targets: Vec<(Arc<str>, TextureChannelDataType, Option<f32>)>,
    /// Each routed layer's index, with its target's index, or the name of a
    /// target the routers didn't declare; in index order.
    routes: Vec<(usize, Result<usize, Arc<str>>)>,
}

impl Routing {
    /// What `routers` route of `style`, whose layers are at their index in
    /// `indexes`.
    pub(crate) fn of(routers: &[Arc<dyn Router>], style: &Style, indexes: &HashMap<String, usize>) -> Routing {
        let mut routes = Routes::default();
        for router in routers {
            router.route(style, &mut routes);
        }
        let Routes { targets, routes } = routes;
        let target = |name: &Arc<str>| {
            targets.iter().position(|(declared, _, _)| declared == name).ok_or_else(|| Arc::clone(name))
        };
        // In the style's order, which is the render layers'.
        let routes = style
            .layers()
            .filter_map(|layer| {
                let to = routes.get(layer.id())?;
                Some((*indexes.get(layer.id())?, target(to)))
            })
            .collect();
        Routing { targets, routes }
    }

    /// Whether the routers route nothing and declare no target.
    pub(crate) fn is_empty(&self) -> bool {
        self.targets.is_empty() && self.routes.is_empty()
    }

    /// The route of the layer at `index`, if the routers route it.
    fn route(&self, index: usize) -> Option<&Result<usize, Arc<str>>> {
        let at = self.routes.binary_search_by_key(&index, |(layer, _)| *layer).ok()?;
        Some(&self.routes[at].1)
    }

    /// Whether the routers route the layer at `index`.
    pub(crate) fn routes(&self, index: usize) -> bool {
        self.route(index).is_some()
    }
}

/// The format of the depth and stencil that the shared targets' passes draw
/// with, which the routed layers' tile clipping and depth tests read as they
/// would the frame's.
const DEPTH_STENCIL: TextureFormat = TextureFormat::Depth24PlusStencil8;

/// Why a layer draws otherwise than its routes say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Warning {
    Undeclared,
    Unroutable,
    Backdrop,
    Cycle,
    UndeclaredRead,
}

impl Warning {
    fn log(self, id: &str, name: &str) {
        match self {
            Warning::Undeclared => tracing::warn!(
                target: log_target::RENDER,
                layer_id = id,
                shared_target = name,
                "Layer draws on the map: its shared target isn't declared"
            ),
            Warning::Unroutable => tracing::warn!(
                target: log_target::RENDER,
                layer_id = id,
                "Layer draws on the map: its type draws on the map alone"
            ),
            Warning::Backdrop => tracing::warn!(
                target: log_target::RENDER,
                layer_id = id,
                "Layer draws on the map: its blend reads what is behind it, which needs the map"
            ),
            Warning::Cycle => tracing::warn!(
                target: log_target::RENDER,
                layer_id = id,
                shared_target = name,
                "Layer draws on the map: drawing into its shared target would make it read what it draws"
            ),
            Warning::UndeclaredRead => tracing::warn!(
                target: log_target::RENDER,
                layer_id = id,
                shared_target = name,
                "Layer reads nothing: its shared target isn't declared"
            ),
        }
    }
}

/// The warnings of the layers that draw otherwise than their routes say: a
/// layer's warning logs once while it draws so in consecutive frames.
#[derive(Default)]
pub(crate) struct Warnings {
    /// What the last frame warned of.
    last: Vec<(Box<str>, Warning)>,
    /// What this frame warned of so far.
    this: Vec<(Box<str>, Warning)>,
}

impl Warnings {
    /// Warns that the layer `id` draws otherwise, for `warning` about the
    /// target `name`, unless the last frame or this one did. Returns whether
    /// it logged.
    fn warn(&mut self, id: &str, warning: Warning, name: &str) -> bool {
        let of = |held: &(Box<str>, Warning)| *held.0 == *id && held.1 == warning;
        if self.this.iter().any(of) {
            return false;
        }
        if let Some(index) = self.last.iter().position(of) {
            let held = self.last.swap_remove(index);
            self.this.push(held);
            return false;
        }
        self.this.push((Box::from(id), warning));
        warning.log(id, name);
        true
    }

    /// Ends a frame's warnings.
    fn end_frame(&mut self) {
        std::mem::swap(&mut self.last, &mut self.this);
        self.this.clear();
    }
}

/// What the frame draws before its passes, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    /// The draws of the layer at this index into its own targets, and what
    /// it does with the frame's commands before the passes.
    Own(usize),
    /// The pass into the shared target at this index.
    Shared(usize),
}

/// A layer of the frame, among those the shared targets order.
struct FrameLayer {
    index: usize,
    /// The target it draws into, if its route stands.
    route: Option<usize>,
}

struct SharedTargetEntry {
    name: Arc<str>,
    kind: TextureChannelDataType,
    max_scale: Option<f32>,
    size: Size,
    target: Target,
}

/// The renderer's shared targets, and the routes and reads of the frame's
/// layers.
#[derive(Default)]
pub struct SharedTargets {
    /// The targets the routing declares, each with its texture and resolved
    /// pixel dimensions.
    targets: Vec<SharedTargetEntry>,
    /// Depth and stencil attachments cached by target pixel size, pruned each
    /// frame to active target sizes so mixed-scale targets don't thrash.
    depth_stencils: Vec<(Size, GpuTexture)>,
    warnings: Warnings,
    /// Whether the frame has targets or routes; without, the frame orders
    /// nothing.
    active: bool,
    /// The frame's layers that draw, in the layers' order.
    layers: Vec<FrameLayer>,
    /// The targets that the layer whose draws the frame makes read, while
    /// it makes them.
    reading: Option<Vec<usize>>,
    /// Each target that a layer read, with the layer's place in `layers`.
    reads: Vec<(usize, usize)>,
    /// Each target that a routed layer read, with the target it draws into.
    chains: Vec<(usize, usize)>,
    /// What the frame draws before its passes; empty where no layer draws
    /// into a shared target or reads one.
    order: Vec<Run>,
}

impl SharedTargets {
    /// Begins the frame's routes of `routing`, with the frame's device pixel
    /// `size` and `pixel_ratio`. A target of a name and channel type that the
    /// last frame had keeps its texture.
    pub(crate) fn begin_frame(&mut self, res: &mut Resources<'_>, routing: &Routing, size: Size, pixel_ratio: f32) {
        self.warnings.end_frame();
        self.layers.clear();
        self.reads.clear();
        self.chains.clear();
        self.order.clear();
        self.active = !routing.is_empty();
        let same = self.targets.len() == routing.targets.len()
            && self.targets.iter().zip(&routing.targets).all(|(entry, declared)| {
                (&entry.name, entry.kind, entry.max_scale) == (&declared.0, declared.1, declared.2)
            });
        if !same {
            let mut kept = std::mem::take(&mut self.targets);
            for (name, kind, max_scale) in &routing.targets {
                let target_size = resolve_target_size(size, pixel_ratio, *max_scale);
                let target = match kept.iter().position(|entry| (&entry.name, entry.kind) == (name, *kind)) {
                    Some(index) => kept.swap_remove(index).target,
                    None => res.target(target_size, *kind, Rgba::TRANSPARENT),
                };
                self.targets.push(SharedTargetEntry {
                    name: Arc::clone(name),
                    kind: *kind,
                    max_scale: *max_scale,
                    size: target_size,
                    target,
                });
            }
        }
        for entry in &mut self.targets {
            let target_size = resolve_target_size(size, pixel_ratio, entry.max_scale);
            entry.size = target_size;
            entry.target.set_size(res, target_size);
        }
        self.depth_stencils.retain(|(ds_size, _)| self.targets.iter().any(|entry| entry.size == *ds_size));
    }

    /// Whether the frame has targets or routes.
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Drops the targets' textures, which go with the renderer's GPU
    /// context: the next frame makes them again.
    pub(crate) fn lose(&mut self) {
        self.targets.clear();
        self.depth_stencils.clear();
    }

    /// The resolved pixel dimensions of the shared target at `target`.
    pub(crate) fn size(&self, target: usize) -> Size {
        self.targets[target].size
    }

    /// The resolved pixel dimensions and channel precision of the shared target
    /// `name`, without recording a read dependency.
    pub(crate) fn info(&self, name: &str) -> Option<(Size, TextureChannelDataType)> {
        let entry = self.targets.get(self.index(name)?)?;
        Some((entry.size, entry.kind))
    }

    /// The target the frame's layer at `index`, `layer`, draws into, as
    /// `routing` routes it, if the route stands: a route of a type that
    /// doesn't route, of a layer whose blend reads its backdrop or into a
    /// target the routing doesn't declare draws on the map, with a warning.
    pub(crate) fn route(&mut self, routing: &Routing, index: usize, layer: &dyn RenderLayer) -> Option<usize> {
        let route = routing.route(index)?;
        let refused = match route {
            Err(name) => Some((Warning::Undeclared, &**name)),
            Ok(_) if !layer.routes() => Some((Warning::Unroutable, "")),
            Ok(_) if layer.reads_backdrop() => Some((Warning::Backdrop, "")),
            Ok(_) => None,
        };
        if let Some((warning, name)) = refused {
            self.warnings.warn(layer.id(), warning, name);
            return None;
        }
        route.as_ref().ok().copied()
    }

    /// Begins the frame's draws of its layer at `index`, which draws into
    /// the target `route`, if any, in a frame that [`is_active`](Self::is_active).
    pub(crate) fn begin_layer(&mut self, index: usize, route: Option<usize>) {
        self.layers.push(FrameLayer { index, route });
        self.reading = Some(Vec::new());
    }

    /// Ends the frame's draws of the layer that [`begin_layer`](Self::begin_layer)
    /// began, `id`, and returns whether its route stands: one that would make
    /// its target read what it draws is refused, with a warning, and the
    /// layer draws on the map.
    pub(crate) fn end_layer(&mut self, id: &str) -> bool {
        let Some(read) = self.reading.take() else { return true };
        let place = self.layers.len() - 1;
        self.reads.extend(read.iter().map(|&target| (target, place)));
        let Some(to) = self.layers[place].route else { return true };
        if read.contains(&to) || self.reaches(to, &read) {
            let name = Arc::clone(&self.targets[to].name);
            self.warnings.warn(id, Warning::Cycle, &name);
            self.layers[place].route = None;
            return false;
        }
        self.chains.extend(read.iter().map(|&from| (from, to)));
        true
    }

    /// Whether what draws into the target `from` reaches one of `targets`.
    fn reaches(&self, from: usize, targets: &[usize]) -> bool {
        let mut seen = vec![false; self.targets.len()];
        let mut next = vec![from];
        while let Some(target) = next.pop() {
            for &(_, to) in self.chains.iter().filter(|(chained, _)| *chained == target) {
                if targets.contains(&to) {
                    return true;
                }
                if !std::mem::replace(&mut seen[to], true) {
                    next.push(to);
                }
            }
        }
        false
    }

    /// The texture of the target `name`, which the layer `id` reads in the
    /// map's frame: for the layer whose draws the frame makes, which orders
    /// the target's pass before them. `None`, with a warning, for a name the
    /// frame has no target of.
    pub(crate) fn read(&mut self, id: &str, name: &str) -> Option<Texture> {
        let Some(index) = self.index(name) else {
            self.warnings.warn(id, Warning::UndeclaredRead, name);
            return None;
        };
        if let Some(read) = &mut self.reading
            && !read.contains(&index)
        {
            read.push(index);
        }
        Some(self.targets[index].target.texture().clone())
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.targets.iter().position(|entry| *entry.name == *name)
    }

    /// Orders what the frame draws before its passes, once its layers'
    /// draws are made: a target's pass after the runs that draw what its
    /// layers read, and the runs of a layer that reads a target after its
    /// pass; otherwise in the layers' order, the layers' own targets first.
    pub(crate) fn finish_frame(&mut self) {
        self.order.clear();
        let routed = || self.layers.iter().enumerate().filter_map(|(place, layer)| Some((place, layer.route?)));
        if self.reads.is_empty() && routed().next().is_none() {
            return;
        }
        // The nodes are the layers' own runs, by place, then the targets'.
        // A layer reads each target once, and draws into one at most.
        let layers = self.layers.len();
        let mut edges: Vec<(usize, usize)> =
            self.reads.iter().map(|&(target, layer)| (layers + target, layer)).collect();
        edges.extend(routed().map(|(layer, target)| (layer, layers + target)));
        let mut used = vec![false; self.targets.len()];
        for &(from, to) in &edges {
            used[from.max(to) - layers] = true;
        }
        let mut waits = vec![0usize; layers + self.targets.len()];
        for &(_, to) in &edges {
            waits[to] += 1;
        }
        let present = |node: usize| node < layers || used[node - layers];
        let mut ready: BinaryHeap<Reverse<usize>> =
            (0..waits.len()).filter(|&node| present(node) && waits[node] == 0).map(Reverse).collect();
        while let Some(Reverse(node)) = ready.pop() {
            self.order.push(if node < layers { Run::Own(self.layers[node].index) } else { Run::Shared(node - layers) });
            for &(_, to) in edges.iter().filter(|&&(from, _)| from == node) {
                waits[to] -= 1;
                if waits[to] == 0 {
                    ready.push(Reverse(to));
                }
            }
        }
        debug_assert_eq!(
            self.order.len(),
            layers + used.iter().filter(|&&used| used).count(),
            "a cycle among the frame's routes"
        );
    }

    /// What the frame draws before its passes, in order; empty where no
    /// layer draws into a shared target or reads one, and the layers draw
    /// into their own targets in their order.
    pub(crate) fn order(&self) -> &[Run] {
        &self.order
    }

    /// The indexes of the frame's layers routed into the target at
    /// `target`, in the layers' order.
    pub(crate) fn writers(&self, target: usize) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.layers.iter().filter(move |layer| layer.route == Some(target)).map(|layer| layer.index)
    }

    /// The pass into the target at `target`, cleared to transparent, with a
    /// depth and stencil of the targets' own, cleared, made through `gpu`,
    /// the context's.
    pub(crate) fn pass(
        &mut self,
        gpu: &mut dyn Gpu,
        context: &mut Context,
        target: usize,
    ) -> Result<OpenPass, GpuError> {
        let (color, format, size) = self.targets[target].target.color_attachment(gpu, context)?;
        let depth_stencil = if let Some((_, own)) = self.depth_stencils.iter().find(|(made, _)| *made == size) {
            own.id()
        } else {
            let own = context.device().attachment(gpu, "shared targets' depth and stencil", size, DEPTH_STENCIL)?;
            let id = own.id();
            self.depth_stencils.push((size, own));
            id
        };
        Ok(OpenPass {
            label: "shared target",
            color: Some(color),
            depth_stencil: Some(DepthStencilAttachment {
                texture: depth_stencil,
                depth: LoadOp::Clear(1.0),
                stencil: LoadOp::Clear(0),
            }),
            size,
            targets: TargetFormats { color: Some(format), depth_stencil: Some(DEPTH_STENCIL) },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context {
        Context::new(*crate::tests::fake_gpu::FakeGpu::default().caps(), 1.0)
    }

    /// Shared targets of `names`, as a frame begins them.
    fn targets(context: &mut Context, names: &[&str]) -> SharedTargets {
        let kind = TextureChannelDataType::UnsignedByte;
        let size = Size::new(4, 4);
        let targets = names
            .iter()
            .map(|&name| SharedTargetEntry {
                name: Arc::from(name),
                kind,
                max_scale: None,
                size,
                target: Target::new(context, size, kind, Rgba::TRANSPARENT),
            })
            .collect();
        SharedTargets { targets, active: true, ..SharedTargets::default() }
    }

    /// Makes the draws of the frame's layer at `index`, which reads `reads`
    /// and is routed into `to`, and returns whether its route stands.
    fn layer(targets: &mut SharedTargets, index: usize, reads: &[&str], to: Option<usize>) -> bool {
        targets.begin_layer(index, to);
        let id = format!("layer {index}");
        for name in reads {
            targets.read(&id, name);
        }
        targets.end_layer(&id)
    }

    fn shared(order: &[Run]) -> Vec<usize> {
        order
            .iter()
            .filter_map(|run| match run {
                Run::Shared(target) => Some(*target),
                Run::Own(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_target_draws_after_its_writers_and_before_its_readers_wherever_they_are() {
        let mut context = context();
        let mut targets = targets(&mut context, &["a", "b"]);
        // A reader of `b` below the layer that draws `b` from `a`, and `a`'s
        // writer at the top.
        assert!(layer(&mut targets, 0, &["b"], None));
        assert!(layer(&mut targets, 1, &["a"], Some(1)));
        assert!(layer(&mut targets, 2, &[], Some(0)));
        targets.finish_frame();
        assert_eq!(targets.order(), [Run::Own(2), Run::Shared(0), Run::Own(1), Run::Shared(1), Run::Own(0)]);
        assert_eq!(vec![1], targets.writers(1).collect::<Vec<_>>());
    }

    #[test]
    fn the_layers_routed_into_a_target_draw_in_one_pass_in_their_order() {
        let mut context = context();
        let mut targets = targets(&mut context, &["a"]);
        for index in 0..5 {
            assert!(layer(&mut targets, index, &[], Some(0)));
        }
        assert!(layer(&mut targets, 5, &["a"], None));
        targets.finish_frame();
        assert_eq!(vec![0], shared(targets.order()));
        assert_eq!(vec![0, 1, 2, 3, 4], targets.writers(0).collect::<Vec<_>>());
    }

    #[test]
    fn a_route_that_would_make_a_target_read_what_it_draws_is_refused() {
        let mut context = context();
        let mut targets = targets(&mut context, &["a", "b"]);
        assert!(!layer(&mut targets, 0, &["a"], Some(0)), "a layer that reads its own target");
        assert!(layer(&mut targets, 1, &["a"], Some(1)));
        assert!(!layer(&mut targets, 2, &["b"], Some(0)), "a layer that draws `a` from `b`, which is drawn from `a`");
        targets.finish_frame();
        assert_eq!(vec![0, 1], shared(targets.order()));
        assert_eq!(0, targets.writers(0).count());
    }

    #[test]
    fn a_frame_without_routes_or_reads_orders_nothing() {
        let mut context = context();
        let mut targets = targets(&mut context, &["a"]);
        assert!(layer(&mut targets, 0, &[], None));
        assert!(layer(&mut targets, 1, &["elsewhere"], None));
        targets.finish_frame();
        assert_eq!(targets.order(), []);
    }

    #[test]
    fn a_layer_warns_once_while_consecutive_frames_draw_it_otherwise() {
        let mut warnings = Warnings::default();
        assert!(warnings.warn("a", Warning::Undeclared, "t"));
        assert!(!warnings.warn("a", Warning::Undeclared, "t"));
        assert!(warnings.warn("a", Warning::Cycle, "t"), "another warning of the layer");
        for _ in 0..3 {
            warnings.end_frame();
            assert!(!warnings.warn("a", Warning::Undeclared, "t"));
        }
        // A frame that draws the layer as routed ends the streak.
        warnings.end_frame();
        warnings.end_frame();
        assert!(warnings.warn("a", Warning::Undeclared, "t"));
    }

    #[test]
    fn target_max_scale_clamps_to_pixel_ratio_and_none_uses_device() {
        let phone = Size::new(1170, 2532);
        assert_eq!(resolve_target_size(phone, 3.0, None), Size::new(1170, 2532));
        assert_eq!(resolve_target_size(phone, 3.0, Some(1.0)), Size::new(390, 844));
        assert_eq!(resolve_target_size(phone, 3.0, Some(0.5)), Size::new(195, 422));
        assert_eq!(resolve_target_size(phone, 3.0, Some(4.0)), Size::new(1170, 2532));
        let lo_dpi = Size::new(512, 256);
        assert_eq!(resolve_target_size(lo_dpi, 1.0, Some(2.0)), Size::new(512, 256));
        assert_eq!(resolve_target_size(lo_dpi, 1.0, Some(0.5)), Size::new(256, 128));
    }

    #[test]
    fn mixed_scale_targets_cache_depth_stencils_per_size_and_prune_stale_sizes() {
        let mut gpu = crate::tests::fake_gpu::FakeGpu::default();
        let mut context = Context::new(*gpu.caps(), 1.0);
        let mut shared = SharedTargets::default();
        let routing = Routing {
            targets: vec![
                (Arc::from("half"), TextureChannelDataType::UnsignedByte, Some(0.5)),
                (Arc::from("logical"), TextureChannelDataType::HalfFloat, Some(1.0)),
                (Arc::from("device"), TextureChannelDataType::UnsignedByte, None),
            ],
            routes: Vec::new(),
        };
        shared.begin_frame(&mut Resources::new(&mut gpu, &mut context), &routing, Size::new(600, 300), 3.0);
        assert_eq!(shared.info("half"), Some((Size::new(100, 50), TextureChannelDataType::UnsignedByte)));
        assert_eq!(shared.info("logical"), Some((Size::new(200, 100), TextureChannelDataType::HalfFloat)));
        assert_eq!(shared.info("device"), Some((Size::new(600, 300), TextureChannelDataType::UnsignedByte)));
        for i in 0..3 {
            let pass = shared.pass(&mut gpu, &mut context, i).unwrap();
            assert_eq!(pass.size, shared.size(i));
        }
        assert_eq!(shared.depth_stencils.len(), 3);
        // Reusing a size doesn't allocate another depth-stencil.
        let _ = shared.pass(&mut gpu, &mut context, 0).unwrap();
        assert_eq!(shared.depth_stencils.len(), 3);
        // Dropping targets prunes unused depth-stencil sizes.
        let smaller = Routing {
            targets: vec![(Arc::from("logical"), TextureChannelDataType::HalfFloat, Some(1.0))],
            routes: Vec::new(),
        };
        shared.begin_frame(&mut Resources::new(&mut gpu, &mut context), &smaller, Size::new(600, 300), 3.0);
        assert_eq!(shared.depth_stencils.len(), 1);
        assert_eq!(shared.depth_stencils[0].0, Size::new(200, 100));
    }
}
