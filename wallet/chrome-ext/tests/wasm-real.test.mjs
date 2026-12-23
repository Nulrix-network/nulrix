// Runs the real compiled WASM core through the same adapter the popup uses.
// Skipped automatically if ../wasm/ has not been built yet.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { createCore } from '../core.js';
import { previewSend } from '../send.js';

const wasmPath = new URL('../wasm/tensorcash_wallet_core_bg.wasm', import.meta.url);
const present = existsSync(wasmPath);
const skip = present ? false : 'wasm/ not built';

const B58 = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
function b58check(addr) {
  let n = 0n;
  for (const ch of addr) n = n * 58n + BigInt(B58.indexOf(ch));
  let hex = n.toString(16); if (hex.length % 2) hex = '0' + hex;
  const raw = Buffer.from(hex, 'hex');
  const body = raw.subarray(0, raw.length - 4);
  const sum = createHash('sha256').update(createHash('sha256').update(body).digest()).digest().subarray(0, 4);
  assert.deepEqual(Buffer.from(raw.subarray(raw.length - 4)), Buffer.from(sum), 'base58check');
  return body; // 2-byte version + 20-byte hash
}

async function loadReal() {
  const mod = await import('../wasm/tensorcash_wallet_core.js');
  await mod.default({ module_or_path: readFileSync(wasmPath) });
  return createCore(mod);
}

test('real wasm: mnemonic → account → fee → signed V7 tx through the popup adapter', { skip }, async () => {
  const core = await loadReal();
  const entropy = crypto.getRandomValues(new Uint8Array(32));
  const phrase = core.generateMnemonic(entropy);
  assert.equal(phrase.split(' ').length, 24);
  assert.equal(core.validateMnemonic(phrase), true);
  assert.equal(core.validateMnemonic(phrase.replace(/^\w+/, 'zzzz')), false);

  for (const [net, tPrefix, texPrefix] of [['testnet0', 'tm', 'textest'], ['regtest', 'tm', 'textest'], ['mainnet', 't1', 'tex1']]) {
    const a = core.deriveAccount(phrase, net, 0);
    assert.ok(a.address.startsWith(tPrefix), `${net} ${a.address}`);
    assert.ok(a.tex_address.startsWith(texPrefix), `${net} ${a.tex_address}`);
    assert.equal(core.validateAddress(a.address, net), true);
    assert.equal(core.validateAddress(a.tex_address, net), true);
  }
  const acct = core.deriveAccount(phrase, 'testnet0', 0);
  const other = core.deriveAccount(core.generateMnemonic(crypto.getRandomValues(new Uint8Array(32))), 'testnet0', 0);
  assert.equal(core.validateAddress(acct.address, 'mainnet'), false, 'foreign network refused');
  assert.equal(core.validateAddress('garbage', 'testnet0'), false);

  const body = b58check(acct.address);
  const script_hex = '76a914' + Buffer.from(body.subarray(2)).toString('hex') + '88ac';
  const mk = (sat, extra = {}) => ({ txid: 'ee'.repeat(32), vout: 0, satoshis: sat, height: 81, confirmations: 120, script_hex, is_coinbase: false, spendable: true, ...extra });
  const utxos = [mk(500_000_000), mk(100_000_000, { vout: 1, is_coinbase: true, spendable: false, height: 196, confirmations: 5 })];

  const est = core.estimateFee(utxos, other.address, 100_000_000n, 200, 'testnet0');
  assert.equal(typeof est.fee_zat, 'bigint');
  assert.ok(est.fee_zat >= 1000n);
  assert.equal(est.immature_zat, 100_000_000n);
  assert.equal(est.max_zat, 500_000_000n - core.estimateFee(utxos, other.address, 500_000_000n - est.fee_zat, 200, 'testnet0').fee_zat);

  const p = previewSend({ core, utxosResp: { tip_height: 200, utxos }, network: 'testnet0', ownAddress: acct.address, toText: other.address, amountText: '1', maxMode: false });
  assert.equal(p.fee, est.fee_zat); assert.equal(p.toStatus, 't');
  const pTex = previewSend({ core, utxosResp: { tip_height: 200, utxos }, network: 'testnet0', ownAddress: acct.address, toText: other.tex_address, amountText: '1', maxMode: true });
  assert.equal(pTex.toStatus, 'tex'); assert.equal(pTex.amount, pTex.max);

  const seed = crypto.getRandomValues(new Uint8Array(32));
  for (const to of [other.address, other.tex_address]) {
    const tx = core.buildSignedV7Tx(phrase, 'testnet0', 0, utxos, to, 100_000_000n, 200, seed);
    assert.match(tx.txid_hex, /^[0-9a-f]{64}$/);
    assert.match(tx.raw_tx_hex, /^([0-9a-f]{2})+$/);
    assert.equal(tx.fee_zat, est.fee_zat);
    assert.equal(tx.change_zat, est.change_zat);
    // V7 header: version 7 with overwintered bit, little endian
    assert.equal(tx.raw_tx_hex.slice(0, 8), '07000080');
    // NU8 branch id 0x42e13092 little endian
    assert.equal(tx.raw_tx_hex.slice(16, 24), '9230e142');
  }
  assert.throws(() => core.estimateFee(utxos, other.address, 9_000_000_000n, 200, 'testnet0'));
  assert.throws(() => core.buildSignedV7Tx(phrase, 'testnet0', 0, utxos, other.address, 100_000_000n, 200, new Uint8Array(5)), RangeError);
});
