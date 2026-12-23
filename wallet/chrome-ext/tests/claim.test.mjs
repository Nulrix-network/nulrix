import test from 'node:test';
import assert from 'node:assert/strict';
import { createCore } from '../core.js';
import { mockWasm } from './helpers.mjs';

test('claim adapter uses four-argument WASM signing API and parses receipt', () => {
  const wasm = mockWasm();
  const core = createCore(wasm);
  const receipt = core.signTestnetClaim('public inert phrase', 3, 't1MainnetAddress', 'a'.repeat(64));
  assert.equal(receipt.mainnet_address, 't1MainnetAddress');
  assert.deepEqual(wasm.calls.claims[0], {
    phrase: 'public inert phrase', index: 3, mainnetAddress: 't1MainnetAddress', snapshotSha256: 'a'.repeat(64),
  });
  const checked = core.verifyTestnetClaim(JSON.stringify(receipt));
  assert.equal(checked.valid, true);
  assert.equal(wasm.calls.verifications.length, 1);
});

test('claim adapter rejects malformed JSON responses', () => {
  const wasm = mockWasm();
  wasm.sign_testnet_claim = () => '{';
  assert.throws(() => createCore(wasm).signTestnetClaim('x', 0, 't1Example', 'a'.repeat(64)), /invalid JSON/);
});
