// UI regression test for Nulrix Wallet v0.2.2 Ironwood send flow:
// Verifies Review -> Back -> Review -> Prove & broadcast never leaves st.busy stuck true.
import test from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { installDom, all, byText, hasText } from './fake-dom.mjs';
import { memStorage, mockFetch, mkUtxo, TXID } from './helpers.mjs';

const ironwoodMockSrc = `
import { mockWasm } from ${JSON.stringify(new URL('./helpers.mjs', import.meta.url).href)};
const m = mockWasm();
const NET_PREFIX = { testnet0: ['tm', 'textest', 'utest1'], regtest: ['tm', 'textest', 'uregtest1'], mainnet: ['t1', 'tex1', 'u1'] };
export default m.default;
export const { generate_mnemonic, validate_mnemonic, sign_testnet_claim, verify_testnet_claim, estimate_fee, build_signed_v7_tx } = m;
export const derive_account = (phrase, net, idx) => JSON.stringify({
  address: NET_PREFIX[net][0] + 'Own' + net + idx,
  tex_address: NET_PREFIX[net][1] + '1own' + net + idx,
  shielded_address: NET_PREFIX[net][2] + 'own' + net + idx,
  fvk_hex: '33'.repeat(64),
});
export const validate_address = (a, net) => NET_PREFIX[net].some((p) => a.startsWith(p)) && a.length > 8;
export const address_kind = (a, net) => {
  if (!NET_PREFIX[net].some((p) => a.startsWith(p)) || a.length <= 8) throw 'invalid address';
  return (a.startsWith('u1') || a.startsWith('utest1') || a.startsWith('uregtest1')) ? 'shielded' : (a.startsWith('tex1') || a.startsWith('textest')) ? 'tex' : 'p2pkh';
};
export const estimate_shielded_fee = (reqJson) => {
  const req = JSON.parse(reqJson);
  const fee = 3000;
  const max = 650_000_000 - fee;
  if (req.amount_zat + fee > 650_000_000) throw 'insufficient funds';
  return JSON.stringify({ fee_zat: fee, change_zat: 650_000_000 - req.amount_zat - fee, max_zat: max });
};
export const scan_ironwood_batch = (_state, _fvk, batchJson) => {
  const batch = JSON.parse(batchJson);
  const last = batch.blocks.at(-1);
  return JSON.stringify({
    reorg_detected: false,
    synced_height: last?.height ?? 0,
    synced_hash: last?.hash ?? 'bb'.repeat(32),
    tree_root_hex: 'aa'.repeat(32),
    tree_size: 0,
    state_json: JSON.stringify({ synced_height: last?.height ?? 0 }),
    shielded_balance_zat: '0',
    history: [],
  });
};
`;

const hooks = `
export async function resolve(spec, ctx, next) {
  if (spec.endsWith('wasm/tensorcash_wallet_core.js')) {
    return { url: ${JSON.stringify('data:text/javascript,' + encodeURIComponent(ironwoodMockSrc))}, shortCircuit: true };
  }
  return next(spec, ctx);
}`;
register('data:text/javascript,' + encodeURIComponent(hooks));

const dom = installDom();
const store = memStorage();
const runtimeMessages = [];
globalThis.chrome = {
  storage: {
    local: {
      get: async (k) => (k === null ? Object.fromEntries(store._m.entries()) : { [k]: await store.get(k) }),
      set: async (o) => { for (const [k, v] of Object.entries(o)) await store.set(k, v); },
      remove: async (k) => store.remove(k),
    },
  },
  runtime: {
    sendMessage: async (msg) => {
      runtimeMessages.push(msg);
      if (msg?.type === 'ironwood-send') {
        const job = { id: msg.id, mode: msg.mode, status: 'proving', updated: Date.now() };
        await store.set(`tcw_job_${msg.id}`, job);
        return { ok: true, job };
      }
      return { ok: true };
    },
  },
};
globalThis.navigator ??= {};
Object.defineProperty(globalThis, 'navigator', { value: { clipboard: { writeText: async () => {} } }, configurable: true });
const realSetInterval = globalThis.setInterval;
globalThis.setInterval = (...a) => { const t = realSetInterval(...a); t.unref?.(); return t; };

globalThis.fetch = mockFetch([
  ['GET /v1/health', () => ({ body: { network: 'testnet0', height: 321, best_block_hash: 'bb'.repeat(32), version: 'x' } })],
  [/GET \/v1\/address\/.*\/balance/, () => ({ body: { address: 'a', balance_zat: 650_000_000, spendable_zat: 650_000_000, immature_zat: 0, tip_height: 321 } })],
  [/GET \/v1\/address\/.*\/utxos/, () => ({ body: { tip_height: 321, utxos: [mkUtxo(650_000_000)] } })],
  [/GET \/v1\/address\/.*\/txs/, () => ({ body: { tip_height: 321, txs: [{ txid: TXID, height: 320, direction: 'in', amount_zat: 5000 }] } })],
  [/GET \/v1\/ironwood\/blocks/, () => ({ body: { tip_height: 321, blocks: [{ height: 321, hash: 'bb'.repeat(32) }] } })],
  [/GET \/v1\/ironwood\/treestate/, () => ({ body: { height: 321, hash: 'bb'.repeat(32), ironwood_root_hex: 'aa'.repeat(32), ironwood_size: 0 } })],
]);

const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
async function until(fn, what, ms = 8000) {
  const t0 = Date.now();
  for (;;) { const v = fn(); if (v) return v; if (Date.now() - t0 > ms) throw new Error('timeout waiting for ' + what); await tick(25); }
}
const input = (root, ph) => all(root, (e) => e.tagName === 'INPUT' && ((e.getAttribute('placeholder') ?? '').startsWith(ph) || (e.getAttribute('aria-label') === ph)))[0];
const type = (el, v) => { el.value = v; el.dispatch('input'); };
const click = (el) => { assert.ok(el, 'element to click'); el.dispatch('click'); };

test('Ironwood UI flow: Review resets st.busy, Back re-enables Review, Prove & broadcast dispatches job', async () => {
  await import('../popup.js');
  const { app } = dom;

  // Create wallet
  await until(() => byText(app, 'Create new wallet', 'button'), 'welcome');
  click(byText(app, 'Create new wallet', 'button'));
  const ack = all(app, (e) => e.tagName === 'INPUT' && e.getAttribute('type') === 'checkbox')[0];
  type(input(app, 'Password'), 'correct horse battery');
  type(input(app, 'Repeat password'), 'correct horse battery');
  ack.checked = true; ack.dispatch('input');
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');

  // Wait for main screen + Shield button
  await until(() => hasText(app, /Block 321/), 'block height');
  const shieldBtn = await until(() => byText(app, 'Shield (t → z)', 'button'), 'shield button');
  click(shieldBtn);

  // Fill Shield form
  const amt = await until(() => input(app, 'Amount in tNLRX'), 'amount input');
  await until(() => !hasText(app, /Loading coins/), 'utxos loaded');
  type(amt, '1.00');
  const review1 = all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Review')[0];
  assert.equal(review1.disabled, false, 'Review button should be enabled');

  // 1) Click Review -> must advance to Ironwood review screen with st.busy === false
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(app, /Review Ironwood transaction/), 'ironwood review screen');

  // 2) Click Back -> Review button must NOT be stuck disabled (verifies st.busy === false)
  click(byText(app, 'Back', 'button'));
  const review2 = await until(() => all(app, (e) => e.tagName === 'BUTTON' && e.textContent === 'Review')[0], 'form after Back');
  assert.equal(review2.disabled, false, 'Review button must not stay disabled after Back');

  // 3) Click Review again -> Click Prove & broadcast -> must dispatch ironwood-send job
  all(app, (e) => e.tagName === 'FORM')[0].dispatch('submit');
  await until(() => hasText(app, /Review Ironwood transaction/), 'ironwood review screen again');
  const before = runtimeMessages.filter((m) => m?.type === 'ironwood-send').length;
  click(byText(app, 'Prove & broadcast', 'button'));
  await until(() => hasText(app, /Ironwood transfer/), 'ironwood job screen');
  const after = runtimeMessages.filter((m) => m?.type === 'ironwood-send');
  assert.equal(after.length, before + 1, 'Prove & broadcast must send ironwood-send message');
  assert.equal(after.at(-1).mode, 'shield');
  assert.equal(after.at(-1).request.amount_zat, 100_000_000);
});
