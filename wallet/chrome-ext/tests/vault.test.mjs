import test from 'node:test';
import assert from 'node:assert/strict';
import { createVault, unlockVault, unlockVaultData, persistIronwoodData, hasVault, eraseVault, VAULT_KEY, KDF_ITERATIONS, VaultError, fromB64, checkPassword, toB64 } from '../vault.js';
import { memStorage } from './helpers.mjs';

const PHRASE = Array.from({ length: 24 }, (_, i) => `w${i}`).join(' ');

test('constants match the spec', () => {
  assert.equal(KDF_ITERATIONS, 600_000);
});

test('create → record layout → unlock round trip', async () => {
  const st = memStorage();
  assert.equal(await hasVault(st), false);
  await createVault('correct horse battery', PHRASE, st);
  assert.equal(await hasVault(st), true);
  const rec = st._m.get(VAULT_KEY);
  assert.equal(rec.kdf, 'PBKDF2-SHA256');
  assert.equal(rec.cipher, 'AES-256-GCM');
  assert.equal(rec.iter, 600_000);
  assert.equal(fromB64(rec.salt).length, 16);
  assert.equal(fromB64(rec.iv).length, 12);
  assert.ok(fromB64(rec.ct).length > 16 + 24 * 3);
  assert.ok(!JSON.stringify(rec).includes('w0 w1'), 'plaintext must not be stored');
  assert.equal(await unlockVault('correct horse battery', st), PHRASE);
});

test('wrong password rejected; salt/iv are random per vault', async () => {
  const a = memStorage(); const b = memStorage();
  await createVault('password-one-1', PHRASE, a);
  await createVault('password-one-1', PHRASE, b);
  const ra = a._m.get(VAULT_KEY); const rb = b._m.get(VAULT_KEY);
  assert.notEqual(ra.salt, rb.salt);
  assert.notEqual(ra.iv, rb.iv);
  assert.notEqual(ra.ct, rb.ct);
  await assert.rejects(() => unlockVault('wrong-password', a), (e) => e instanceof VaultError && e.code === 'bad-password');
});

test('tampering is detected (ciphertext, iteration count / AAD)', async () => {
  const st = memStorage();
  await createVault('password-one-1', PHRASE, st);
  const rec = st._m.get(VAULT_KEY);
  const ct = fromB64(rec.ct); ct[3] ^= 1;
  st._m.set(VAULT_KEY, { ...rec, ct: toB64(ct) });
  await assert.rejects(() => unlockVault('password-one-1', st), (e) => e.code === 'bad-password');
  // raising iterations changes the derived key + AAD -> must fail
  st._m.set(VAULT_KEY, { ...rec, iter: 600_001 });
  await assert.rejects(() => unlockVault('password-one-1', st), (e) => e.code === 'bad-password');
  // lowering iterations below policy is refused outright
  st._m.set(VAULT_KEY, { ...rec, iter: 1000 });
  await assert.rejects(() => unlockVault('password-one-1', st), (e) => e.code === 'corrupt');
});

test('refuses to overwrite an existing vault; erase removes it', async () => {
  const st = memStorage();
  await createVault('password-one-1', PHRASE, st);
  await assert.rejects(() => createVault('password-two-2', PHRASE, st), (e) => e.code === 'exists');
  await eraseVault(st);
  assert.equal(await hasVault(st), false);
  await assert.rejects(() => unlockVault('password-one-1', st), (e) => e.code === 'no-vault');
});

test('password policy', () => {
  assert.match(checkPassword('short'), /at least 10/);
  assert.match(checkPassword('longenough1', 'different11'), /do not match/);
  assert.equal(checkPassword('longenough1', 'longenough1'), null);
});

test('Ironwood FVK and scanner state persist only inside the encrypted vault', async () => {
  const st = memStorage();
  const fvk = 'ab'.repeat(32), state = '{"private":"scan-state"}';
  await createVault('password-one-1', PHRASE, st, { fvkHex: fvk });
  let opened = await unlockVaultData('password-one-1', st);
  assert.equal(opened.fvk_hex, fvk);
  await persistIronwoodData(opened.key, { fvk_hex: fvk, network: 'testnet0', state_json: state, height: 9, hash: 'cd'.repeat(32), root: 'ef'.repeat(32), size: 12, shielded_balance_zat: '1234', history: [{ txid: 'x', memo: 'hello' }] }, st);
  const record = st._m.get(VAULT_KEY);
  assert.ok(!JSON.stringify(record).includes('scan-state'));
  opened = await unlockVaultData('password-one-1', st);
  assert.equal(opened.ironwood.state_json, state);
  assert.equal(opened.ironwood.height, 9);
  assert.equal(opened.ironwood.history[0].memo, 'hello');
});
