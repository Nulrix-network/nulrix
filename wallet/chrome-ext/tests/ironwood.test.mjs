import test from 'node:test';
import assert from 'node:assert/strict';
import { buildIronwoodRequest, prepareIronwoodSend, validateMemo, SendError } from '../send.js';

test('memo limit counts UTF-8 bytes and preserves unicode', () => {
  assert.equal(validateMemo('é'.repeat(256)), true);
  assert.equal(validateMemo('é'.repeat(257)), false);
  assert.equal(validateMemo('🙂'.repeat(128)), true);
  assert.equal(validateMemo('🙂'.repeat(129)), false);
});

test('Ironwood request carries exact mode, tip, memo and state fields', () => {
  const r = buildIronwoodRequest({ network: 'testnet0', index: 0, tipHeight: 42, destination: 'shielded1abc', amount: 123n, utxos: [], mode: 'private', memo: 'hello', stateJson: '{"x":1}' });
  assert.deepEqual(r, { network: 'testnet0', index: 0, tip_height: 42, destination: 'shielded1abc', amount_zat: 123, utxos: [], mode: 'private', memo: 'hello', state_json: '{"x":1}' });
  assert.throws(() => buildIronwoodRequest({ network: 'testnet0', tipHeight: 42, destination: 'x', amount: 1n, utxos: [], mode: 'private', memo: '🙂'.repeat(129) }), /512 UTF-8 bytes/);
});

test('Ironwood review uses current network/UTXOs, exact fee and rejects wrong destination kind', async () => {
  let feeRequest;
  const core = {
    addressKind: (addr) => addr.startsWith('shield') ? 'shielded' : 'p2pkh',
    validateAddress: () => true,
    estimateShieldedFee: (r) => { feeRequest = r; return { fee_zat: 17n, change_zat: 3n, max_zat: 90n }; },
  };
  const client = { health: async () => ({ network: 'testnet0', height: 8 }), utxos: async () => ({ tip_height: 8, utxos: [{ txid: 'coin' }] }) };
  const snapshot = await prepareIronwoodSend({ client, core, account: { address: 't-own', fvk_hex: 'ab'.repeat(32) }, network: 'testnet0', mode: 'shield', destination: 'shield-dest', amount: 50n, memo: 'ok' });
  assert.equal(snapshot.fee, 17n);
  assert.equal(snapshot.request.tip_height, 8);
  assert.equal(feeRequest.utxos[0].txid, 'coin');
  assert.equal(feeRequest.mode, 'shield');
  await assert.rejects(() => prepareIronwoodSend({ client, core, account: { fvk_hex: 'ab' }, network: 'testnet0', mode: 'shield', destination: 'transparent', amount: 1n }), SendError);
});
