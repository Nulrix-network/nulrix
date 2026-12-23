// Amount formatting/parsing helpers. All money is BigInt zatoshi (1 TNC = 1e8 zat).
export const ZAT_PER_COIN = 100_000_000n;
export const DECIMALS = 8;

export function toBigInt(v) {
  if (typeof v === 'bigint') return v;
  if (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0) return BigInt(v);
  if (typeof v === 'string' && /^\d{1,19}$/.test(v)) return BigInt(v);
  throw new TypeError('invalid zat amount');
}

/** 123456789n -> "1.23456789"; trims trailing zeros but keeps at least `minDecimals`. */
export function formatZat(zat, minDecimals = 2) {
  const z = toBigInt(zat);
  const whole = z / ZAT_PER_COIN;
  let frac = (z % ZAT_PER_COIN).toString().padStart(DECIMALS, '0');
  let end = frac.length;
  while (end > minDecimals && frac[end - 1] === '0') end--;
  frac = frac.slice(0, end);
  const w = whole.toString().replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return frac ? `${w}.${frac}` : w;
}

/** Strict decimal parse. Returns BigInt zat or null if invalid (empty, >8 decimals, negative, junk). */
export function parseAmount(text) {
  if (typeof text !== 'string') return null;
  const t = text.trim().replace(/,/g, '');
  const m = /^(\d{1,10})(?:\.(\d{0,8}))?$/.exec(t);
  if (!m) return null;
  const whole = BigInt(m[1]);
  const frac = BigInt((m[2] ?? '').padEnd(DECIMALS, '0') || '0');
  return whole * ZAT_PER_COIN + frac;
}

export function shortId(id, head = 8, tail = 8) {
  if (typeof id !== 'string' || id.length <= head + tail + 1) return id;
  return `${id.slice(0, head)}…${id.slice(-tail)}`;
}

export function shortAddress(a, head = 10, tail = 8) {
  return shortId(a, head, tail);
}

/** Normalise user-typed mnemonic: lowercase, single spaces. */
export function normalizeMnemonic(text) {
  return String(text ?? '').normalize('NFKD').toLowerCase().trim().split(/\s+/).filter(Boolean).join(' ');
}

export function wordCount(phrase) {
  return phrase ? phrase.split(' ').length : 0;
}
