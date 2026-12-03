// A tile's features borrow their layer, and a symbol layout lives across
// worker messages while it waits for glyphs and images, so a SymbolFeature
// keeps an owned copy of what the layout reads: type, id, properties and
// geometry, which line merging changes.

use std::borrow::Cow;

use mln_engine::text::TaggedString;
use mln_style::expression::image::Image;
use mln_style::feature::{GeometryCollection, GeometryTileFeature, Identifier, PropertyMap, ValueRef};
use mln_style::geometry::FeatureType;

#[derive(Clone, Debug)]
pub(crate) struct SymbolFeature {
    feature_type: FeatureType,
    id: Identifier,
    properties: PropertyMap,
    /// The feature's own geometry, once `geometry` is no longer it.
    original_geometry: Option<GeometryCollection>,
    /// The geometry to lay out, which `merge_lines` merges.
    geometry: GeometryCollection,
    pub(crate) formatted_text: Option<TaggedString>,
    pub(crate) icon: Option<Image>,
    pub(crate) sort_key: f32,
    pub(crate) index: usize,
}

impl SymbolFeature {
    /// A copy of `feature`, whose geometry is `geometry`.
    pub(crate) fn new(feature: &dyn GeometryTileFeature, geometry: GeometryCollection) -> Self {
        SymbolFeature {
            feature_type: feature.feature_type(),
            id: feature.id(),
            properties: feature.properties().into_owned(),
            original_geometry: None,
            geometry,
            formatted_text: None,
            icon: None,
            sort_key: 0.0,
            index: 0,
        }
    }

    /// The geometry to lay out.
    pub(crate) fn geometry(&self) -> &GeometryCollection {
        &self.geometry
    }

    /// The geometry to lay out, to change. The feature keeps its own.
    pub(crate) fn geometry_mut(&mut self) -> &mut GeometryCollection {
        if self.original_geometry.is_none() {
            self.original_geometry = Some(self.geometry.clone());
        }
        &mut self.geometry
    }

    /// Lays out `geometry` in place of the geometry to lay out. The feature
    /// keeps its own.
    pub(crate) fn set_geometry(&mut self, geometry: GeometryCollection) {
        let replaced = std::mem::replace(&mut self.geometry, geometry);
        self.original_geometry.get_or_insert(replaced);
    }
}

impl GeometryTileFeature for SymbolFeature {
    fn feature_type(&self) -> FeatureType {
        self.feature_type
    }

    fn value_ref(&self, key: &str) -> Option<ValueRef<'_>> {
        self.properties.get(key).map(ValueRef::from)
    }

    fn properties(&self) -> Cow<'_, PropertyMap> {
        Cow::Borrowed(&self.properties)
    }

    fn id(&self) -> Identifier {
        self.id.clone()
    }

    fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, mln_style::error::Error> {
        Ok(Cow::Borrowed(self.original_geometry.as_ref().unwrap_or(&self.geometry)))
    }
}
