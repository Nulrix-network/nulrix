// Network presets and gateway URL validation.
export const CORE_NETWORKS = ['testnet0', 'regtest', 'mainnet'];

export const PRESETS = {
  testnet0: { id: 'testnet0', label: 'Testnet-0', core: 'testnet0', defaultUrl: 'https://testnet.nulrix.org' },
  regtest: { id: 'regtest', label: 'Local Regtest', core: 'regtest', defaultUrl: 'http://127.0.0.1:18680' },
  custom: { id: 'custom', label: 'Custom gateway URL', core: null, defaultUrl: '' },
};
export const PRESET_ORDER = ['testnet0', 'regtest', 'custom'];

export const NETWORK_LABEL = { testnet0: 'Testnet-0', regtest: 'Regtest', mainnet: 'Mainnet' };

export function tickerFor(coreNetwork) {
  return coreNetwork === 'mainnet' ? 'NLRX' : 'tNLRX';
}

const LOCAL_HOSTS = new Set(['127.0.0.1', 'localhost']);

/**
 * Validate + canonicalise a gateway base URL.
 * Allowed: http://127.0.0.1[:port] / http://localhost[:port] and any https://host[:port].
 * (This matches the extension's host_permissions; plain http to remote hosts is refused.)
 * Returns { ok: true, url } or { ok: false, error }.
 */
export function normalizeGatewayUrl(input) {
  const raw = String(input ?? '').trim();
  if (!raw) return { ok: false, error: 'Enter a gateway URL.' };
  let u;
  try { u = new URL(raw); } catch { return { ok: false, error: 'Not a valid URL.' }; }
  if (u.username || u.password) return { ok: false, error: 'URL must not contain credentials.' };
  if (u.search || u.hash) return { ok: false, error: 'URL must not contain a query or fragment.' };
  if (u.protocol === 'http:') {
    if (!LOCAL_HOSTS.has(u.hostname)) return { ok: false, error: 'Plain http:// is only allowed for 127.0.0.1 / localhost. Use https://.' };
  } else if (u.protocol !== 'https:') {
    return { ok: false, error: 'Only http://127.0.0.1, http://localhost or https:// URLs are allowed.' };
  }
  const path = u.pathname.replace(/\/+$/, '');
  return { ok: true, url: `${u.protocol}//${u.host}${path}` };
}

export const SETTINGS_KEY = 'tcw_settings';
export const IDLE_LOCK_MS = 15 * 60 * 1000;

export function defaultSettings() {
  return {
    v: 1,
    network: 'testnet0',
    urls: { testnet0: PRESETS.testnet0.defaultUrl, regtest: PRESETS.regtest.defaultUrl, custom: '' },
  };
}

/** Merge stored settings over defaults, dropping anything invalid. */
export function sanitizeSettings(stored) {
  const d = defaultSettings();
  if (!stored || typeof stored !== 'object') return d;
  if (PRESET_ORDER.includes(stored.network)) d.network = stored.network;
  for (const k of PRESET_ORDER) {
    const v = stored.urls?.[k];
    if (typeof v === 'string' && (v === '' || normalizeGatewayUrl(v).ok)) d.urls[k] = v === '' ? d.urls[k] : normalizeGatewayUrl(v).url;
  }
  return d;
}
