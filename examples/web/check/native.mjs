// The native render-test runner, which renders each view and compares its
// render with the page's frame as the test's reference (pixelmatch, as the
// render tests compare).

import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";

import { png } from "./png.mjs";

/**
 * Writes the render test `name` into the suite `out`: `style`, and the
 * page's frame, `pixels` (`{ width, height, base64 }` of RGBA), as its
 * expected image.
 */
export async function writeTest(out, name, style, { width, height, base64 }) {
  const dir = path.join(out, "tests", name);
  await mkdir(dir, { recursive: true });
  await writeFile(path.join(dir, "style.json"), JSON.stringify(style, null, 1));
  await writeFile(
    path.join(dir, "expected.png"),
    png(width, height, Buffer.from(base64, "base64")),
  );
}

/**
 * Runs `runner` on the tests of the suite `out`, which load the fixtures
 * of the asset directories `assets`, through the Vulkan driver file `icd`,
 * if any (else the runner's environment, and its default device, apply);
 * its results go to `out`/results. Returns the runner's exit status and
 * output, and `results`, each test's `{ status, diff, error }` by name,
 * unless the runner wrote no results.
 */
export async function renderNative({ out, runner, assets, codec, icd }) {
  const manifest = path.join(out, "manifest.json");
  await writeFile(manifest, JSON.stringify({ suites: ["."], assets }));
  const args = ["--manifest", manifest, "--output", path.join(out, "results")];
  if (codec) args.push(`--tile-worker-codec=${codec}`);
  const native = spawnSync(runner, args, {
    env: icd ? { ...process.env, VK_DRIVER_FILES: icd } : process.env,
    encoding: "utf8",
  });
  if (native.error) throw native.error;
  const { status, stdout, stderr } = native;
  const file = path.join(out, "results/manifest.json");
  if (!existsSync(file)) return { status, stdout, stderr };
  const results = new Map();
  for (const result of JSON.parse(await readFile(file, "utf8"))) {
    results.set(result.id, {
      status: result.status.toLowerCase(),
      diff: result.difference ?? undefined,
      error: result.error ?? undefined,
    });
  }
  return { status, stdout, stderr, results };
}
