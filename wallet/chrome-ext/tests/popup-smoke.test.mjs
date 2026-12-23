// End-to-end smoke test of popup.js against a fake DOM, the mock wasm module and a mock gateway.
import test from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { installDom, all, byText, hasText } from './fake-dom.mjs';
import { memStorage, mockFetch, mkUtxo, TXID } from './helpers.mjs';

// Redirect ./wasm/tensorcash_wallet_core.js to the mock (real WASM is built separately).
const hooks = `
export async function resolve(spec, ctx, next) {
  if (spec.endsWith('wasm/tensorcash_wallet_core.js')) return { url: ${JSON.stringify(new URL('./mock-wasm-module.mjs', import.meta.url).href)}, shortCircuit: true };
  return next(spec, ctx);
}`;
register('data:text/javascript,' + encodeURIComponent(hooks));

const dom = installDom();
const store = memStorage();
globalThis.chrome = { storage: { local: {
  get: async (k) => ({ [k]: await store.get(k) }),
  set: async (o) => { for (const [k, v] of Object.entries(o)) await store.set(k, v); },
  remove: async (k) => store.remove(k),
} } };
globalThis.navigator ??= {};
Object.defineProperty(globalThis, 'navigator', { value: { clipboard: { writeText: async (t) => { globalThis.__clip = t; } } }, configurable: true });
const realSetInterval = globalThis.setInterval;
globalThis.setInterval = (...a) => { const t = realSetInterval(...a); t.unref?.(); return t; };
let broadcasts = [];
globalThis.fetch = mockFetch([
  ['GET /v1/health', () => ({ body: { network: 'testnet0', height: 321, best_block_hash: 'bb', version: 'x' } })],
  [/GET \/v1\/address\/.*\/balance/, () => ({ body: { address: 'a', balance_zat: 750_000_000, spendable_zat: 650_000_000, immature_zat: 100_000_000, tip_height: 321 } })],
  [/GET \/v1\/address\/.*\/utxos/, () => ({ body: { tip_height: 321, utxos: [mkUtxo(650_000_000), mkUtxo(100_000_000, { is_coinbase: true, spendable: false, confirmations: 3 })] } })],
  [/GET \/v1\/address\/.*\/txs/, () => ({ body: { tip_height: 321, txs: [{ txid: TXID, height: 320, direction: 'in', amount_zat: 5000 }] } })],
  ['POST /v1/tx/broadcast', (u, init) => { broadcasts.push(JSON.parse(init.body)); return { body: { txid: TXID } }; }],
]);

const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
async function until(fn, what, ms = 8000) {
  const t0 = Date.now();
  for (;;) { const v = fn(); if (v) return v; if (Date.now() - t0 > ms) throw new Error('timeout waiting for ' + what); await tick(25); }
}
const input = (root, ph) => all(root, (e) => e.tagName === 'INPUT' && (e.getAttribute('placeholder') ?? '').startsWith(ph) || (e.getAttribute('aria-label') === ph))[0];
const type = (el, v) => { el.value = v; el.dispatch('input'); };
const click = (el) => { assert.ok(el, 'element to click'); el.dispatch('click'); };
const PW = 'correct horse battery';

test('popup flow: create → main → send → lock → unlock → show phrase', async () => {
  await import('../popup.js');
  const { app } = dom;
  await until(() => byText(app, 'Create new wallet', 'button'), 'welcome');
  assert.ok(byText(app, 'Restore from 24 words', 'button'));

  // --- create
  click(byText(app, 'Create new wallet', 'button'));
  const words = all(app, (e) => e.tagName === 'LI');
  assert.equal(words.length, 24);
  const submit = all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Create wallet')[0];
  assert.equal(submit.disabled, true, 'needs confirmation + password');
  const ack = all(app, (e) => e.tagName === 'INPUT' && e.getAttribute('type') === 'checkbox')[0];
  type(input(app, 'Password'), PW); type(input(app, 'Repeat password'), PW);
  assert.equal(submit.disabled, true, 'still needs the checkbox');
  ack.checked = true; ack.dispatch('input');
  assert.equal(submit.disabled, false);
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');

  // --- main screen
  await until(() => hasText(app, /Available balance/), 'main');
  await until(() => hasText(app, /Block 321/), 'status block height');
  assert.ok(hasText(app, /6\.5/), 'spendable balance shown');
  assert.ok(hasText(app, /Maturing \(coinbase\): 1\.00 tNLRX/), 'immature line');
  assert.ok(hasText(app, /tmOwntestnet00/), 'tm address');
  assert.ok(hasText(app, /textest1owntestnet00/), 'TEX address');
  const vault = await store.get('tcw_vault');
  assert.equal(vault.iter, 600000);
  assert.ok(!JSON.stringify(vault).includes('word'), 'no plaintext phrase in storage');

  // QR dialog
  click(byText(app, 'QR code', 'button'));
  assert.ok(all(dom.body, (e) => e.tagName === 'CANVAS').length === 1);
  click(all(dom.body, (e) => e.tagName === 'BUTTON' && e.textContent === 'Close')[0]);

  // Shielded tab
  click(all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Shielded')[0]);
  assert.ok(hasText(app, /Shielded \(Ironwood\)/) && hasText(app, /Shielded balance/));

  // --- activity
  click(all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Activity')[0]);
  assert.ok(hasText(app, /\+0\.00005 tNLRX/));

  // --- send
  click(all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Send' && e.getAttribute('role') === 'tab')[0]);
  const to = await until(() => input(app, 'tm… or textest'), 'send form');
  const amt = input(app, 'Amount in tNLRX');
  await until(() => !hasText(app, /Loading your coins/), 'utxos loaded');
  const review = all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Review')[0];
  type(to, 'bogus');
  assert.ok(hasText(app, /Not a valid Testnet-0 address/));
  type(to, 'tmDestination001'); type(amt, '2');
  assert.ok(hasText(app, /✓ Transparent address/));
  assert.ok(hasText(app, /0\.00010 tNLRX/), 'live fee');
  assert.equal(review.disabled, false);
  // MAX
  click(byText(app, 'MAX', 'button'));
  assert.equal(amt.value, '6.4999');
  type(amt, '2');
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(app, /Review transaction/), 'review screen');
  assert.equal(broadcasts.length, 0, 'nothing broadcast before confirmation');
  assert.ok(hasText(app, /tmDestination001/) && hasText(app, /2\.00 tNLRX/) && hasText(app, /Total deducted/));
  click(byText(app, 'Confirm & broadcast', 'button'));
  await until(() => hasText(app, /Transaction broadcast/), 'success');
  assert.equal(broadcasts.length, 1);
  assert.ok(hasText(app, new RegExp(TXID)));

  // --- lock / unlock
  click(all(app, (e) => e.tagName === 'BUTTON' && e.getAttribute('aria-label') === 'Lock wallet')[0]);
  await until(() => hasText(app, /Wallet locked/), 'lock screen');
  assert.ok(!hasText(app, /Available balance/));
  const pw = input(app, 'Password');
  type(pw, 'wrong password!!');
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(app, /Wrong password/), 'wrong password message');
  type(input(app, 'Password'), PW);
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(app, /Available balance/), 'unlocked');

  // --- settings: reveal phrase requires password
  click(all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Settings')[0]);
  click(byText(app, 'Sign Testnet-0 Claim…', 'button'));
  let claim = all(dom.body, (e) => e.className === 'overlay')[0];
  assert.ok(hasText(claim, /Generate a fresh Mainnet seed separately/));
  const claimTo = input(claim, 'Mainnet payout address');
  type(claimTo, 't1freshMainnetAddress');
  type(input(claim, 'Snapshot SHA-256'), 'a'.repeat(64));
  click(byText(claim, 'Sign Claim', 'button'));
  assert.ok(hasText(claim, /Verified locally ✓/), `receipt appears only after local verification: ${claim.textContent}`);
  const signed = input(claim, 'Signed claim receipt JSON');
  assert.equal(signed.tagName, 'TEXTAREA');
  assert.equal(signed.readOnly, true);
  assert.equal(JSON.parse(signed.value).mainnet_address, 't1freshMainnetAddress');
  click(all(claim, (e) => e.tagName === 'BUTTON' && e.getAttribute('aria-label') === 'Close')[0]);
  click(byText(app, 'Verify Claim JSON…', 'button'));
  claim = all(dom.body, (e) => e.className === 'overlay')[0];
  type(input(claim, 'Claim receipt JSON'), JSON.stringify({ version: 1, testnet_address: 'tmSource', mainnet_address: 't1Destination', snapshot_sha256: 'b'.repeat(64) }));
  click(byText(claim, 'Verify offline', 'button'));
  assert.ok(hasText(claim, /Signature verified locally/));
  click(all(claim, (e) => e.tagName === 'BUTTON' && e.getAttribute('aria-label') === 'Close')[0]);

  click(all(app, (e) => e.tagName === 'BUTTON' && e.textContent.startsWith('Show recovery phrase'))[0]);
  const modal = await until(() => all(dom.body, (e) => e.className === 'overlay')[0], 'modal');
  assert.equal(all(modal, (e) => e.tagName === 'LI').length, 0, 'no words before password');
  type(input(modal, 'Password'), 'nope-nope-nope');
  all(modal, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(modal, /Wrong password/), 'reveal wrong password');
  type(input(modal, 'Password'), PW);
  all(modal, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => all(modal, (e) => e.tagName === 'LI').length === 24, '24 words shown');
  click(all(modal, (e) => e.tagName === 'BUTTON' && e.textContent === 'Close')[0]);
  assert.equal(all(dom.body, (e) => e.className === 'overlay').length, 0, 'modal closed and words cleared');
});
