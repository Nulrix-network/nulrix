import test from 'node:test';
import assert from 'node:assert/strict';
import { createCore } from '../core.js';
import { previewSend, prepareSend, executeSend, SendError, addressKind } from '../send.js';
import { GatewayClient } from '../api.js';
import { mockWasm, mockFetch, mkUtxo, TXID } from './helpers.mjs';

const OWN = { address: 'tmOwntestnet00', tex_address: 'textest1own' };
const utxosResp = { tip_height: 200, utxos: [mkUtxo(500_000_000), mkUtxo(100_000_000, { is_coinbase: true, spendable: false, confirmations: 5 })] };

function gateway({ network = 'testnet0', broadcastBody = { txid: TXID }, broadcastStatus = 200, utxos = utxosResp } = {}) {
  const f = mockFetch([
    ['GET /v1/health', () => ({ body: { network, height: 200, best_block_hash: 'h', version: 't' } })],
    [/GET \/v1\/address\/.*\/utxos/, () => ({ body: utxos })],
    ['POST /v1/tx/broadcast', () => ({ status: broadcastStatus, body: broadcastBody })],
  ]);
  return { client: new GatewayClient('http://127.0.0.1:18080', { fetchImpl: f }), f };
}

test('core adapter: BigInt boundary, JSON parsing, fresh-seed validation', () => {
  const mod = mockWasm();
  const core = createCore(mod);
  const est = core.estimateFee(utxosResp.utxos, 'tmDest1234', 123n, 200, 'testnet0');
  assert.deepEqual(est, { fee_zat: 10000n, change_zat: 500_000_000n - 123n - 10000n, immature_zat: 100_000_000n, max_zat: 500_000_000n - 10000n });
  assert.equal(typeof mod.calls.estimate[0].amount, 'bigint');
  assert.deepEqual(core.deriveAccount('p', 'regtest', 0), { address: 'tmOwnregtest0', tex_address: 'textest1ownregtest0' });
  assert.throws(() => core.generateMnemonic(new Uint8Array(16)), RangeError);
  assert.throws(() => core.buildSignedV7Tx('p', 'testnet0', 0, [], 'tm', 1n, 1, new Uint8Array(8)), RangeError);
  assert.equal(core.validateMnemonic('a b'), false);
});

test('core adapter: falls back to Number encoding if the wasm build wants it', () => {
  const mod = mockWasm({ strictBigInt: false });
  const orig = mod.estimate_fee;
  mod.estimate_fee = (...a) => { if (typeof a[2] === 'bigint') throw new TypeError('u64 expects number'); return orig(...a); };
  const core = createCore(mod);
  assert.equal(core.estimateFee(utxosResp.utxos, 'tmDest1234', 123n, 200, 'testnet0').fee_zat, 10000n);
});

test('core adapter: errors from wasm are surfaced as Error with message', () => {
  const core = createCore(mockWasm());
  assert.throws(() => core.estimateFee(utxosResp.utxos, 'tmDest1234', 9_000_000_000n, 200, 'testnet0'), /insufficient funds/);
});

test('previewSend: address kinds, fee, max, amount errors', () => {
  const core = createCore(mockWasm());
  const base = { core, utxosResp, network: 'testnet0', ownAddress: OWN.address };
  let p = previewSend({ ...base, toText: '', amountText: '', maxMode: false });
  assert.equal(p.toStatus, 'empty'); assert.equal(p.fee, null); assert.equal(p.max, 500_000_000n - 10000n); assert.equal(p.immature, 100_000_000n);
  p = previewSend({ ...base, toText: 'bogus', amountText: '1', maxMode: false });
  assert.equal(p.toStatus, 'invalid');
  p = previewSend({ ...base, toText: 'tmDest1234', amountText: '1.5', maxMode: false });
  assert.equal(p.toStatus, 't'); assert.equal(p.amount, 150_000_000n); assert.equal(p.fee, 10000n); assert.equal(p.error, null);
  p = previewSend({ ...base, toText: 'textest1dest', amountText: '1', maxMode: false });
  assert.equal(p.toStatus, 'tex');
  p = previewSend({ ...base, toText: 'tmDest1234', amountText: '9', maxMode: false });
  assert.match(p.error, /insufficient/);
  p = previewSend({ ...base, toText: 'tmDest1234', amountText: '1.123456789', maxMode: false });
  assert.ok(p.amountError);
  p = previewSend({ ...base, toText: 'tmDest1234', amountText: '0', maxMode: false });
  assert.ok(p.amountError);
  p = previewSend({ ...base, toText: 'tmDest1234', amountText: '', maxMode: true });
  assert.equal(p.amount, 500_000_000n - 10000n); assert.equal(p.change, 0n);
  p = previewSend({ ...base, utxosResp: null, toText: 'tmDest1234', amountText: '1', maxMode: false });
  assert.equal(p.fee, null);
  // only immature funds: max is 0, no crash
  p = previewSend({ ...base, utxosResp: { tip_height: 1, utxos: [mkUtxo(5, { spendable: false })] }, toText: 'tmDest1234', amountText: '', maxMode: true });
  assert.equal(p.max, 0n); assert.equal(p.amount, null);
  assert.equal(addressKind('TEXtest1x'), 'tex'); assert.equal(addressKind('tm1'), 't');
});

test('prepareSend → executeSend: reviewed values are exactly what is signed and broadcast', async () => {
  const mod = mockWasm(); const core = createCore(mod);
  const { client, f } = gateway();
  const snap = await prepareSend({ client, core, account: OWN, network: 'testnet0', toText: ' tmDest1234 ', amountText: '2', maxMode: false });
  assert.equal(snap.to, 'tmDest1234');
  assert.equal(snap.amount, 200_000_000n); assert.equal(snap.fee, 10000n); assert.equal(snap.total, 200_010_000n);
  assert.equal(snap.change, 500_000_000n - 200_010_000n);
  assert.ok(Object.isFrozen(snap));
  assert.equal(mod.calls.build.length, 0, 'nothing is signed during review');
  assert.equal(f.log.filter((r) => r.method === 'POST').length, 0, 'nothing is broadcast during review');
  const seeds = [];
  const rng = () => { const s = crypto.getRandomValues(new Uint8Array(32)); seeds.push(Uint8Array.from(s)); return s; };
  const res = await executeSend({ client, core, phrase: 'my phrase', snapshot: snap, rng });
  assert.equal(res.txid, TXID); assert.equal(res.txidMatches, true); assert.equal(res.fee, 10000n);
  assert.equal(mod.calls.build.length, 1);
  const b = mod.calls.build[0];
  assert.equal(b.amount, 200_000_000n); assert.equal(b.tip, 200); assert.equal(b.to, 'tmDest1234'); assert.equal(b.net, 'testnet0');
  assert.deepEqual(b.seed, seeds[0], 'rng seed passed to core');
  const post = f.log.filter((r) => r.method === 'POST');
  assert.equal(post.length, 1);
  assert.equal(JSON.parse(post[0].body).raw_tx_hex.startsWith('0900'), true);
  assert.ok(!f.log.some((r) => /my phrase|word/.test(String(r.body) + r.path)), 'phrase never sent over network');
});

test('each send uses a fresh rng seed (default rng)', async () => {
  const mod = mockWasm(); const core = createCore(mod);
  const { client } = gateway();
  const snap = await prepareSend({ client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false });
  await executeSend({ client, core, phrase: 'p', snapshot: snap });
  await executeSend({ client, core, phrase: 'p', snapshot: snap });
  assert.notDeepEqual(mod.calls.build[0].seed, mod.calls.build[1].seed);
  assert.ok(mod.calls.build[0].seed.some((x) => x !== 0), 'seed was captured before being zeroised?');
});

test('MAX sends everything spendable with zero change', async () => {
  const core = createCore(mockWasm());
  const { client } = gateway();
  const snap = await prepareSend({ client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '', maxMode: true });
  assert.equal(snap.amount, 500_000_000n - 10000n); assert.equal(snap.change, 0n); assert.equal(snap.immature, 100_000_000n);
});

test('gateway network mismatch blocks review and send', async () => {
  const mod = mockWasm(); const core = createCore(mod);
  const bad = gateway({ network: 'regtest' });
  await assert.rejects(() => prepareSend({ client: bad.client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false }),
    (e) => e instanceof SendError && e.code === 'network-mismatch');
  const good = gateway();
  const snap = await prepareSend({ client: good.client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false });
  await assert.rejects(() => executeSend({ client: bad.client, core, phrase: 'p', snapshot: snap }), (e) => e.code === 'network-mismatch');
  assert.equal(mod.calls.build.length, 0, 'must not sign when network differs');
});

test('invalid address / amount / insufficient funds rejected before any signing', async () => {
  const mod = mockWasm(); const core = createCore(mod);
  const { client } = gateway();
  const go = (toText, amountText, maxMode = false) => prepareSend({ client, core, account: OWN, network: 'testnet0', toText, amountText, maxMode });
  await assert.rejects(() => go('nope', '1'), (e) => e.code === 'invalid-address');
  await assert.rejects(() => go('t1MainnetAddr', '1'), (e) => e.code === 'invalid-address');
  await assert.rejects(() => go('tmDest1234', 'abc'), (e) => e.code === 'invalid-amount');
  await assert.rejects(() => go('tmDest1234', '0'), (e) => e.code === 'invalid-amount');
  await assert.rejects(() => go('tmDest1234', '50'), (e) => e.code === 'estimate' && /insufficient/.test(e.message));
  assert.equal(mod.calls.build.length, 0);
});

test('fee/change drift between review and signing aborts without broadcasting', async () => {
  const mod = mockWasm(); const core = createCore(mod);
  const { client, f } = gateway();
  const snap = await prepareSend({ client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false });
  const orig = mod.build_signed_v7_tx;
  mod.build_signed_v7_tx = (...a) => JSON.stringify({ ...JSON.parse(orig(...a)), fee_zat: 99999 });
  await assert.rejects(() => executeSend({ client, core, phrase: 'p', snapshot: snap }), (e) => e.code === 'changed');
  assert.equal(f.log.filter((r) => r.method === 'POST').length, 0);
});

test('broadcast rejection surfaces gateway message; txid mismatch flagged', async () => {
  const core = createCore(mockWasm());
  let g = gateway({ broadcastStatus: 400, broadcastBody: { error: 'tx rejected: mempool conflict' } });
  let snap = await prepareSend({ client: g.client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false });
  await assert.rejects(() => executeSend({ client: g.client, core, phrase: 'p', snapshot: snap }), (e) => e.code === 'broadcast' && /mempool conflict/.test(e.message));
  g = gateway({ broadcastBody: { txid: 'cd'.repeat(32) } });
  snap = await prepareSend({ client: g.client, core, account: OWN, network: 'testnet0', toText: 'tmDest1234', amountText: '1', maxMode: false });
  const res = await executeSend({ client: g.client, core, phrase: 'p', snapshot: snap });
  assert.equal(res.txidMatches, false);
});
