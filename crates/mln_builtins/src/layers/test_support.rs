//! What the layers' tests share: resources over a GPU to upload to, and
//! features and geometries to lay out.

use std::borrow::Cow;

use geometry::Point;
use mln_style::feature::{GeometryCollection, GeometryCoordinates, GeometryTileFeature, PropertyMap, Value};
use mln_style::geometry::FeatureType;

/// Runs `f` with resources over the `Gpu` of a headless WebGPU backend,
/// which it then tears down. Skipped where no WebGPU adapter is available
/// unless `MLN_RENDER_BACKEND` asks for `webgpu`.
pub(crate) fn with_resources(f: impl FnOnce(&mut mln_engine::draw::Resources<'_>)) {
    use mln_gfx::RendererBackend as _;
    let requested = std::env::var("MLN_RENDER_BACKEND").is_ok_and(|backend| backend.eq_ignore_ascii_case("webgpu"));
    let device = match mln_webgpu::Device::new(None) {
        Ok(device) => device,
        Err(error) if error.kind == mln_gfx::ErrorKind::Unsupported && !requested => {
            eprintln!("skipped: {error}");
            return;
        }
        Err(error) => panic!("WebGPU device: {error}"),
    };
    let mut backend = mln_webgpu::RendererBackend::new(&device);
    mln_engine::draw::Resources::with_test_resources(backend.gpu(), f);
}

/// The geometry of these rings or lines.
pub(crate) fn collection(rings: &[&[(i16, i16)]]) -> GeometryCollection {
    GeometryCollection::from(
        rings
            .iter()
            .map(|ring| ring.iter().map(|&(x, y)| Point::new(x, y)).collect::<GeometryCoordinates>())
            .collect::<Vec<_>>(),
    )
}

/// The closed ring of the rectangle from `(x0, y0)` to `(x1, y1)`.
pub(crate) fn square(x0: i16, y0: i16, x1: i16, y1: i16) -> GeometryCollection {
    collection(&[&[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]])
}

/// A feature of a type, properties and geometry.
pub(crate) struct TestFeature {
    pub(crate) type_: FeatureType,
    pub(crate) properties: PropertyMap,
    pub(crate) geometry: GeometryCollection,
}

impl TestFeature {
    /// A feature of `type_` without properties.
    pub(crate) fn new(type_: FeatureType, geometry: &GeometryCollection) -> Self {
        TestFeature { type_, properties: PropertyMap::new(), geometry: geometry.clone() }
    }
}

impl GeometryTileFeature for TestFeature {
    fn feature_type(&self) -> FeatureType {
        self.type_
    }

    fn value(&self, key: &str) -> Option<Value> {
        self.properties.get(key).cloned()
    }

    fn geometries(&self) -> Result<Cow<'_, GeometryCollection>, mln_style::error::Error> {
        Ok(Cow::Borrowed(&self.geometry))
    }
}
