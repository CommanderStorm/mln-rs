//! A vector tile laid out into buckets by some of a style's layers, as the job
//! that a tile worker runs: the layers' features selected and evaluated, and
//! their vertices, indices and paint data built, with the feature index.
//!
//! The layout is the renderer's, reached through its `bench` entry points
//! (`mln_engine::bench`).

use std::sync::Arc;

use mln_engine::bench::TileLayout;
use mln_engine::tile::TileData;
use mln_engine::tile::cut::{Ancestor, Cut, CutData};
use mln_style::Style;
use mln_style::tile_id::CanonicalTileID;
use serde_json::json;

use super::{
    DENSE, SPARSE, StreetLayout, StreetTile, asset_path, loaded_liberty, registry, tile_bytes, tile_data, with_sprite,
};
use crate::scenario::{Bench, Kind, Scenario};
use crate::support::fixtures::{Fixtures, Tiles};

pub(crate) const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "micro/layout/fill/sparse",
        kind: Kind::Micro,
        question: "What does laying out a sparse tile's fill layers cost?",
        run: fill_sparse,
    },
    Scenario {
        name: "micro/layout/fill/dense",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's fill layers cost?",
        run: fill_dense,
    },
    Scenario {
        name: "micro/layout/line/sparse",
        kind: Kind::Micro,
        question: "What does laying out a sparse tile's line layers cost?",
        run: line_sparse,
    },
    Scenario {
        name: "micro/layout/line/dense",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's line layers cost?",
        run: line_dense,
    },
    Scenario {
        name: "micro/layout/fill-extrusion/sparse",
        kind: Kind::Micro,
        question: "What does laying out a sparse tile's extruded buildings cost?",
        run: fill_extrusion_sparse,
    },
    Scenario {
        name: "micro/layout/fill-extrusion/dense",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's extruded buildings cost?",
        run: fill_extrusion_dense,
    },
    Scenario {
        name: "micro/layout/symbol/sparse",
        kind: Kind::Micro,
        question: "What does laying out a sparse tile's labels and icons cost?",
        run: symbol_sparse,
    },
    Scenario {
        name: "micro/layout/symbol/dense",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's labels and icons cost?",
        run: symbol_dense,
    },
    Scenario {
        name: "micro/layout/sort-key/sparse",
        kind: Kind::Micro,
        question: "What does laying out a sparse tile's points of interest cost, as labels and circles ordered by their rank?",
        run: sort_key_sparse,
    },
    Scenario {
        name: "micro/layout/sort-key/dense",
        kind: Kind::Micro,
        question: "What does laying out a dense tile's points of interest cost, as labels and circles ordered by their rank?",
        run: sort_key_dense,
    },
    Scenario {
        name: "micro/layout/cut/sparse",
        kind: Kind::Micro,
        question: "What does laying out the tiles cut from a sparse tile two zooms past its tileset's last cost?",
        run: cut_sparse,
    },
    Scenario {
        name: "micro/layout/cut/dense",
        kind: Kind::Micro,
        question: "What does laying out the tiles cut from a dense tile two zooms past its tileset's last cost?",
        run: cut_dense,
    },
];

/// The sparse street tile ([`SPARSE`]) laid out by Liberty's 16 fill
/// layers: land use and cover, water, parks and buildings.
fn fill_sparse(bench: &mut Bench) {
    lay_out(bench, "fill", SPARSE);
}

/// [`fill_sparse`] for the dense tile ([`DENSE`]).
fn fill_dense(bench: &mut Bench) {
    lay_out(bench, "fill", DENSE);
}

/// The sparse street tile laid out by Liberty's 67 line layers: roads by
/// class, with casings, dashes and bridges, rails, waterways and borders.
fn line_sparse(bench: &mut Bench) {
    lay_out(bench, "line", SPARSE);
}

/// [`line_sparse`] for the dense tile.
fn line_dense(bench: &mut Bench) {
    lay_out(bench, "line", DENSE);
}

/// The sparse street tile laid out by Liberty's fill-extrusion layer, its
/// buildings in 3D.
fn fill_extrusion_sparse(bench: &mut Bench) {
    lay_out(bench, "fill-extrusion", SPARSE);
}

/// [`fill_extrusion_sparse`] for the dense tile.
fn fill_extrusion_dense(bench: &mut Bench) {
    lay_out(bench, "fill-extrusion", DENSE);
}

/// The sparse street tile laid out by Liberty's 25 symbol layers: the
/// labels of places, roads, water and points of interest, the icons of
/// points of interest and road shields, their text shaped with the
/// snapshot's glyphs and their icons from its sprite.
fn symbol_sparse(bench: &mut Bench) {
    lay_out(bench, "symbol", SPARSE);
}

/// [`symbol_sparse`] for the dense tile.
fn symbol_dense(bench: &mut Bench) {
    lay_out(bench, "symbol", DENSE);
}

/// The sparse street tile's 83 points of interest, of 33 distinct ranks,
/// laid out by a label layer and a circle layer ([`ranked_pois`]), each
/// ordering its features by a sort key read from each feature's `rank`, as
/// a style ranks its labels.
fn sort_key_sparse(bench: &mut Bench) {
    run_layout(bench, ranked_pois, |_| true, SPARSE);
}

/// [`sort_key_sparse`] for the dense tile's 5,137 points of interest, of
/// 379 distinct ranks.
fn sort_key_dense(bench: &mut Bench) {
    run_layout(bench, ranked_pois, |_| true, DENSE);
}

/// The sparse street tile's 16 tiles of zoom 16, two past the street
/// tiles' last, each cut from it as a map shows them, laid out by Liberty's
/// layers and a circle and a heatmap layer over its points of interest
/// ([`liberty_with_points`]): the layer types whose layouts read a cut
/// feature's geometry. The tiles share the street tile's data, which each
/// run decodes afresh, once for all of them.
fn cut_sparse(bench: &mut Bench) {
    lay_out_cut(bench, SPARSE);
}

/// [`cut_sparse`] for the dense tile.
fn cut_dense(bench: &mut Bench) {
    lay_out_cut(bench, DENSE);
}

/// Liberty as a map holds it once it has loaded, with circles and a heatmap
/// of the points of interest above its layers, as an application adds them.
fn liberty_with_points(fixtures: &Fixtures) -> Style {
    let mut style = fixtures.style_value(Tiles::Street);
    let layers = style["layers"].as_array_mut().expect("a style's layers");
    for (id, kind) in [("poi-circles", "circle"), ("poi-heatmap", "heatmap")] {
        layers.push(json!({ "id": id, "type": kind, "source": "openmaptiles", "source-layer": "poi" }));
    }
    with_sprite(fixtures, Style::from_json(&registry(), &style.to_string()).expect("the style parses"))
}

/// Liberty's sources and sprite with two layers over every point of
/// interest, labels with icons and circles, each ordering its features by
/// a sort key of their `rank`, as a style ranks them within one layer
/// where Liberty splits them into layers by rank.
fn ranked_pois(fixtures: &Fixtures) -> Style {
    let mut style = fixtures.style_value(Tiles::Street);
    let sort_key = json!(["get", "rank"]);
    style["layers"] = json!([
        {
            "id": "poi-labels", "type": "symbol", "source": "openmaptiles", "source-layer": "poi",
            "layout": {
                "symbol-sort-key": sort_key, "icon-image": ["get", "class"],
                "text-field": ["get", "name"], "text-font": ["Noto Sans Regular"], "text-size": 12,
                "text-anchor": "top", "text-offset": [0, 0.6],
            },
        },
        {
            "id": "poi-circles", "type": "circle", "source": "openmaptiles", "source-layer": "poi",
            "layout": { "circle-sort-key": sort_key },
        },
    ]);
    with_sprite(fixtures, Style::from_json(&registry(), &style.to_string()).expect("the style parses"))
}

fn lay_out(bench: &mut Bench, layer_type: &str, tile: StreetTile) {
    run_layout(bench, loaded_liberty, |kind| kind == layer_type, tile);
}

fn run_layout(bench: &mut Bench, style: fn(&Fixtures) -> Style, include: impl Fn(&str) -> bool, tile: StreetTile) {
    let fixtures = Fixtures::open(bench);
    let layout = StreetLayout::new(&fixtures, &style(&fixtures), include, tile.id);
    for _ in 0..tile.repeats {
        let laid_out = bench.measure(|| layout.job.run(layout.data()));
        let laid_out = laid_out.unwrap_or_else(|error| panic!("{error}"));
        assert!(laid_out.buckets() > 0, "the tile has features for the layers");
    }
    bench.per("tile", tile.repeats);
}

fn lay_out_cut(bench: &mut Bench, tile: StreetTile) {
    const DZ: u8 = 2;
    let fixtures = Fixtures::open(bench);
    let bytes = tile_bytes(&fixtures, Tiles::Street, tile.id);
    let (z, x, y) = tile.id;
    let cut_data = |ancestor: &Arc<Ancestor>, cut| TileData::Cut(Arc::new(CutData::new(Arc::clone(ancestor), cut)));
    let jobs: Vec<(TileLayout, Cut)> = {
        let style = liberty_with_points(&fixtures);
        let ancestor = Arc::new(Ancestor::new(tile_data(Tiles::Street, &bytes)));
        let load = |url: &str| Some(fixtures.read(&asset_path(url)));
        let side = 1 << DZ;
        (0..side * side)
            .map(|index| {
                let id = (z + DZ, (x << DZ) + index % side, (y << DZ) + index / side);
                let cut = Cut::of(&CanonicalTileID::new(id.0, id.1, id.2), z).expect("a deeper tile");
                let data = cut_data(&ancestor, cut);
                let job = TileLayout::new(&mln_builtins::registry(), &style, "openmaptiles", |_| true, id, &data, load)
                    .unwrap_or_else(|error| panic!("{error}"));
                (job, cut)
            })
            .collect()
    };
    for _ in 0..tile.repeats {
        let laid_out = bench.measure(|| {
            let ancestor = Arc::new(Ancestor::new(tile_data(Tiles::Street, &bytes)));
            jobs.iter().map(|(job, cut)| job.run(cut_data(&ancestor, *cut))).collect::<Vec<_>>()
        });
        for laid_out in laid_out {
            let laid_out = laid_out.unwrap_or_else(|error| panic!("{error}"));
            assert!(laid_out.buckets() > 0, "the tile has features for the layers");
        }
    }
    bench.per("tile", tile.repeats * jobs.len() as u64);
}
