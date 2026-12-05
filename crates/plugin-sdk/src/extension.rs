//! Style extension members, compiled camera/zoom expressions, shared-target
//! routing, and multi-part plugin registration.

use std::any::Any;

use crate::backend::{CompiledExprHandle, ExprCompileCxBackend, RoutesBackend, StyleViewBackend};
use crate::error::Result;
use crate::layer::LayerPlugin;
use crate::types::{Color, TextureChannelType, Vec2};

/// Where a style extension member appears in style JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberPlace {
    /// The style's root object.
    Root,
    /// Any layer object in the style.
    Layer,
}

#[derive(Debug)]
enum ExprInner<T> {
    Constant(T),
    Host(Box<dyn CompiledExprHandle>),
}

/// A compiled constant or camera/zoom/global-state expression for a style
/// extension member.
///
/// Built via [`ExprCompileCx`] during [`StyleMember::parse`] (or inline via
/// [`CompiledExpr::constant`]) and evaluated in [`crate::EvaluateCx`].
#[derive(Debug)]
pub struct CompiledExpr<T> {
    inner: ExprInner<T>,
}

impl<T> CompiledExpr<T> {
    /// Creates an inline constant expression that requires no host evaluation.
    #[must_use]
    pub const fn constant(value: T) -> Self {
        Self { inner: ExprInner::Constant(value) }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn from_handle(inner: Box<dyn CompiledExprHandle>) -> Self {
        Self { inner: ExprInner::Host(inner) }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn constant_value(&self) -> Option<&T> {
        match &self.inner {
            ExprInner::Constant(value) => Some(value),
            ExprInner::Host(_) => None,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn handle(&self) -> Option<&dyn CompiledExprHandle> {
        match &self.inner {
            ExprInner::Constant(_) => None,
            ExprInner::Host(handle) => Some(&**handle),
        }
    }
}

/// Host context passed to [`StyleMember::parse`] for compiling embedded
/// camera/zoom/global-state expressions.
pub struct ExprCompileCx<'a> {
    backend: &'a mut dyn ExprCompileCxBackend,
}

impl<'a> ExprCompileCx<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn ExprCompileCxBackend) -> Self {
        Self { backend }
    }

    /// Compiles a JSON number constant, legacy stops object, or
    /// camera/zoom/global-state expression into a [`CompiledExpr<f32>`].
    ///
    /// Data expressions (`["get", ...]`, feature-state, etc.) are rejected.
    pub fn compile_f32(&mut self, json: &str) -> Result<CompiledExpr<f32>> {
        self.backend.compile_f32(json)
    }

    /// Compiles a JSON color string, legacy stops object, or
    /// camera/zoom/global-state expression into a [`CompiledExpr<Color>`].
    ///
    /// Data expressions (`["get", ...]`, feature-state, etc.) are rejected.
    pub fn compile_color(&mut self, json: &str) -> Result<CompiledExpr<Color>> {
        self.backend.compile_color(json)
    }

    /// Compiles a JSON 2-element number array, legacy stops object, or
    /// camera/zoom/global-state expression into a [`CompiledExpr<Vec2>`].
    ///
    /// Data expressions (`["get", ...]`, feature-state, etc.) are rejected.
    pub fn compile_vec2(&mut self, json: &str) -> Result<CompiledExpr<Vec2>> {
        self.backend.compile_vec2(json)
    }
}

/// A namespaced style extension member (`<namespace>:<name>`) on the style root
/// or on every layer.
pub trait StyleMember: Send + Sync + 'static {
    /// Namespaced JSON key, e.g. `"org.maplibre:targets"`.
    fn name(&self) -> &str;

    /// Whether this member appears on the style root or on any layer.
    fn place(&self) -> MemberPlace;

    /// Parses and validates `json` once when the style is loaded or edited.
    fn parse(&self, json: &str, cx: &mut ExprCompileCx<'_>) -> Result<Box<dyn Any + Send + Sync>>;
}

/// Read-only view of a style passed to [`TargetRouter::route`].
pub struct StyleView<'a> {
    backend: &'a dyn StyleViewBackend,
}

impl<'a> StyleView<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a dyn StyleViewBackend) -> Self {
        Self { backend }
    }

    /// Returns the parsed value of root extension member `name`, if set and of type `T`.
    #[must_use]
    pub fn root_member<T: 'static>(&self, name: &str) -> Option<&T> {
        self.backend.root_member_any(name)?.downcast_ref()
    }

    /// Returns the number of layers in the style.
    #[must_use]
    pub fn layer_count(&self) -> usize {
        self.backend.layer_count()
    }

    /// Returns the ID of the layer at `index`, if in range.
    #[must_use]
    pub fn layer_id(&self, index: usize) -> Option<&str> {
        self.backend.layer_id(index)
    }

    /// Returns the parsed value of layer extension member `name` on layer `index`,
    /// if in range, set, and of type `T`.
    #[must_use]
    pub fn layer_member<T: 'static>(&self, index: usize, name: &str) -> Option<&T> {
        self.backend.layer_member_any(index, name)?.downcast_ref()
    }
}

/// Collector passed to [`TargetRouter::route`] for declaring shared render
/// targets and routing layers into them.
pub struct Routes<'a> {
    backend: &'a mut dyn RoutesBackend,
}

impl<'a> Routes<'a> {
    #[doc(hidden)]
    #[must_use]
    pub fn from_backend(backend: &'a mut dyn RoutesBackend) -> Self {
        Self { backend }
    }

    /// Declares a shared render target `name` with the given channel precision
    /// at full device resolution.
    pub fn target(&mut self, name: &str, channel_type: TextureChannelType) -> Result<()> {
        self.backend.target(name, channel_type)
    }

    /// Declares a shared render target `name` with the given channel precision
    /// and an optional `max_scale` cap (texels per logical pixel).
    ///
    /// `None` leaves the target uncapped at full device resolution; `Some(cap)`
    /// caps its effective scale to `pixel_ratio.min(cap)`.
    pub fn target_with_max_scale(
        &mut self,
        name: &str,
        channel_type: TextureChannelType,
        max_scale: Option<f32>,
    ) -> Result<()> {
        self.backend.target_with_max_scale(name, channel_type, max_scale)
    }

    /// Routes the draws of `layer_id` into the shared target `target_name`
    /// instead of the map.
    pub fn route(&mut self, layer_id: &str, target_name: &str) -> Result<()> {
        self.backend.route(layer_id, target_name)
    }
}

/// Declares shared render targets and routes layers into them from a style's
/// extension members.
pub trait TargetRouter: Send + Sync + 'static {
    /// Inspects `style` and declares shared targets and layer routes on `routes`.
    fn route(&self, style: &StyleView<'_>, routes: &mut Routes<'_>);
}

/// Host-agnostic registration surface implemented by both in-process
/// (`mln_engine::RegistryBuilder`) and C ABI (`mln_plugin_c::RegistryBuilder`)
/// registry builders.
pub trait PluginRegistrar {
    /// Registers a custom [`LayerPlugin`].
    fn add_layer_plugin<P: LayerPlugin>(&mut self, plugin: P) -> Result<()>;

    /// Registers a style extension [`StyleMember`].
    fn add_member_plugin<M: StyleMember>(&mut self, member: M) -> Result<()>;

    /// Registers a shared-target [`TargetRouter`].
    fn add_router_plugin<R: TargetRouter>(&mut self, router: R) -> Result<()>;
}
