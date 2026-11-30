//! The empty and absent tiles of a `sparse` vector source, whose tileset
//! leaves out the tiles that would be empty: the parent draws in their
//! place. The render suite's sparse tilesets pin how the other sources draw
//! an empty (HTTP 204) or absent (HTTP 404) tile.

use std::sync::Arc;

use mln_engine::storage::response::{Reason, ResourceError};
use mln_engine::storage::{Data, Response};
use mln_style::bitmap::PremultipliedImage;

use crate::support::still::{StillMap, pixel, serve};

// protobuf encoding for a hand-made tile.
fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn varint_field(out: &mut Vec<u8>, tag: u64, value: u64) {
    varint(out, tag << 3);
    varint(out, value);
}

fn bytes_field(out: &mut Vec<u8>, tag: u64, bytes: &[u8]) {
    varint(out, (tag << 3) | 2);
    varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// A tile whose layer "l" has one polygon over the whole tile and its buffer.
fn full_tile() -> Vec<u8> {
    let mut geometry = Vec::new();
    // MoveTo(-64, -64); LineTo(+4224, 0), (0, +4224), (-4224, 0); ClosePath
    // (zigzag-encoded deltas).
    for value in [9, 127, 127, 26, 8448, 0, 0, 8448, 8447, 0, 15] {
        varint(&mut geometry, value);
    }
    let mut feature = Vec::new();
    varint_field(&mut feature, 3, 3); // POLYGON
    bytes_field(&mut feature, 4, &geometry);

    let mut layer = Vec::new();
    varint_field(&mut layer, 15, 2); // version
    bytes_field(&mut layer, 1, b"l");
    bytes_field(&mut layer, 2, &feature);
    varint_field(&mut layer, 5, 4096); // extent
    let mut tile = Vec::new();
    bytes_field(&mut tile, 3, &layer);
    tile
}

/// How tile 1/0/0 answers.
#[derive(Clone, Copy, Debug)]
enum Answer {
    /// HTTP 204.
    NoContent,
    /// HTTP 404, as the HTTP file source reports it for a tile.
    NotFound,
    /// A file source's Not Found error.
    NotFoundError,
}

/// Renders a red background under a green fill of a sparse vector source at
/// z1 whose tile 1/0/0 answers with `answer`, and whose other tiles, and
/// their parent, cover the layer.
fn render(answer: Answer) -> PremultipliedImage {
    let map = StillMap::still();
    let tile: Data = Arc::new(full_tile());
    serve(&map.runtime, move |resource| {
        let mut response = Response::new();
        let tile_data = resource.tile_data.as_ref().expect("tile data");
        if (tile_data.z, tile_data.x, tile_data.y) != (1, 0, 0) {
            response.data = Some(Arc::clone(&tile));
            return response;
        }
        match answer {
            Answer::NoContent => response.no_content = true,
            Answer::NotFound => {
                response.no_content = true;
                response.tile_not_found = true;
            }
            Answer::NotFoundError => {
                response.error = Some(Box::new(ResourceError::new(Reason::NotFound, "not found")));
            }
        }
        response
    });
    map.load_json(
        r##"{
  "version": 8,
  "center": [0, 0],
  "zoom": 1,
  "sources": { "tiles": { "type": "vector", "sparse": true, "tiles": ["{z}/{x}/{y}"] } },
  "layers": [
    { "id": "background", "type": "background", "paint": { "background-color": "#f00" } },
    { "id": "layer", "source": "tiles", "type": "fill", "source-layer": "l",
      "paint": { "fill-color": "#0f0", "fill-antialias": false } }
  ]
}"##,
    );
    map.render()
}

/// Each answer that leaves tile 1/0/0 out of a sparse source draws its
/// parent in its place: an empty one, a 404, and a file source's Not Found
/// error. The 256 px view at z1 shows a quarter of each z1 tile; tile 1/0/0
/// is its top left quarter.
#[test]
fn a_sparse_vector_source_draws_the_parent_in_place_of_a_missing_tile() {
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    for answer in [Answer::NoContent, Answer::NotFound, Answer::NotFoundError] {
        let image = render(answer);
        for (x, y) in [(64, 64), (192, 64), (64, 192), (192, 192)] {
            assert_eq!(pixel(&image, x, y), GREEN, "{answer:?}: the quarter at {x}, {y}");
        }
    }
}
