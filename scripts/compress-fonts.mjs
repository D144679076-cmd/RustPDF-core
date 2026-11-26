#!/usr/bin/env node
// Regenerates the brotli font bundles embedded by src/fonts/font_resolver.rs.
//
//   node scripts/compress-fonts.mjs        (from pdf-editor-rust-core/)
//
// Two bundles, each ONE brotli stream (quality 11, font mode):
//   liberation.br  - all 12 Liberation faces, order Sans, Serif, Mono x Regular, Bold,
//                    Italic, BoldItalic (indices 0..11), so all faces compress against
//                    each other; this matches brotli of the raw TTFs inside the .wasm
//                    to within ~7 KB (per-family bundles cost ~121 KB more).
//   dejavu-sans.br - DejaVu Sans, the Unicode / Symbol fallback, inflated only when used. Payload layout
// before compression:  u32le count | count x u32le length | face bytes ...
// Output is deterministic. The raw .ttf files stay in the repository as the licensed
// source of truth; a unit test asserts each bundle inflates to exactly those files.
// Why brotli and not deflate: see .doc/wasm-bundle-size-2026-11-26.md (deflate-embedded
// fonts defeat the transfer-level brotli/gzip of the .wasm and made it 29% larger).
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { brotliCompressSync, constants } from 'node:zlib';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', 'assets', 'fonts');
const styles = ['Regular', 'Bold', 'Italic', 'BoldItalic'];
const bundles = {
  liberation: ['Sans', 'Serif', 'Mono'].flatMap((f) =>
    styles.map((s) => `liberation/Liberation${f}-${s}.ttf`),
  ),
  'dejavu-sans': ['dejavu/DejaVuSans.ttf'],
};
mkdirSync(join(root, 'bundles'), { recursive: true });
for (const [name, files] of Object.entries(bundles)) {
  const faces = files.map((f) => readFileSync(join(root, f)));
  const header = Buffer.alloc(4 + 4 * faces.length);
  header.writeUInt32LE(faces.length, 0);
  faces.forEach((f, i) => header.writeUInt32LE(f.length, 4 + 4 * i));
  const payload = Buffer.concat([header, ...faces]);
  const out = brotliCompressSync(payload, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_LGWIN]: 24,
      [constants.BROTLI_PARAM_MODE]: constants.BROTLI_MODE_FONT,
      [constants.BROTLI_PARAM_SIZE_HINT]: payload.length,
    },
  });
  writeFileSync(join(root, 'bundles', `${name}.br`), out);
  console.log(`${name}.br: ${payload.length} -> ${out.length} bytes`);
}
