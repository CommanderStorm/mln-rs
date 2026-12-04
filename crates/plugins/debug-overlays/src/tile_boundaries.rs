//! The `org.maplibre.tile-boundaries` layer plugin.

use std::fmt::Write as _;

use mln_plugin::{
    Color, Draws, Error, EvaluateCx, EvaluatedLayer, Evaluation, Frame, Host, LayerDesc, LayerInput, LayerInstance,
    LayerPlugin, PrepareCx, Program, PropertyDefault, PropertyDesc, RenderPasses, Result, TerrainMode, TileId,
    TileOrder, Vec2,
};

use crate::font;
use crate::program::create_program;
use crate::quads::{QuadMeshes, Quads};

/// The style layer type name for [`TileBoundariesPlugin`].
pub const TILE_BOUNDARIES_LAYER_TYPE: &str = "org.maplibre.tile-boundaries";

const SLOT_COLOR: u32 = 0;
const SLOT_WIDTH: u32 = 1;
const SLOT_LABEL_COLOR: u32 = 2;
const SLOT_LABEL_BACKGROUND_COLOR: u32 = 3;

const PROPERTIES: &[PropertyDesc<'static>] = &[
    PropertyDesc::paint("tile-boundaries-color", PropertyDefault::Color(Color::rgba(1.0, 0.0, 0.0, 1.0))),
    PropertyDesc::paint("tile-boundaries-width", PropertyDefault::Float(1.0)),
    PropertyDesc::paint("tile-boundaries-label-color", PropertyDefault::Color(Color::BLACK)),
    PropertyDesc::paint(
        "tile-boundaries-label-background-color",
        PropertyDefault::Color(Color::rgba(1.0, 1.0, 1.0, 0.75)),
    ),
];

/// A tile's extent, in the units of its points.
const EXTENT: f64 = 8192.0;
/// How many segments each edge of a tile is drawn in, which follow it where
/// the projection or the terrain bends it.
const EDGE_SEGMENTS: u32 = 16;
/// How wide a dot of a label's glyphs is, in pixels.
const LABEL_DOT: f32 = 2.0;
/// How far a label is from its tile's corner, and its background reaches
/// past its text, in pixels.
const LABEL_OFFSET: f32 = 4.0;
const LABEL_PADDING: f32 = 2.0;

/// Layer plugin for `org.maplibre.tile-boundaries`: a layer of a source of any
/// type that draws the edges of the tiles the source renders, and each tile's
/// id at its top-left corner: `z/x/y`, then the zoom it draws at where that
/// differs (`z15`), then its world copy where it isn't the first (`w1`).
///
/// Register it on an in-process registry with
/// `RegistryBuilder::add_layer_plugin(TileBoundariesPlugin::new())` or over
/// the C Plugin ABI with
/// `mln_plugin_c::RegistryBuilder::register_layer(TileBoundariesPlugin::new())`.
#[derive(Debug, Default)]
pub struct TileBoundariesPlugin {
    program: Option<Program>,
}

impl TileBoundariesPlugin {
    /// Creates an uninitialized `org.maplibre.tile-boundaries` plugin ready to
    /// register.
    #[must_use]
    pub const fn new() -> Self {
        Self { program: None }
    }
}

/// Per-layer render-thread instance for [`TileBoundariesPlugin`].
pub struct TileBoundariesInstance {
    meshes: QuadMeshes,
    quads: Quads,
}

impl LayerPlugin for TileBoundariesPlugin {
    type Instance = TileBoundariesInstance;

    fn desc(&self) -> LayerDesc<'_> {
        LayerDesc {
            name: TILE_BOUNDARIES_LAYER_TYPE,
            input: LayerInput::SourceTiles,
            tile_order: TileOrder::ById,
            terrain_mode: TerrainMode::Flat,
            is_volume: false,
            properties: PROPERTIES,
            reports_content_elevation: false,
            reads_style_images: false,
            participates_in_placement: false,
        }
    }

    fn init(&mut self, host: &Host<'_>) -> Result<()> {
        self.program = Some(create_program(host, "TileBoundariesShader")?);
        Ok(())
    }

    fn create_instance(&self, _evaluated: EvaluatedLayer<'_>) -> Result<Self::Instance> {
        let program = self
            .program
            .clone()
            .ok_or_else(|| Error::invalid_state("TileBoundariesPlugin::init must run before create_instance"))?;
        Ok(TileBoundariesInstance { meshes: QuadMeshes::new(program), quads: Quads::default() })
    }
}

impl LayerInstance for TileBoundariesInstance {
    type TileResources = ();

    fn evaluate(&mut self, _cx: EvaluateCx<'_>) -> Evaluation {
        Evaluation::passes(RenderPasses::TRANSLUCENT)
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_, Self::TileResources>, draws: &mut Draws<'_>) {
        let evaluated = cx.evaluated();
        let color = evaluated.paint_color(SLOT_COLOR).unwrap_or_default();
        let width = evaluated.paint_f32(SLOT_WIDTH).unwrap_or(1.0).max(0.0);
        let label_color = evaluated.paint_color(SLOT_LABEL_COLOR).unwrap_or_default();
        let label_background = evaluated.paint_color(SLOT_LABEL_BACKGROUND_COLOR).unwrap_or_default();
        let frame = cx.frame();
        let tiles: Vec<TileId> = cx.tiles().map(|tile| tile.id()).collect();

        self.quads.clear();
        if width > 0.0 {
            for &tile in &tiles {
                edges(&mut self.quads, frame, tile, width, color);
            }
        }
        // The labels draw over every edge.
        for &tile in &tiles {
            let text = label(tile);
            if let Some(at) = label_position(frame, tile, font::text_size(&text, LABEL_DOT)) {
                let size = font::text_size(&text, LABEL_DOT);
                let min = Vec2::new(at.x - LABEL_PADDING, at.y - LABEL_PADDING);
                let max = Vec2::new(at.x + size.x + LABEL_PADDING, at.y + size.y + LABEL_PADDING);
                self.quads.rect(min, max, label_background);
                font::text(&mut self.quads, at, LABEL_DOT, &text, label_color);
            }
        }
        let variant = cx.projection_variant();
        let _ = self.meshes.draw(&mut cx.resources(), draws, variant, &self.quads);
    }
}

/// Draws the edges of `tile`, `width` wide, where they show.
fn edges(quads: &mut Quads, frame: Frame<'_>, tile: TileId, width: f32, color: Color) {
    let corners = [[0.0, 0.0], [EXTENT, 0.0], [EXTENT, EXTENT], [0.0, EXTENT], [0.0, 0.0]];
    for edge in corners.windows(2) {
        let [[x0, y0], [x1, y1]] = [edge[0], edge[1]];
        let point = |step: u32| {
            let t = f64::from(step) / f64::from(EDGE_SEGMENTS);
            to_screen(frame, tile, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
        };
        let mut from = point(0);
        for step in 1..=EDGE_SEGMENTS {
            let to = point(step);
            if let (Some(a), Some(b)) = (from, to) {
                quads.line(a, b, width, color);
            }
            from = to;
        }
    }
}

/// Where the top-left corner of `tile`'s label of `size` goes: by the
/// tile's top-left corner, or, in a flat view of north up, where that is
/// past the view's top or left edge, by that edge. `None` where the corner
/// doesn't show, or the label doesn't fit in the box the tile's corners
/// span.
fn label_position(frame: Frame<'_>, tile: TileId, size: Vec2) -> Option<Vec2> {
    let corners =
        [[0.0, 0.0], [EXTENT, 0.0], [EXTENT, EXTENT], [0.0, EXTENT]].map(|[x, y]| to_screen(frame, tile, x, y));
    let corner = corners[0]?;
    let info = frame.view().info();
    // Elsewhere the view's edges cross tiles at an angle, where a label at
    // the edge would stand by no corner of its tile.
    let flat = info.angle_rad == 0.0 && info.pitch_rad == 0.0 && !info.is_globe;
    let at = if flat { Vec2::new(corner.x.max(0.0), corner.y.max(0.0)) } else { corner };
    let at = Vec2::new(at.x + LABEL_OFFSET, at.y + LABEL_OFFSET);
    if let [Some(a), Some(b), Some(c), Some(d)] = corners {
        let max = Vec2::new(a.x.max(b.x).max(c.x).max(d.x), a.y.max(b.y).max(c.y).max(d.y));
        if at.x + size.x + LABEL_PADDING > max.x || at.y + size.y + LABEL_PADDING > max.y {
            return None;
        }
    }
    Some(at)
}

/// Where `(x, y)` of `tile`, on the ground, is in the view, in logical
/// pixels from its top-left corner; `None` where it doesn't show.
fn to_screen(frame: Frame<'_>, tile: TileId, x: f64, y: f64) -> Option<Vec2> {
    let height = if frame.info().has_ground { f64::from(frame.ground_height(tile, x as f32, y as f32)) } else { 0.0 };
    let view = frame.view();
    let at = view.project_tile_point(tile, x, y, height).ok()?;
    if at.occluded || at.signed_distance_from_camera <= 0.0 {
        return None;
    }
    let info = view.info();
    Some(Vec2::new(
        ((at.clip_x + 1.0) * f64::from(info.width) * 0.5) as f32,
        ((1.0 - at.clip_y) * f64::from(info.height) * 0.5) as f32,
    ))
}

/// `tile`'s label: its `z/x/y`, the zoom it draws at where that differs,
/// and its world copy where it isn't the first.
fn label(tile: TileId) -> String {
    let mut text = format!("{}/{}/{}", tile.canonical_z, tile.canonical_x, tile.canonical_y);
    if tile.overscaled_z != tile.canonical_z {
        let _ = write!(text, " z{}", tile.overscaled_z);
    }
    if tile.wrap != 0 {
        let _ = write!(text, " w{}", tile.wrap);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_names_the_tile_its_zoom_and_its_world_copy() {
        for (tile, text) in [
            (TileId::from_canonical(3, 2, 1), "3/2/1"),
            (TileId { overscaled_z: 16, ..TileId::from_canonical(14, 8802, 5374) }, "14/8802/5374 z16"),
            (TileId::with_wrap(-1, TileId::from_canonical(0, 0, 0).canonical()), "0/0/0 w-1"),
        ] {
            assert_eq!(label(tile), text);
        }
    }
}
