// A tile's layout in two stages, and the job that runs them.

use std::collections::BTreeMap;
use std::sync::Arc;

use geo_types::{Geometry, LineString, Polygon};
use mln_style::bitmap::PremultipliedImage;
use mln_style::collections::{VecMap, VecSet};
use mln_style::crs::WorldMapping;
use mln_style::feature::{Feature, Identifier, PropertyMap};
use mln_style::image::StyleImage;
use mln_style::size::Size;
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;
use serde_json::json;

use super::{Dependencies, LayoutInput, LayoutParams, Resolved, build, discover};
use crate::image::image_store::ImageType;
use crate::layer::group_by_layout::LayerGroup;
use crate::layer::layer_type::ErasedEvaluatedLayer;
use crate::map::MapMode;
use crate::tests::layer;
use crate::text::atlas::{ImagePosition, RectU16};
use crate::text::glyph::{GlyphDependencies, GlyphFont, GlyphID};
use crate::text::tagged_string::font_stack_hash;
use crate::tile::{OverscaledTileID, TileData, TileLayers};
use crate::worker::job::{DataInput, DataKey, Job, JobId, JobResult, LayoutJob, Run, SourceKey, TileKey};
use crate::worker::tile_workers::InlineWorkers;

/// Two squares.
fn data() -> TileData {
    let square = |x: i16| Feature {
        geometry: Some(Geometry::Polygon(Polygon::new(
            LineString::from(vec![(x, 100), (x + 100, 100), (x + 100, 200), (x, 200), (x, 100)]),
            vec![],
        ))),
        properties: Arc::new(PropertyMap::new()),
        id: Identifier::Null,
    };
    TileData::Features(Arc::new(vec![square(100), square(1000)]))
}

fn params() -> LayoutParams {
    LayoutParams {
        mode: MapMode::Static,
        pixel_ratio: 1.0,
        subdivision_granularity: SubdivisionGranularitySetting::none(),
        first_load: true,
    }
}

/// Web Mercator's world, which the tests' tiles divide.
static MERCATOR: std::sync::LazyLock<WorldMapping> = std::sync::LazyLock::new(WorldMapping::default);

fn input<'a>(data: &'a TileData, groups: &'a [LayerGroup], available: &'a VecSet<String>) -> LayoutInput<'a> {
    LayoutInput {
        id: OverscaledTileID::from_zxy(0, 0, 0),
        layers: Some(TileLayers::new(data)),
        groups,
        global_state: None,
        font_faces: None,
        glyph_pbfs: true,
        world: &MERCATOR,
        available_images: available,
        params: params(),
    }
}

#[test]
fn discover_records_what_the_layouts_need() {
    let layers = [
        layer(json!({"id": "outline", "type": "line"})),
        layer(json!({"id": "dots", "type": "circle"})),
        layer(json!({"id": "patterned", "type": "fill", "paint": {"fill-pattern": "stripes"}})),
        layer(json!({"id": "labels", "type": "symbol", "layout": {
            "text-field": "ab",
            "text-font": ["Test"],
            "icon-image": ["coalesce", ["image", "missing"], ["image", "marker"]],
        }})),
    ];
    let data = data();
    let available = VecSet::from_iter(["marker".to_owned()]);
    let style = crate::tests::style(&layers);
    let discovered = discover(&input(&data, style.layer_groups(), &available)).unwrap();

    let glyphs = &discovered.dependencies.glyphs.glyphs;
    assert_eq!(glyphs.keys().collect::<Vec<_>>(), [&vec!["Test".to_owned()]]);
    assert_eq!(
        glyphs[&vec!["Test".to_owned()]].iter().copied().collect::<Vec<_>>(),
        [GlyphID::from(u16::from(b'a')), GlyphID::from(u16::from(b'b'))]
    );
    let mut images: Vec<(&str, ImageType)> =
        discovered.dependencies.images.iter().map(|(id, kind)| (id.as_str(), *kind)).collect();
    images.sort_by_key(|(id, _)| *id);
    assert_eq!(images, [("marker", ImageType::Icon), ("missing", ImageType::Icon), ("stripes", ImageType::Pattern)]);
}

#[test]
fn build_indexes_the_layouts_that_waited_last() {
    let layers = [
        layer(json!({"id": "patterned", "type": "fill", "paint": {"fill-pattern": "stripes"}})),
        layer(json!({"id": "outline", "type": "line"})),
    ];
    let data = data();
    let available = VecSet::new();
    let style = crate::tests::style(&layers);
    let input = input(&data, style.layer_groups(), &available);
    let discovered = discover(&input).unwrap();
    let built = build(discovered, &input, &Resolved::default()).unwrap();

    assert_eq!(built.feature_index.finish().leaders(), ["outline", "outline", "patterned", "patterned"]);
    assert!(built.buckets.contains_key("outline"));
}

/// The result of a job that lays tile 0/0/0 out with `layers`, `data`, the
/// `available` images and `resolved`.
fn run(layers: &[Arc<dyn ErasedEvaluatedLayer>], available: &[&str], resolved: Resolved) -> JobResult {
    let tile = TileKey { source: SourceKey(1), id: OverscaledTileID::from_zxy(0, 0, 0) };
    let key = DataKey { source: SourceKey(1), tile: CanonicalTileID::new(0, 0, 0), load: 1 };
    let job = LayoutJob {
        style: crate::tests::style(layers),
        available_images: Arc::new(available.iter().map(|id| (*id).to_owned()).collect()),
        data: DataInput::Full { key, data: Some(data()) },
        params: params(),
        resolved: Arc::new(resolved),
    };
    let run = Run { id: JobId::Tile { tile, generation: 1 }, job: Job::Layout(job), superseded: Arc::default() };
    InlineWorkers::run(run).result
}

/// A symbol layer whose only feature has no icon, but whose `icon-image`
/// asked for an unavailable image on the way: its first job needs that
/// image and nothing else, and a job that knows it missing lays out.
#[test]
fn a_layout_waiting_only_for_unavailable_images_finishes() {
    let icon_image = json!([
        "case",
        ["==", ["to-string", ["coalesce", ["image", "missing"], ["image", "marker"]]], "marker"],
        "",
        "marker"
    ]);
    let layers = [layer(json!({"id": "icons", "type": "symbol", "layout": {"icon-image": icon_image}}))];
    let JobResult::NeedsDeps(needs) = run(&layers, &["marker"], Resolved::default()) else {
        panic!("expected the dependencies");
    };
    assert!(needs.glyphs.glyphs.is_empty());
    assert_eq!(needs.images.keys().collect::<Vec<_>>(), ["missing"]);
    let resolved = Resolved { missing_images: needs.images.keys().cloned().collect(), ..Resolved::default() };
    assert!(matches!(run(&layers, &["marker"], resolved), JobResult::Laid(_)));
}

/// A layout that uses no glyphs or images lays out in its first job, and
/// reports that it needs none. It lays out only its tile's zoom's layers.
#[test]
fn a_layout_without_dependencies_takes_one_job() {
    let layers =
        [layer(json!({"id": "outline", "type": "line"})), layer(json!({"id": "near", "type": "line", "minzoom": 4}))];
    let JobResult::Laid(output) = run(&layers, &[], Resolved::default()) else {
        panic!("expected the layout");
    };
    assert!(output.deps.glyphs.glyphs.is_empty() && output.deps.images.is_empty());
    assert!(output.result.layer_render_data.contains_key("outline"));
    assert!(!output.result.layer_render_data.contains_key("near"));
}

/// A change to a resolve's answer.
type Change = fn(&mut Resolved);

/// A layout's dependencies are satisfied once a resolve answers each: a
/// glyph with its position or as missing, a text with its shaping, and an
/// image with a position of its type or as missing.
#[test]
fn dependencies_are_satisfied_once_each_is_answered() {
    let stack = vec!["Test".to_owned()];
    let a = GlyphID::from(u16::from(b'a'));
    let text = vec!['a'];
    let style_key = crate::layer::layer_resource::LayoutResourceKey::new("test:models", 0, "file:///a.bin", false);
    // Remote URLs share one key regardless of `from_tile_data` so URL-only lookup works.
    assert_eq!(
        crate::layer::layer_resource::LayoutResourceKey::new("test:models", 0, "https://example.com/a.glb", false),
        crate::layer::layer_resource::LayoutResourceKey::new("test:models", 0, "https://example.com/a.glb", true),
    );
    let dependencies = Dependencies {
        glyphs: GlyphDependencies {
            glyphs: VecMap::from([(stack.clone(), [a].into_iter().collect())]),
            shapes: VecMap::from([(stack.clone(), VecMap::from([(GlyphFont::SYSTEM, [text.clone()].into())]))]),
        },
        images: [("icon".to_owned(), ImageType::Icon), ("pattern".to_owned(), ImageType::Pattern)]
            .into_iter()
            .collect(),
        unavailable_images: VecSet::new(),
        layer_resources: VecSet::from([style_key.clone()]),
    };
    let image = StyleImage::new(
        "image".to_owned(),
        PremultipliedImage::new(Size::new(2, 2)),
        1.0,
        false,
        vec![],
        vec![],
        None,
        None,
        None,
    )
    .unwrap();
    let position = ImagePosition::new(RectU16::default(), &image);
    let answered = || Resolved {
        glyphs: VecMap::from([(font_stack_hash(&stack), BTreeMap::from([(a, None)]))]),
        shaping: VecMap::from([(
            stack.clone(),
            VecMap::from([(GlyphFont::SYSTEM, BTreeMap::from([(text.clone(), Arc::default())]))]),
        )]),
        icons: [("icon".to_owned(), position.clone())].into_iter().collect(),
        patterns: [("pattern".to_owned(), position.clone())].into_iter().collect(),
        missing_images: VecSet::new(),
        layer_resources: VecMap::from([(style_key.clone(), None)]),
    };

    let cases: [(&str, Change, bool); 6] = [
        ("everything answered", |_| {}, true),
        (
            "the pattern missing",
            |resolved| {
                resolved.patterns.clear();
                resolved.missing_images.insert("pattern".to_owned());
            },
            true,
        ),
        ("a glyph unanswered", |resolved| resolved.glyphs.clear(), false),
        ("a text unshaped", |resolved| resolved.shaping.clear(), false),
        (
            "the pattern placed as an icon",
            |resolved| {
                let position = resolved.patterns.remove("pattern").unwrap();
                resolved.icons.insert("pattern".to_owned(), position);
            },
            false,
        ),
        (
            "layout resource answered with opposite trust",
            |resolved| {
                let mut key = resolved.layer_resources.keys().next().unwrap().clone();
                resolved.layer_resources.clear();
                key.refused = true;
                resolved.layer_resources.insert(key, None);
            },
            false,
        ),
    ];
    for (case, change, satisfied) in cases {
        let mut resolved = answered();
        change(&mut resolved);
        assert_eq!(dependencies.satisfied_by(&resolved), satisfied, "{case}");
    }
}
