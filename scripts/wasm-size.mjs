#!/usr/bin/env node
// Measures raw / gzip -9 / brotli q11 sizes of the built WASM packages and
// (with --check) fails when a size exceeds its budget in scripts/wasm-size-budget.json.
//   node scripts/wasm-size.mjs [--check] [--only=viewer,sdk,sdk-no-js]
// Without --only every build whose file exists is measured; with --only a missing
// file is an error under --check. Budgets are the measured sizes +5% (see the .doc report).
// Uses node's built-in zlib (brotli quality 11, lgwin 24 = `brotli -q 11`), so it
// needs no external brotli binary. Run from pdf-editor-rust-core/ after the make targets.
import { readFileSync, existsSync } from 'node:fs';
import { gzipSync, brotliCompressSync, constants } from 'node:zlib';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..');
const budget = JSON.parse(readFileSync(join(here, 'wasm-size-budget.json'), 'utf8'));
const check = process.argv.includes('--check');
const onlyArg = process.argv.find((a) => a.startsWith('--only='))?.slice(7);
const only = onlyArg ? onlyArg.split(',') : null;

const brotli = (b) =>
  brotliCompressSync(b, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_LGWIN]: 24,
      [constants.BROTLI_PARAM_SIZE_HINT]: b.length,
    },
  }).length;

let failed = false;
const kb = (n) => (n / 1024).toFixed(0).padStart(6) + ' KiB';
console.log('build'.padEnd(10), 'file'.padEnd(34), 'raw'.padStart(11), 'gzip -9'.padStart(11), 'brotli 11'.padStart(11));
for (const [name, spec] of Object.entries(budget.builds)) {
  if (only && !only.includes(name)) continue;
  for (const f of spec.files) {
    const p = join(root, f.path);
    if (!existsSync(p)) {
      console.log(name.padEnd(10), f.path.split('/').pop().padEnd(34), 'MISSING (build it first)');
      if (check && only) failed = true;
      continue;
    }
    const buf = readFileSync(p);
    const m = { raw: buf.length, gzip: gzipSync(buf, { level: 9 }).length, brotli: brotli(buf) };
    console.log(name.padEnd(10), f.path.split('/').pop().padEnd(34), kb(m.raw), kb(m.gzip), kb(m.brotli),
      `  (${m.raw} / ${m.gzip} / ${m.brotli} bytes)`);
    if (check && f.budget) {
      for (const k of ['raw', 'gzip', 'brotli']) {
        if (f.budget[k] && m[k] > f.budget[k]) {
          console.error(`  FAIL ${name} ${k}: ${m[k]} > budget ${f.budget[k]}`);
          failed = true;
        }
      }
    }
  }
}
if (check && failed) process.exit(1);
