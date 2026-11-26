#!/usr/bin/env node
// Artifact check for the license key split (G7).
//
//   node scripts/check-license-artifact.mjs <file.wasm|binary>... (--test-build | --release)
//        [--allow-placeholder] [--forbid-hex <hex>] [--package-list]
//
// Always asserts every artifact does NOT contain the committed TEST private key
// (32-byte seed, 64-byte seed||pk, or their hex spellings).
//
//   --test-build  dev/e2e builds (make ... LICENSE_TEST=1): the TEST public key must be present.
//   --release     shipped builds: the TEST public key must be ABSENT and the committed release
//                 public key (src/license/release_pubkey.rs) must be present. A still-all-zero
//                 placeholder fails unless --allow-placeholder (a build that fails closed).
//   --package-list also runs `cargo package --list` and asserts no key files ship.
import { createPrivateKey, createPublicKey } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const args = process.argv.slice(2);
const opt = (name) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
};
const files = args.filter((a, i) => !a.startsWith('--') && args[i - 1] !== '--forbid-hex');
if (files.length === 0 && !args.includes('--release') && !args.includes('--package-list')) {
  console.error('usage: check-license-artifact.mjs <artifact...> (--test-build | --release) [--allow-placeholder] [--forbid-hex H] [--package-list]');
  process.exit(2);
}

const seedHex = readFileSync(`${root}/tests/fixtures/license/test-ed25519.key`, 'utf8').trim();
const seed = Buffer.from(seedHex, 'hex');
const priv = createPrivateKey({
  key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]),
  format: 'der',
  type: 'pkcs8',
});
const testPub = createPublicKey(priv).export({ format: 'der', type: 'spki' }).subarray(12);
const testMode = args.includes('--test-build');
const releaseMode = args.includes('--release');
if (testMode === releaseMode) {
  console.error('pass exactly one of --test-build or --release');
  process.exit(2);
}
let releasePub = null;
if (releaseMode) {
  const src = readFileSync(`${root}/src/license/release_pubkey.rs`, 'utf8');
  const bytes = [...src.matchAll(/0x([0-9a-fA-F]{2})/g)].map((m) => parseInt(m[1], 16));
  if (bytes.length !== 32) throw new Error('cannot parse release_pubkey.rs');
  releasePub = Buffer.from(bytes);
  if (releasePub.every((b) => b === 0) && !args.includes('--allow-placeholder')) {
    console.error('FAIL release public key is still the all-zero placeholder (src/license/release_pubkey.rs)');
    process.exit(1);
  }
  if (releasePub.equals(testPub)) {
    console.error('FAIL release public key equals the TEST public key');
    process.exit(1);
  }
}

const forbidden = [
  ['test private seed (raw)', seed],
  ['test secret key seed||pk (raw)', Buffer.concat([seed, testPub])],
  ['test private seed (hex)', Buffer.from(seedHex)],
];
const extra = opt('--forbid-hex');
if (extra) forbidden.push(['--forbid-hex value (raw)', Buffer.from(extra, 'hex')], ['--forbid-hex value (hex)', Buffer.from(extra)]);

let failed = false;
for (const f of files) {
  const data = readFileSync(f);
  for (const [label, needle] of forbidden) {
    if (data.includes(needle)) {
      console.error(`FAIL ${f}: contains ${label}`);
      failed = true;
    }
  }
  if (testMode) {
    if (data.includes(testPub)) console.log(`ok   ${f}: TEST public key present, no private key material`);
    else {
      console.error(`FAIL ${f}: TEST public key not found`);
      failed = true;
    }
  } else {
    if (data.includes(testPub)) {
      console.error(`FAIL ${f}: release artifact embeds the TEST public key`);
      failed = true;
    }
    if (!releasePub.every((b) => b === 0) && !data.includes(releasePub)) {
      console.error(`FAIL ${f}: release public key not found`);
      failed = true;
    }
    if (!failed) console.log(`ok   ${f}: no test key material; release key ${releasePub.every((b) => b === 0) ? '(placeholder, fails closed)' : 'present'}`);
  }
}

if (args.includes('--package-list')) {
  const list = execFileSync('cargo', ['package', '--list', '--allow-dirty', '--no-verify'], {
    cwd: root,
    encoding: 'utf8',
  }).split('\n');
  const bad = list.filter((p) => /\.key$|^tests\/fixtures\/license|ed25519|test_key\.rs$/i.test(p));
  if (bad.length) {
    console.error(`FAIL cargo package would ship key material: ${bad.join(', ')}`);
    failed = true;
  } else {
    console.log(`ok   cargo package --list (${list.length} files): no private key files`);
  }
}
process.exit(failed ? 1 : 0);
