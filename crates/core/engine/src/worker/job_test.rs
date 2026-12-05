// The discovery memo, which keeps what a job that answered `NeedsDeps`
// discovered for the job's resume.

use std::sync::Arc;

use geo_types::{Geometry, Point};
use mln_style::collections::VecSet;
use mln_style::feature::{Feature, Identifier, PropertyMap};
use mln_style::subdivision_granularity::SubdivisionGranularitySetting;
use mln_style::tile_id::CanonicalTileID;
use serde_json::json;

use super::{
    DataInput, DataKey, DiscoveryMemo, Job, JobId, JobResult, LayoutJob, Memoized, Run, SourceKey, SourceStyle,
    TileKey, run_job,
};
use crate::layer::tile_layout::{Dependencies, LayoutInput, LayoutParams, Resolved, discover};
use crate::map::MapMode;
use crate::tile::{OverscaledTileID, TileData};

/// Job `generation` of tile 2/`x`/0.
fn id(x: u32, generation: u64) -> JobId {
    JobId::Tile { tile: TileKey { source: SourceKey(1), id: OverscaledTileID::from_zxy(2, x, 0) }, generation }
}

fn params() -> LayoutParams {
    LayoutParams {
        mode: MapMode::Static,
        pixel_ratio: 1.0,
        subdivision_granularity: SubdivisionGranularitySetting::none(),
        first_load: true,
    }
}

fn images() -> Arc<VecSet<String>> {
    Arc::new(VecSet::new())
}

/// An entry for `style` and `images`, of a tile without data.
fn memoized(style: &Arc<SourceStyle>, images: &Arc<VecSet<String>>) -> Memoized {
    let input = LayoutInput {
        id: OverscaledTileID::from_zxy(0, 0, 0),
        layers: None,
        groups: style.layer_groups(),
        global_state: None,
        font_faces: None,
        glyph_pbfs: true,
        world: &style.world,
        available_images: images,
        params: params(),
    };
    let discovered = discover(&input).expect("a discovery");
    Memoized {
        style: Arc::clone(style),
        available_images: Arc::clone(images),
        discovered,
        deps: Dependencies::default(),
    }
}

/// One point.
fn point() -> TileData {
    TileData::Features(Arc::new(vec![Feature {
        geometry: Some(Geometry::Point(Point::new(100, 100))),
        properties: Arc::new(PropertyMap::new()),
        id: Identifier::Null,
    }]))
}

/// The reply to job `id`, which lays out a tile of one point with `style`,
/// `images` and `resolved`, with `memo`.
fn run(
    memo: &DiscoveryMemo,
    id: JobId,
    style: &Arc<SourceStyle>,
    images: &Arc<VecSet<String>>,
    resolved: Resolved,
) -> JobResult {
    let tile = id.tile().expect("tile job");
    let key = DataKey { source: tile.source, tile: CanonicalTileID::new(2, tile.id.canonical.x, 0), load: 1 };
    let job = LayoutJob {
        style: Arc::clone(style),
        available_images: Arc::clone(images),
        data: DataInput::Full { key, data: Some(point()) },
        params: params(),
        resolved: Arc::new(resolved),
    };
    let (sender, reply) = std::sync::mpsc::channel();
    let run = Run { id, job: Job::Layout(job), superseded: Arc::default() };
    run_job(run, None, Some(memo), move |reply, _| {
        let _ = sender.send(reply.result);
    });
    reply.try_recv().expect("a reply before returning")
}

/// A job that answers `NeedsDeps` leaves what it discovered for its resume,
/// which takes it.
#[test]
fn a_job_that_needs_dependencies_leaves_its_discovery_for_its_resume() {
    let memo = DiscoveryMemo::new(4);
    let style = crate::tests::style(&[crate::tests::layer(
        json!({"id": "icons", "type": "symbol", "layout": {"icon-image": "a"}}),
    )]);
    let images = images();

    let JobResult::NeedsDeps(needs) = run(&memo, id(0, 1), &style, &images, Resolved::default()) else {
        panic!("expected the dependencies");
    };
    let (_, kept) = memo.take(&id(0, 1), &style, &images).expect("the first try's discovery");
    assert_eq!(kept.images, needs.images);

    let JobResult::NeedsDeps(_) = run(&memo, id(0, 2), &style, &images, Resolved::default()) else {
        panic!("expected the dependencies");
    };
    let missing = Resolved { missing_images: VecSet::from_iter(["a".to_owned()]), ..Resolved::default() };
    assert!(matches!(run(&memo, id(0, 2), &style, &images, missing), JobResult::Laid(_)));
    assert!(memo.entries.lock().is_empty(), "the resume took the entry and kept nothing");
}

/// A take serves only a job of the entry's generation, style and images,
/// and drops the entry of its tile whether it serves it or not.
#[test]
fn an_entry_serves_only_the_job_of_its_inputs() {
    let style = crate::tests::style(&[]);
    let images = images();
    let other_style = crate::tests::style(&[]);
    let other_images = self::images();
    let cases = [
        ("the same job", id(0, 1), &style, &images, true, false),
        ("another generation", id(0, 2), &style, &images, false, false),
        ("another style", id(0, 1), &other_style, &images, false, false),
        ("other images", id(0, 1), &style, &other_images, false, false),
        ("another tile", id(1, 1), &style, &images, false, true),
    ];
    for (case, taker, style_taken, images_taken, served, stays) in cases {
        let memo = DiscoveryMemo::new(4);
        memo.keep(id(0, 1), memoized(&style, &images));
        assert_eq!(memo.take(&taker, style_taken, images_taken).is_some(), served, "{case}");
        assert_eq!(memo.take(&id(0, 1), &style, &images).is_some(), stays, "{case}: the entry stays");
    }
}

/// Past its capacity, the memo drops its oldest entries.
#[test]
fn the_memo_keeps_its_latest_entries() {
    let memo = DiscoveryMemo::new(2);
    let style = crate::tests::style(&[]);
    let images = images();
    for x in 0..3 {
        memo.keep(id(x, 1), memoized(&style, &images));
    }
    let kept: Vec<bool> = (0..3).map(|x| memo.take(&id(x, 1), &style, &images).is_some()).collect();
    assert_eq!(kept, [false, true, true]);
}
