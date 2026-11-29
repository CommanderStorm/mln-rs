// The fixtures: the files of the render suites' asset directories, which
// the native runner's file source reads too.

import { existsSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

/**
 * The relative path of the file of a URL of the fixtures, as the runner's
 * file source maps it (tools/render-test/src/file_source.rs): the path of a
 * `local://` or `http://localhost:2900/` URL, or the host, without its
 * port, and path of any other URL, without its query or fragment.
 */
function filePath(url) {
  let rest;
  for (const prefix of ["local://", "http://localhost:2900/"]) {
    if (url.startsWith(prefix)) rest = url.slice(prefix.length);
  }
  const remote = /^[a-z]+:\/\/([^/:]*)(?::\d+)?\/(.*)$/.exec(url);
  rest ??= remote && `${remote[1]}/${remote[2]}`;
  if (!rest) return undefined;
  return decodeURIComponent(rest.split(/[?#]/)[0].replace(/^(\.\/)+/, ""));
}

/**
 * The fixtures of the asset directories `dirs`, in order. `fixture(url)` is
 * the file at a URL, as `{ tilejson, data }`, if a directory has it;
 * `tilejson` says whether it's a TileJSON, whose URLs the page loads too.
 */
export function openFixtures(dirs) {
  function fixture(url) {
    const relative = filePath(url);
    if (!relative) return undefined;
    for (const dir of dirs) {
      const file = path.join(dir, relative);
      if (existsSync(file) && statSync(file).isFile()) {
        const data = readFileSync(file);
        let tilejson = false;
        if (file.endsWith(".json")) {
          try {
            tilejson = Array.isArray(JSON.parse(data.toString("utf8")).tiles);
          } catch {}
        }
        return { tilejson, data };
      }
    }
    return undefined;
  }

  /** A fixture's JSON document, such as a style. */
  function fixtureJson(url) {
    const entry = fixture(url);
    if (!entry) throw new Error(`no fixture has ${url}`);
    return JSON.parse(entry.data.toString("utf8"));
  }

  return { fixture, fixtureJson };
}
