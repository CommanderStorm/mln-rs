//! The work a hillshade does across a continuous map's frames.

use std::sync::Arc;

use mln_engine::RenderMode;
use mln_engine::map::{MapMode, RenderFrameStatus};
use mln_engine::storage::Response;
use mln_runtime::{DemandMode, FrameDisposition, FrameResult};
use mln_style::bitmap::PremultipliedImage;
use mln_style::size::Size;

use crate::support::still::{StillMap, StillOptions, serve};

/// A DEM tile of 256 pixels a side, in the Terrarium encoding, that rises
/// to the east.
fn eastward_slope_png() -> Arc<Vec<u8>> {
    let mut dem = PremultipliedImage::new(Size::new(256, 256));
    for (index, pixel) in dem.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel.copy_from_slice(&[128, (index % 256) as u8, 0, 255]);
    }
    Arc::new(mln_engine::image::encode_png(&dem))
}

/// A hillshade of [`eastward_slope_png`]'s tiles.
const EASTWARD_SLOPE_STYLE: &str = r#"{
    "version": 8,
    "zoom": 2,
    "sources": {"dem": {"type": "raster-dem", "encoding": "terrarium", "tiles": ["dem/{z}/{x}/{y}.png"], "maxzoom": 2}},
    "layers": [{"id": "hillshade", "type": "hillshade", "source": "dem", "paint": {"hillshade-exaggeration": 1}}]
}"#;

/// A continuous 64 by 64 map of [`EASTWARD_SLOPE_STYLE`].
fn eastward_slope_map() -> StillMap {
    let map =
        StillMap::new(StillOptions { size: Size::new(64, 64), mode: MapMode::Continuous, ..StillOptions::default() });
    let dem = eastward_slope_png();
    serve(&map.runtime, move |_| Response { data: Some(Arc::clone(&dem)), ..Response::default() });
    map.load_json(EASTWARD_SLOPE_STYLE);
    map
}

/// Draws a frame of `map` in `mode`. Returns the frame's result, and for a
/// frame that rendered, the status that the map reported for it.
fn frame(map: &StillMap, mode: DemandMode) -> (FrameResult, Option<RenderFrameStatus>) {
    let result = map.frame_with(mode);
    let status = (result.disposition == FrameDisposition::Rendered).then(|| map.frame_status(&result));
    (result, status)
}

/// A hillshade prepares each DEM tile's slopes once: the frames after the
/// one that prepared them draw the same image without the prepare draws. A
/// continuous map draws the frames, whose draw calls the map reports.
#[test]
fn a_hillshade_prepares_its_slopes_once() {
    let map = eastward_slope_map();
    let mut loading = Vec::new();
    loop {
        let (result, status) = frame(&map, DemandMode::WaitForUpdate);
        loading.extend(status);
        if result.mode == RenderMode::Full && !result.needs_repaint {
            break;
        }
    }
    let first = map.image();
    let draws = |status: Option<RenderFrameStatus>| status.expect("a frame").rendering_stats.num_draw_calls;
    let second = draws(frame(&map, DemandMode::Force).1);
    assert!(map.image() == first, "a second frame draws otherwise");
    let third = draws(frame(&map, DemandMode::Force).1);
    assert!(map.image() == first, "a third frame draws otherwise");
    let prepared = loading.iter().map(|status| status.rendering_stats.num_draw_calls).max().unwrap_or_default();
    assert!(second < prepared, "{prepared} draws, then {second}");
    assert_eq!(second, third);
}
