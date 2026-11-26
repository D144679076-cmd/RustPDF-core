#!/usr/bin/env node
// Quick wasm render-time check (G5). Loads a viewer-build .wasm in node and times
// page renders of the repo fixtures. Compares builds: run once per .wasm.
//   node scripts/wasm-render-bench.mjs <path/to/rectopdf_viewer_bg.wasm> [runs]
// The JS glue is taken from ../packages/viewer/pkg (identical API across builds).
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const wasmPath = resolve(process.argv[2] ?? '../packages/viewer/pkg/rectopdf_viewer_bg.wasm');
const runs = Number(process.argv[3] ?? 7);
const glue = await import(pathToFileURL(join(here, '../../packages/viewer/pkg/rectopdf_viewer.js')).href);
const t0 = performance.now();
glue.initSync({ module: readFileSync(wasmPath) });
console.log(`wasm instantiate: ${(performance.now() - t0).toFixed(0)} ms`);

const cases = [
  ['multipage.pdf', 0, 2], ['Group-3.pdf', 0, 1], ['Group-3.pdf', 1, 1],
  ['Unit_1.pdf', 0, 1], ['Laspeyres_and_Paasche.pdf', 0, 1],
];
const med = (a) => a.slice().sort((x, y) => x - y)[Math.floor(a.length / 2)];
for (const [file, page, scale] of cases) {
  const bytes = readFileSync(join(here, '../tests/fixtures', file));
  const doc = glue.WasmDocument.parse(new Uint8Array(bytes));
  const times = [];
  for (let i = 0; i < runs; i++) {
    const s = performance.now();
    const r = glue.WasmRenderer.render_page(doc, page, scale);
    times.push(performance.now() - s);
    r.free();
  }
  console.log(`${file} p${page} @${scale}x: first ${times[0].toFixed(0)} ms, median ${med(times).toFixed(0)} ms (n=${runs})`);
  doc.free();
}
