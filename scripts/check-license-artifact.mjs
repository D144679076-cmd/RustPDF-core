#!/usr/bin/env node
// Artifact check for the license key split (G7).
//
//   node scripts/check-license-artifact.mjs <file.wasm|binary> [more files...]
//        [--pubkey-hex <64 hex>]   expected public key (default: the TEST public key)
//        [--package-list]          also run `cargo package --list` and assert no private key ships
//
// Asserts that every given artifact
//   * does NOT contain the committed TEST private key (32-byte seed, the 64-byte
//     expanded secret key seed||pk, or their hex spellings), and
//   * DOES contain the 32 raw public-key bytes.
// Release builds are checked with --pubkey-hex <release public key>; the maintainer's
// real private key is never needed here (only the test key is looked for, plus any
// `--forbid-hex <hex>` value you pass).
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
const files = args.filter((a, i) => !a.startsWith('--') && !args[i - 1]?.startsWith('--'));
if (files.length === 0) {
  console.error('usage: check-license-artifact.mjs <artifact...> [--pubkey-hex H] [--forbid-hex H] [--package-list]');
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
const pubHex = opt('--pubkey-hex') ?? testPub.toString('hex');
const pub = Buffer.from(pubHex, 'hex');
if (pub.length !== 32) throw new Error('--pubkey-hex must be 32 bytes');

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
  if (opt('--pubkey-hex') && !pub.equals(testPub) && data.includes(testPub)) {
    console.error(`FAIL ${f}: release artifact embeds the TEST public key`);
    failed = true;
  }
  if (!data.includes(pub)) {
    console.error(`FAIL ${f}: public key ${pubHex} not found`);
    failed = true;
  } else {
    console.log(`ok   ${f}: public key present, no private key material`);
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
