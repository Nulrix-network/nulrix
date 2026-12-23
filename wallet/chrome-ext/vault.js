// Encrypted vault in chrome.storage.local.
//   KDF   : PBKDF2-HMAC-SHA256, 600_000 iterations, random 16-byte salt
//   Cipher: AES-256-GCM, random 12-byte IV, header bound as AAD
// The mnemonic never leaves this module in plaintext except as the return value
// of unlockVault(); nothing here logs, and nothing here touches the network.

export const VAULT_KEY = 'tcw_vault';
export const KDF_ITERATIONS = 600_000;
export const SALT_BYTES = 16;
export const IV_BYTES = 12;
const MAX_ITERATIONS = 10_000_000;
const AAD_PREFIX = 'tensorcash-wallet-vault|v1|PBKDF2-SHA256|AES-256-GCM|';

export class VaultError extends Error {
  constructor(code, message) {
    super(message || code);
    this.name = 'VaultError';
    this.code = code; // 'no-vault' | 'bad-password' | 'corrupt' | 'exists' | 'bad-input'
  }
}

export function chromeStorage() {
  const area = globalThis.chrome?.storage?.local;
  if (!area) throw new VaultError('bad-input', 'chrome.storage.local unavailable');
  // promise-based API is available in MV3
  return {
    get: (k) => area.get(k).then((o) => o[k]),
    set: (k, v) => area.set({ [k]: v }),
    remove: (k) => area.remove(k),
  };
}

const enc = new TextEncoder();
const dec = new TextDecoder();

export function toB64(bytes) {
  let s = '';
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode(...u8.subarray(i, i + 0x8000));
  return btoa(s);
}

export function fromB64(b64) {
  if (typeof b64 !== 'string' || !/^[A-Za-z0-9+/]*={0,2}$/.test(b64)) throw new VaultError('corrupt', 'bad base64');
  const s = atob(b64);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

async function deriveKey(password, salt, iterations) {
  const base = await crypto.subtle.importKey('raw', enc.encode(password), 'PBKDF2', false, ['deriveKey']);
  return crypto.subtle.deriveKey(
    { name: 'PBKDF2', hash: 'SHA-256', salt, iterations },
    base,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt', 'decrypt'],
  );
}

const aad = (iterations) => enc.encode(`${AAD_PREFIX}${iterations}`);

export async function hasVault(storage = chromeStorage()) {
  const v = await storage.get(VAULT_KEY);
  return !!v && typeof v === 'object';
}

/** Encrypt `mnemonic` under `password` and persist. Refuses to overwrite an existing vault. */
export async function createVault(password, mnemonic, storage = chromeStorage(), { overwrite = false, fvkHex = '' } = {}) {
  if (typeof password !== 'string' || password.length === 0) throw new VaultError('bad-input', 'password required');
  if (typeof mnemonic !== 'string' || mnemonic.length === 0) throw new VaultError('bad-input', 'mnemonic required');
  if (!overwrite && (await hasVault(storage))) throw new VaultError('exists', 'a wallet already exists');
  const salt = crypto.getRandomValues(new Uint8Array(SALT_BYTES));
  const iv = crypto.getRandomValues(new Uint8Array(IV_BYTES));
  const key = await deriveKey(password, salt, KDF_ITERATIONS);
  const plaintext = enc.encode(JSON.stringify({ v: 1, mnemonic, fvk_hex: typeof fvkHex === 'string' ? fvkHex : '' }));
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad(KDF_ITERATIONS), tagLength: 128 }, key, plaintext),
  );
  plaintext.fill(0);
  const record = {
    v: 1,
    kdf: 'PBKDF2-SHA256',
    iter: KDF_ITERATIONS,
    cipher: 'AES-256-GCM',
    salt: toB64(salt),
    iv: toB64(iv),
    ct: toB64(ct),
  };
  await storage.set(VAULT_KEY, record);
  return true;
}

/** Decrypt and return the mnemonic. Throws VaultError('bad-password') on wrong password. */
export async function unlockVault(password, storage = chromeStorage()) {
  const rec = await storage.get(VAULT_KEY);
  if (!rec) throw new VaultError('no-vault', 'no wallet found');
  if (typeof password !== 'string') throw new VaultError('bad-input', 'password required');
  if (
    rec.v !== 1 || rec.kdf !== 'PBKDF2-SHA256' || rec.cipher !== 'AES-256-GCM' ||
    !Number.isInteger(rec.iter) || rec.iter < KDF_ITERATIONS || rec.iter > MAX_ITERATIONS
  ) {
    throw new VaultError('corrupt', 'unsupported vault format');
  }
  const salt = fromB64(rec.salt);
  const iv = fromB64(rec.iv);
  const ct = fromB64(rec.ct);
  if (salt.length !== SALT_BYTES || iv.length !== IV_BYTES || ct.length < 17) throw new VaultError('corrupt', 'bad vault fields');
  const key = await deriveKey(password, salt, rec.iter);
  let pt;
  try {
    pt = new Uint8Array(
      await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad(rec.iter), tagLength: 128 }, key, ct),
    );
  } catch {
    throw new VaultError('bad-password', 'wrong password');
  }
  try {
    const obj = JSON.parse(dec.decode(pt));
    if (obj?.v !== 1 || typeof obj.mnemonic !== 'string') throw new Error('shape');
    return obj.mnemonic;
  } catch {
    throw new VaultError('corrupt', 'vault payload unreadable');
  } finally {
    pt.fill(0);
  }
}

export async function unlockVaultData(password, storage = chromeStorage()) {
  const rec = await storage.get(VAULT_KEY);
  const salt = fromB64(rec.salt), iv = fromB64(rec.iv), ct = fromB64(rec.ct);
  const key = await deriveKey(password, salt, rec.iter);
  let pt;
  try { pt = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv, additionalData: aad(rec.iter), tagLength: 128 }, key, ct)); }
  catch { throw new VaultError('bad-password', 'wrong password'); }
  try {
    const data = JSON.parse(dec.decode(pt));
    if (data?.v !== 1 || typeof data.mnemonic !== 'string') throw new Error('shape');
    return { mnemonic: data.mnemonic, fvk_hex: typeof data.fvk_hex === 'string' ? data.fvk_hex : '', ironwood: data.ironwood ?? null, key };
  } catch {
    throw new VaultError('corrupt', 'vault payload unreadable');
  } finally { pt.fill(0); }
}

/** Update shielded scan state inside the existing authenticated vault, with a fresh AES-GCM IV. */
export async function persistIronwoodData(key, data, storage = chromeStorage()) {
  if (!(data && typeof data.fvk_hex === 'string' && /^[0-9a-f]+$/i.test(data.fvk_hex) && typeof data.state_json === 'string' && Number.isInteger(data.height) && data.height >= 0 && typeof data.network === 'string')) {
    throw new VaultError('bad-input', 'invalid Ironwood state');
  }
  const rec = await storage.get(VAULT_KEY);
  if (!rec || rec.v !== 1 || !Number.isInteger(rec.iter)) throw new VaultError('corrupt', 'unsupported vault format');
  const iv = crypto.getRandomValues(new Uint8Array(IV_BYTES));
  const oldPt = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: fromB64(rec.iv), additionalData: aad(rec.iter), tagLength: 128 }, key, fromB64(rec.ct)));
  let obj;
  try { obj = JSON.parse(dec.decode(oldPt)); } finally { oldPt.fill(0); }
  if (obj?.v !== 1 || typeof obj.mnemonic !== 'string') throw new VaultError('corrupt', 'vault payload unreadable');
  obj.fvk_hex = data.fvk_hex;
  obj.ironwood = { network: data.network, state_json: data.state_json, height: data.height, hash: data.hash ?? '', root: data.root ?? '', size: Number(data.size ?? 0), shielded_balance_zat: String(data.shielded_balance_zat ?? '0'), history: Array.isArray(data.history) ? data.history.slice(-200) : [] };
  const pt = enc.encode(JSON.stringify(obj));
  try {
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad(rec.iter), tagLength: 128 }, key, pt));
    await storage.set(VAULT_KEY, { ...rec, iv: toB64(iv), ct: toB64(ct) });
  } finally { pt.fill(0); }
}

export async function saveVaultFvk(password, fvkHex, storage = chromeStorage()) {
  if (typeof fvkHex !== 'string' || !/^[0-9a-f]+$/i.test(fvkHex)) throw new VaultError('bad-input', 'invalid FVK');
  const data = await unlockVaultData(password, storage);
  const rec = await storage.get(VAULT_KEY);
  const salt = fromB64(rec.salt), iv = crypto.getRandomValues(new Uint8Array(IV_BYTES));
  const key = await deriveKey(password, salt, rec.iter);
  const plaintext = enc.encode(JSON.stringify({ v: 1, mnemonic: data.mnemonic, fvk_hex: fvkHex }));
  try {
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad(rec.iter), tagLength: 128 }, key, plaintext));
    await storage.set(VAULT_KEY, { ...rec, iv: toB64(iv), ct: toB64(ct) });
  } finally { plaintext.fill(0); }
}

export async function eraseVault(storage = chromeStorage()) {
  await storage.remove(VAULT_KEY);
}

// ---- password policy -------------------------------------------------------
export const MIN_PASSWORD_LENGTH = 10;
export function checkPassword(pw, confirm) {
  if (typeof pw !== 'string' || pw.length < MIN_PASSWORD_LENGTH) return `Password must be at least ${MIN_PASSWORD_LENGTH} characters.`;
  if (confirm !== undefined && pw !== confirm) return 'Passwords do not match.';
  return null;
}
