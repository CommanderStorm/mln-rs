//! The registrations: what [`register_builtins`] adds, once.

use mln_engine::RegistryBuilder;
use mln_style::crs::Crs;
use mln_style::expression::functions::RegisterError;

use crate::sources::GeoJsonSource;
use crate::{register_builtins, registry};

#[test]
fn the_builtins_and_a_source_type_register_once() {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).unwrap();
    assert!(matches!(register_builtins(&mut builder), Err(RegisterError::Duplicate(_))));
    let mut builder = RegistryBuilder::new();
    builder.add_source_type::<GeoJsonSource>().unwrap();
    assert_eq!(builder.add_source_type::<GeoJsonSource>(), Err(RegisterError::Duplicate("geojson".to_owned())));
}

#[test]
fn builtins_register_the_identity_projection() {
    let mut builder = RegistryBuilder::new();
    register_builtins(&mut builder).unwrap();
    for registry in [builder.build(), registry()] {
        let identity = registry.style().projection("identity").expect("identity");
        assert_eq!(identity.tile_matrix_set(), Crs::identity().tile_matrix_set);
    }
}

#[test]
fn builtins_register_five_source_types() {
    let names: Vec<_> = registry().style().source_types().map(|source_type| source_type.info().name).collect();
    assert_eq!(names, ["geojson", "image", "raster", "raster-dem", "vector"]);
}
