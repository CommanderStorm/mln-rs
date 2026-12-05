# mln-rs-image-process

The `org.maplibre.image-process` layer type for
[mln-rs](https://crates.io/crates/mln-rs), and the style members that feed it: a
style declares shared targets at its root and draws layers of any type into one
instead of the map, and an image-process layer reads a target through spatial
filters, color/coverage operations, procedural gradients/noise, and combinations
with other targets, and draws the result over the map in its place, or into a
target of its own.

An app adds it to the registry it starts its runtime with
(`mln_rs::Runtime::with_registry`):

```rust,ignore
let mut builder = mln_rs::mln_engine::RegistryBuilder::new();
mln_rs::mln_builtins::register_builtins(&mut builder)?;
mln_image_process::register(&mut builder)?;
let registry = builder.build();
```

and a style draws a glow under its roads:

```json
{
  "org.maplibre:targets": [{ "id": "roads" }],
  "layers": [
    {
      "id": "roads-glow-source",
      "type": "line",
      "source": "roads",
      "org.maplibre:destination-target": "roads",
      "paint": { "line-width": 6 }
    },
    {
      "id": "roads-glow",
      "type": "org.maplibre.image-process",
      "org.maplibre:source-target": "roads",
      "org.maplibre:operations": [
        { "type": "blur", "size": 5 },
        { "type": "color", "color": "#ffd040" }
      ]
    }
  ]
}
```

## Members

| member                            | where                  | value                                                                                                                                                                                                                                                      |
| --------------------------------- | ---------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `org.maplibre:targets`            | the style's root       | `[{"id": <name>, "precision": "standard" \| "high", "max-scale": <number >= 0.125>}, ...]`: offscreen targets (default `standard` 8-bit, uncapped at native device resolution; `max-scale` caps texels per logical pixel to `min(pixel_ratio, max-scale)`) |
| `org.maplibre:destination-target` | any layer              | the target it draws into instead of the map                                                                                                                                                                                                                |
| `org.maplibre:source-target`      | an image-process layer | the target it reads (optional when `org.maplibre:operations` begins with `gradient`)                                                                                                                                                                       |
| `org.maplibre:operations`         | an image-process layer | what it does to what it reads, in order                                                                                                                                                                                                                    |

A target holds what the layers drawn into it draw in the frame, wherever they
are among the layers. A layer of 3D geometry, one whose blend reads what is
behind it, and one whose route would make a target read what it draws draw on
the map instead, with a warning. Over terrain, a layer drawn into a target draws
flat, without draping. A `high` target is of 8 bits a channel where the device
can't draw into half floats.

## Operations

Each operation is an object with a `type` and its parameters. Numeric, color,
and 2D vector (`[x, y]`) parameters accept camera/zoom/global-state expressions
(evaluated once per frame). Operations act on premultiplied colors whose alpha
is their coverage; coverage and factor parameters are in `0–1`, and sizes and
offsets are in logical pixels. Pixels outside the viewport clamp to its edges.

### Spatial filters

| type        | parameters                      | effect                                                                                                          |
| ----------- | ------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| `blur`      | `size` (0–512)                  | separable Gaussian blur with standard deviation `size`; wide blurs halve iteratively with variance compensation |
| `sharpen`   | `size`, `amount` (default `1`)  | unsharp mask pushing each pixel `amount` away from its Gaussian blur of standard deviation `size`               |
| `high-pass` | `size`                          | coverage beyond a Gaussian blur of standard deviation `size` (inner edge highlight)                             |
| `convolve`  | `kernel` (9, 25, or 49 numbers) | 3×3, 5×5, or 7×7 row-major convolution in logical pixel steps                                                   |
| `dilate`    | `size` (0–64)                   | separable square morphological dilation growing shapes by `size`                                                |
| `erode`     | `size` (0–64)                   | separable square morphological erosion shrinking shapes by `size`                                               |
| `offset`    | `translate` (`[x, y]`)          | shifts the image by `[x, y]` right and down                                                                     |

### Pointwise operations

Consecutive pointwise operations fuse into a single GPU pass (up to 8 per pass,
with at most one `ramp` and one `combine` target per pass).

| type        | parameters                                                                                                                                                       | effect                                                                                                                                                                                                          |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `threshold` | `cutoff` (0–1, default `0.5`)                                                                                                                                    | coverage above `cutoff` made whole and below it none, antialiased over an edge centered on `cutoff`                                                                                                             |
| `invert`    | —                                                                                                                                                                | replaces coverage with `1 - a`                                                                                                                                                                                  |
| `color`     | `color` (color)                                                                                                                                                  | paints every pixel `color`, keeping its coverage                                                                                                                                                                |
| `opacity`   | `value` (0–1)                                                                                                                                                    | scales coverage by `value`                                                                                                                                                                                      |
| `luminance` | —                                                                                                                                                                | sets coverage from Rec.709 luminance, painted white                                                                                                                                                             |
| `ramp`      | `stops` (1–8 `[coverage, color]` pairs)                                                                                                                          | maps coverage through ordered premultiplied color stops                                                                                                                                                         |
| `bands`     | `count`, `width` (0–1, default `0.5`)                                                                                                                            | turns coverage into `count` antialiased contour stripes of duty cycle `width`                                                                                                                                   |
| `gradient`  | `kind` (`"linear"` \| `"radial"`, default `"linear"`), `center` (`[x, y]`, default `[0, 0]`), `angle` / `length` (linear), `radius` (radial)                     | replaces coverage with a viewport-space linear or radial gradient; when `gradient` is the first operation, `org.maplibre:source-target` may be omitted (starting from solid white)                              |
| `noise`     | `size`, `amount` (0–1), `speed` (default `0`), `anchor` (`"adaptive"` \| `"map"` \| `"viewport"`, default `"adaptive"`), `reference-zoom` (required for `"map"`) | perturbs coverage with gradient noise anchored to the map (`adaptive` cross-fading octaves across zooms, or `map` fixed at `reference-zoom`) or `viewport`; positive `speed` animates via the map's frame clock |
| `combine`   | `target`, `mode` (default `"multiply"`)                                                                                                                          | combines with another shared target: `multiply`, `subtract`, `max`, `min`, `over`, or `under`                                                                                                                   |

Without operations, a layer draws its source target as it is.

A registry without this crate loads a style that uses it with a warning for each
image-process layer, which it leaves out, and for each member, and draws the
layers routed into targets on the map.

Its code is under the root license ([LICENSE.md](LICENSE.md)).

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust. All its crates are released together, at the same version.
