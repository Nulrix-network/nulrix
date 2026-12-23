import test from 'node:test';
import assert from 'node:assert/strict';
import { GatewayClient, GatewayError, normalizeTxs } from '../api.js';
import { mockFetch, mkUtxo, TXID } from './helpers.mjs';

const ADDR = 'tmAddr1';

function client(routes, opts) {
  const f = mockFetch(routes);
  return { c: new GatewayClient('http://127.0.0.1:18080/', { fetchImpl: f, ...opts }), f };
}

test('health ok / unknown network rejected', async () => {
  let net = 'testnet0';
  const { c, f } = client([['GET /v1/health', () => ({ body: { network: net, height: 42, best_block_hash: 'x', version: '0.1' } })]]);
  assert.deepEqual(await c.health(), { network: 'testnet0', height: 42, best_block_hash: 'x', version: '0.1' });
  assert.equal(f.log[0].path, '/v1/health');
  assert.equal(f.log[0].init.credentials, 'omit');
  assert.equal(f.log[0].init.redirect, 'error');
  net = 'litecoin';
  await assert.rejects(() => c.health(), (e) => e instanceof GatewayError && e.kind === 'shape');
});

test('balance parses to BigInt', async () => {
  const { c, f } = client([[`GET /v1/address/${ADDR}/balance`, () => ({ body: { address: ADDR, balance_zat: 300, spendable_zat: 200, immature_zat: 100, tip_height: 7 } })]]);
  const b = await c.balance(ADDR);
  assert.deepEqual(b, { balance_zat: 300n, spendable_zat: 200n, immature_zat: 100n, tip_height: 7 });
  assert.equal(f.log[0].path, `/v1/address/${ADDR}/balance`);
});

test('balance with garbage fields rejected', async () => {
  const { c } = client([[/balance/, () => ({ body: { balance_zat: -1, spendable_zat: 'x', immature_zat: 0 } })]]);
  await assert.rejects(() => c.balance(ADDR), (e) => e.kind === 'shape');
});

test('utxos validated and normalised', async () => {
  const good = mkUtxo(5000, { txid: 'EE'.repeat(32) });
  const { c } = client([[/utxos/, () => ({ body: { tip_height: 130, utxos: [good] } })]]);
  const r = await c.utxos(ADDR);
  assert.equal(r.tip_height, 130);
  assert.equal(r.utxos[0].txid, 'ee'.repeat(32));
  const { c: c2 } = client([[/utxos/, () => ({ body: { tip_height: 1, utxos: [{ ...good, txid: 'zz' }] } })]]);
  await assert.rejects(() => c2.utxos(ADDR), (e) => e.kind === 'shape');
});

test('txs normalisation: array form, object form, direction/amount/confirmations', () => {
  const tip = 100;
  const n = normalizeTxs({ tip_height: tip, txs: [
    { txid: TXID, height: 90, direction: 'received', amount_zat: 5000 },
    { txid: TXID.toUpperCase(), height: null, direction: 'out', satoshis: '700' },
    { txid: 'bad' },
  ] });
  assert.equal(n.length, 2);
  assert.deepEqual(n[0], { txid: TXID, height: 90, confirmations: 11, direction: 'in', amount_zat: 5000n });
  assert.deepEqual(n[1], { txid: TXID, height: null, confirmations: 0, direction: 'out', amount_zat: 700n });
  assert.equal(normalizeTxs([TXID]).length, 1);
  assert.deepEqual(normalizeTxs({}), []);
});

test('txs request carries bounded limit', async () => {
  const { c, f } = client([[/txs/, () => ({ body: { txs: [] } })]]);
  await c.txs(ADDR, 25);
  await c.txs(ADDR, 9999);
  assert.equal(f.log[0].path, `/v1/address/${ADDR}/txs?limit=25`);
  assert.equal(f.log[1].path, `/v1/address/${ADDR}/txs?limit=100`);
});

test('broadcast: strict hex, POST body, txid check, error surfacing', async () => {
  const { c, f } = client([['POST /v1/tx/broadcast', (u, init) => {
    const raw = JSON.parse(init.body).raw_tx_hex;
    return raw.startsWith('ff') ? { status: 400, body: { error: 'bad-txns-inputs-missingorspent' } } : { body: { txid: TXID } };
  }]]);
  assert.deepEqual(await c.broadcast('0900aa'), { txid: TXID });
  assert.equal(f.log[0].method, 'POST');
  assert.equal(JSON.parse(f.log[0].body).raw_tx_hex, '0900aa');
  assert.equal(f.log[0].init.headers['content-type'], 'application/json');
  await assert.rejects(() => c.broadcast('ff00'), (e) => e.kind === 'http' && e.status === 400 && /missingorspent/.test(e.message));
  for (const bad of ['', 'xyz', '0x00', 'abc', 'aa'.repeat(100 * 1024 + 1)]) {
    await assert.rejects(() => c.broadcast(bad), (e) => e.kind === 'shape', JSON.stringify(bad.slice(0, 8)));
  }
  assert.equal(f.log.length, 2, 'malformed hex must never reach the network');
});

test('network failure and timeout map to GatewayError', async () => {
  const c = new GatewayClient('http://127.0.0.1:1', { fetchImpl: async () => { throw new TypeError('fetch failed'); } });
  await assert.rejects(() => c.health(), (e) => e.kind === 'network');
  const slow = new GatewayClient('http://127.0.0.1:1', {
    timeoutMs: 20,
    fetchImpl: (url, init) => new Promise((_, rej) => init.signal.addEventListener('abort', () => rej(Object.assign(new Error('a'), { name: 'AbortError' })))),
  });
  await assert.rejects(() => slow.health(), (e) => e.kind === 'timeout');
});

test('constructor refuses unsafe URLs', () => {
  assert.throws(() => new GatewayClient('http://example.com'), GatewayError);
});
