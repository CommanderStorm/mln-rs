// A tile workers' Web Worker (tile-worker.ts) on the module that draws with
// WebGPU.

import * as wasm from "./pkg/mln_web.js";
import { serve } from "./tile-worker.ts";

serve(wasm);
