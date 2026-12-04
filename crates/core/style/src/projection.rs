use std::sync::Arc;

use crate::conversion::to_value::make_style_property;
use crate::conversion::{Convertible, Error};
use crate::expression::{EvaluationContext, Functions, GlobalStateMap};
use crate::feature::Value;
use crate::property::convert::{check_elevation, convert_property_value};
use crate::property::table::{Kind, StyleProperty};
use crate::property::value::{PropertyValue, StyleValue as _};
use crate::subdivision_granularity::SubdivisionGranularitySetting;
use crate::types::{ProjectionDefinition, ProjectionType, projection_type_from_name};

/// The name of the built-in identity projection, which passes longitude and
/// latitude straight through as CRS coordinates.
pub(crate) const IDENTITY_PROJECTION_NAME: &str = "identity";

/// Whether `name` is a valid custom namespaced projection name: non-empty and
/// containing a colon (such as `EPSG:3413`) or a dot (such as
/// `org.maplibre.planar`).
#[must_use]
pub(crate) fn is_namespaced_projection_name(name: &str) -> bool {
    !name.is_empty() && (name.contains(':') || name.contains('.'))
}

/// Whether `name`, as a plain `projection.type`, names a registered
/// projection: either built-in [`IDENTITY_PROJECTION_NAME`] or a custom
/// namespaced name ([`is_namespaced_projection_name`]). Bare names other than
/// `identity` are reserved for style-spec built-in projections.
#[must_use]
pub(crate) fn is_registered_projection_name(name: &str) -> bool {
    name == IDENTITY_PROJECTION_NAME || is_namespaced_projection_name(name)
}

/// The style's root `projection` object.
///
/// Its `type` is a built-in projection, a transition or an expression
/// between built-in projections, or the plain name of a registered
/// projection, which the map looks up in its registry. A registered
/// projection draws flat, as Mercator does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    kind: PropertyValue<ProjectionDefinition>,
    /// The registered projection that `type` names, with `kind` undefined.
    registered_name: Option<String>,
}

impl Projection {
    #[must_use]
    pub fn new() -> Self {
        Projection::default()
    }

    #[cfg(test)]
    pub(crate) fn set_property(
        &mut self,
        name: &str,
        value: &Convertible<'_>,
        functions: &Arc<Functions>,
    ) -> Option<Error> {
        if name != "type" {
            return Some(Error::new("projection doesn't support this property"));
        }
        let mut error = Error::default();
        if self.set_type_json(value, functions, &mut error).is_none() {
            return Some(error);
        }
        None
    }

    #[must_use]
    pub(crate) fn property(&self, name: &str) -> StyleProperty {
        if name != "type" {
            return StyleProperty::default();
        }
        match &self.registered_name {
            Some(registered_name) => StyleProperty::new(Value::String(registered_name.clone()), Kind::Constant),
            None => make_style_property(&self.kind),
        }
    }

    #[must_use]
    pub(crate) fn default_type() -> ProjectionDefinition {
        ProjectionDefinition::default()
    }

    /// The built-in projection that `type` gives, or the transition or
    /// expression between built-in projections; undefined when it names a
    /// registered projection ([`registered_name`](Self::registered_name)).
    #[must_use]
    pub fn kind(&self) -> PropertyValue<ProjectionDefinition> {
        self.kind.clone()
    }

    /// Sets `type` to a built-in projection, or a transition or expression
    /// between built-in projections.
    pub fn set_type(&mut self, kind: PropertyValue<ProjectionDefinition>) {
        self.kind = kind;
        self.registered_name = None;
    }

    /// The registered projection that `type` names, if it names one.
    #[must_use]
    pub fn registered_name(&self) -> Option<&str> {
        self.registered_name.as_deref()
    }

    /// Sets `type` to the plain name of a registered projection, which the
    /// map looks up in its registry, as a style's `projection` names one.
    /// Fails with [`ErrorKind::InvalidArgument`](crate::error::ErrorKind) for
    /// a name that isn't a registered projection name.
    pub fn set_registered_name(&mut self, name: &str) -> Result<(), crate::error::Error> {
        if !is_registered_projection_name(name) {
            return Err(crate::error::Error::invalid_argument(format!(
                "\"{name}\" doesn't name a registered projection: use a namespaced name with a colon or dot"
            )));
        }
        self.kind = PropertyValue::Undefined;
        self.registered_name = Some(name.to_owned());
        Ok(())
    }

    /// Whether the type reads the global state property `name`, or any
    /// global state property when `name` is `None`.
    #[must_use]
    pub(crate) fn reads_global_state(&self, name: Option<&str>) -> bool {
        let refs = self.kind.as_expression().and_then(|expression| expression.global_state_refs());
        match (refs, name) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(refs), Some(name)) => refs.contains(name),
        }
    }

    /// Makes [`evaluate`](Self::evaluate) read `global-state` from
    /// `global_state`.
    pub(crate) fn capture_global_state(&mut self, global_state: &Arc<GlobalStateMap>) {
        if let Some(expression) = self.kind.as_expression_mut() {
            expression.capture_global_state(Some(Arc::clone(global_state)));
        }
    }

    /// How finely tiles are subdivided for this projection, for the life of
    /// the style: anything that can render a globe at some zoom gets the
    /// globe granularity, so the Mercator hand-off at high zoom reuses the
    /// same tiles.
    #[must_use]
    pub fn subdivision_granularity(&self) -> SubdivisionGranularitySetting {
        if self.kind.is_undefined()
            || self.kind.as_constant().is_some_and(|t| *t == ProjectionDefinition::new(ProjectionType::Mercator))
        {
            return SubdivisionGranularitySetting::none();
        }
        SubdivisionGranularitySetting::globe()
    }

    /// The definition at a zoom level and the style's global state, with
    /// `globe` resolved; `mercator` when the style does not set one, and for
    /// a registered projection.
    #[must_use]
    pub fn evaluate(&self, zoom: f64) -> ProjectionDefinition {
        let definition = match &self.kind {
            PropertyValue::Undefined => Projection::default_type(),
            PropertyValue::Constant(definition) => *definition,
            PropertyValue::Expression(expression) => {
                expression.evaluate(&EvaluationContext::new(zoom), Projection::default_type())
            }
        };
        definition.at_zoom(zoom)
    }

    /// Sets `type` from its style JSON `value`, whose expressions parse
    /// against `functions`. `None`, with `error` set, for a value that is no
    /// projection.
    fn set_type_json(&mut self, value: &Convertible<'_>, functions: &Arc<Functions>, error: &mut Error) -> Option<()> {
        if let Some(name) = value.to_string()
            && projection_type_from_name(&name).is_none()
            && is_registered_projection_name(&name)
        {
            self.kind = PropertyValue::Undefined;
            self.registered_name = Some(name);
            return Some(());
        }
        let kind = convert_property_value::<ProjectionDefinition>(value, error, false, false, true, functions)?;
        if let Err(elevation) = check_elevation(kind.dependencies(), false) {
            *error = elevation;
            return None;
        }
        self.set_type(kind);
        Some(())
    }
}

/// Converts the style's `projection`, whose expressions parse against
/// `functions`.
pub fn convert_projection(
    value: &Convertible<'_>,
    functions: &Arc<Functions>,
    error: &mut Error,
) -> Option<Projection> {
    if !value.is_object() {
        error.message = "projection must be an object".to_owned();
        return None;
    }

    let mut projection = Projection::new();

    if let Some(kind) = value.object_member("type") {
        projection.set_type_json(&kind, functions, error)?;
    }

    Some(projection)
}

#[cfg(test)]
#[path = "projection_test.rs"]
mod tests;
