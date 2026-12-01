// The views the check loads: render tests of the suite whose operations the
// page can follow. The real-world styles (vector tiles with fills, lines,
// icons and labels), raster tiles, raster-dem tiles (hillshade and color
// relief, whose borders the map side backfills from the neighbouring tiles),
// raster with GeoJSON, labels in font faces (complex scripts and
// right-to-left text, which the map shapes with the shaper module it loads
// for them), and 3D terrain.

import { existsSync, readFileSync } from "node:fs";
import path from "node:path";

// THRESHOLD is the share of a view's pixels that may differ (pixelmatch,
// with the render tests' per-pixel threshold), unless the view says
// otherwise. The page renders on SwiftShader and the native runner on
// lavapipe; most views come out identical, and leaving out one layer of
// labels changes 0.1% to 2% of the pixels.
const THRESHOLD = 0.001;
const VIEWS = [
  { id: "runtime/real-world/nepal", name: "real-world/nepal" },
  { id: "runtime/real-world/norway", name: "real-world/norway" },
  { id: "runtime/real-world/uruguay", name: "real-world/uruguay" },
  { id: "runtime/real-world/chicago", name: "real-world/chicago" },
  { id: "runtime/real-world/sanfrancisco", name: "real-world/sanfrancisco" },
  { id: "static/raster-rotation/45", name: "raster-rotation/45" },
  {
    id: "static/raster-masking/overlapping-vector",
    name: "raster-masking/overlapping-vector",
  },
  {
    id: "static/hillshade-accent-color/default",
    name: "hillshade-accent-color/default",
  },
  // SwiftShader and lavapipe antialias the edges of the z1 coastlines
  // differently: 0.5% of the pixels.
  {
    id: "static/combinations/color-relief--hillshade--vector-fill--color-relief--hillshade",
    name: "combinations/color-relief--hillshade--vector-fill--color-relief--hillshade",
    allowed: 0.01,
  },
  { id: "placement/text-font/devanagari", name: "text-font/devanagari" },
  { id: "placement/text-font/khmer", name: "text-font/khmer" },
  {
    id: "placement/text-font/font-faces-bidi",
    name: "text-font/font-faces-bidi",
  },
  {
    id: "placement/is-supported-script/font-faces-layout",
    name: "is-supported-script/font-faces-layout",
  },
  // 3D terrain: the test's hillshade draped over its DEM, which the assets
  // have only four z12 tiles of, looking up a slope to the sky, with fog over
  // the far ground. It tilts past the map's default limit of 60°, as far as
  // the demo's.
  {
    id: "static/fill-layer-blend/overlap",
    name: "terrain/draped",
    width: 512,
    height: 512,
    edit: (style) => ({
      ...style,
      pitch: 75,
      bearing: 30,
      terrain: { source: "terrain", exaggeration: 3 },
      sky: { "fog-ground-blend": 0.2 },
    }),
  },
  // Interactions (interact()): a right-drag that turns the map back and
  // forth, and a pinch that pans and zooms it back and forth. Each starts
  // where some tiles come into view only for moments of each swing, shorter
  // than a tile takes to load.
  {
    id: "runtime/real-world/chicago",
    name: "interaction/rotate",
    interaction: "rotate",
    width: 1024,
    height: 768,
    center: [-87.704736328125, 41.86203372809279], // z13 x 2100.23, y 3045.23
  },
  {
    id: "runtime/real-world/sanfrancisco",
    name: "interaction/pan-zoom",
    interaction: "pan-zoom",
    width: 1024,
    height: 768,
    center: [-122.4591064453125, 37.77071473849609], // z15 x 5237.5, y 12666
    zoom: 15.9,
  },
];

/**
 * The views whose names match `filter`, each with its render test's style
 * from the first of `suites` that has the test, with the test's
 * operations followed so that the camera is in the style, then the view's
 * `edit`, if any. The page can't follow other operations or test options,
 * so a view must not have them. `fixtures` gives the styles that a
 * `setStyle` operation names.
 */
export function selectViews(filter, { suites, fixtures }) {
  const pattern = new RegExp(filter);
  const views = VIEWS.filter(({ id, name = id }) => pattern.test(name)).map(
    (entry) => view(entry, { suites, fixtures }),
  );
  if (views.length === 0) throw new Error(`no view matches ${filter}`);
  return views;
}

function view(
  {
    id,
    name = id,
    interaction,
    edit = (style) => style,
    allowed = THRESHOLD,
    ...camera
  },
  { suites, fixtures },
) {
  const file = suites
    .map((suite) => path.join(suite, "tests", id, "style.json"))
    .find((file) => existsSync(file));
  if (!file) throw new Error(`no suite has the test ${id}`);
  const test = JSON.parse(readFileSync(file, "utf8"));
  const metadata = test.metadata?.test ?? {};
  for (const key of Object.keys(metadata)) {
    if (
      ![
        "width",
        "height",
        "pixelRatio",
        "operations",
        "allowed",
        "description",
      ].includes(key)
    ) {
      throw new Error(`${id}: the page can't follow the test's "${key}"`);
    }
  }
  let style = test;
  for (const [operation, ...args] of metadata.operations ?? []) {
    if (operation === "setStyle") style = fixtures.fixtureJson(args[0]);
    else if (operation === "setZoom") style.zoom = args[0];
    else if (operation === "setCenter") style.center = args[0];
    else if (operation !== "wait")
      throw new Error(
        `${id}: the page can't follow the operation ${operation}`,
      );
  }
  style = edit(structuredClone(style));
  if (camera.center) style.center = camera.center;
  if (camera.zoom !== undefined) style.zoom = camera.zoom;
  style.center ??= [0, 0];
  style.zoom ??= 0;
  style.bearing ??= 0;
  style.pitch ??= 0;
  const width = camera.width ?? metadata.width ?? 512;
  const height = camera.height ?? metadata.height ?? 512;
  const ratio = metadata.pixelRatio ?? 1;
  // The native map tilts as far as the page's (map.rs's MAX_PITCH).
  style.metadata = {
    test: { width, height, pixelRatio: ratio, allowed, maxPitch: 85 },
  };
  return { id, name, interaction, style, width, height, ratio, allowed };
}
