// Thin, strict client for tensorcash-wallet-api (the HTTP gateway).
// Endpoints (and only these):
//   GET  /v1/health
//   GET  /v1/address/{addr}/balance
//   GET  /v1/address/{addr}/utxos
//   GET  /v1/address/{addr}/txs?limit=N
//   POST /v1/tx/broadcast   {"raw_tx_hex": "..."}
import { CORE_NETWORKS, normalizeGatewayUrl } from './networks.js';
import { toBigInt } from './format.js';

export class GatewayError extends Error {
  constructor(kind, message, status) {
    super(message);
    this.name = 'GatewayError';
    this.kind = kind; // 'url' | 'network' | 'timeout' | 'http' | 'shape'
    this.status = status ?? null;
  }
}

const MAX_RESPONSE_BYTES = 2 * 1024 * 1024;
const MAX_RAW_TX_HEX = 100 * 1024 * 2; // gateway limit: 100 KiB of tx bytes
const HEX64 = /^[0-9a-fA-F]{64}$/;

function isUint(n, max = Number.MAX_SAFE_INTEGER) {
  return Number.isSafeInteger(n) && n >= 0 && n <= max;
}

export class GatewayClient {
  constructor(baseUrl, { fetchImpl, timeoutMs = 10_000 } = {}) {
    const n = normalizeGatewayUrl(baseUrl);
    if (!n.ok) throw new GatewayError('url', n.error);
    this.base = n.url;
    this.timeoutMs = timeoutMs;
    this.fetch = fetchImpl ?? ((...a) => globalThis.fetch(...a));
  }

  async #request(path, init = {}) {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), this.timeoutMs);
    let res;
    try {
      res = await this.fetch(this.base + path, {
        ...init,
        signal: ctl.signal,
        cache: 'no-store',
        credentials: 'omit',
        redirect: 'error',
        referrerPolicy: 'no-referrer',
      });
    } catch (e) {
      clearTimeout(timer);
      if (e?.name === 'AbortError') throw new GatewayError('timeout', 'Gateway timed out.');
      throw new GatewayError('network', 'Cannot reach gateway.');
    }
    try {
      const len = Number(res.headers?.get?.('content-length') ?? 0);
      if (len > MAX_RESPONSE_BYTES) throw new GatewayError('shape', 'Gateway response too large.');
      const text = await res.text();
      if (text.length > MAX_RESPONSE_BYTES) throw new GatewayError('shape', 'Gateway response too large.');
      let body = null;
      try { body = text ? JSON.parse(text) : null; } catch { /* handled below */ }
      if (!res.ok) {
        const msg = typeof body?.error === 'string' ? body.error : typeof body?.message === 'string' ? body.message : `HTTP ${res.status}`;
        throw new GatewayError('http', String(msg).slice(0, 300), res.status);
      }
      if (body === null || typeof body !== 'object') throw new GatewayError('shape', 'Gateway returned invalid JSON.');
      return body;
    } catch (e) {
      if (e instanceof GatewayError) throw e;
      if (e?.name === 'AbortError') throw new GatewayError('timeout', 'Gateway timed out.');
      throw new GatewayError('network', 'Gateway read failed.');
    } finally {
      clearTimeout(timer);
    }
  }

  async health() {
    const b = await this.#request('/v1/health');
    const network = typeof b.network === 'string' ? b.network.toLowerCase() : '';
    if (!CORE_NETWORKS.includes(network)) throw new GatewayError('shape', `Gateway reports unknown network "${String(b.network).slice(0, 24)}".`);
    if (!isUint(b.height, 0xffffffff)) throw new GatewayError('shape', 'Gateway health: bad height.');
    return {
      network,
      height: b.height,
      best_block_hash: typeof b.best_block_hash === 'string' ? b.best_block_hash : '',
      version: typeof b.version === 'string' ? b.version.slice(0, 64) : '',
    };
  }

  async balance(addr) {
    const b = await this.#request(`/v1/address/${encodeURIComponent(addr)}/balance`);
    try {
      return {
        balance_zat: toBigInt(b.balance_zat),
        spendable_zat: toBigInt(b.spendable_zat),
        immature_zat: toBigInt(b.immature_zat),
        tip_height: isUint(b.tip_height, 0xffffffff) ? b.tip_height : null,
      };
    } catch {
      throw new GatewayError('shape', 'Gateway balance: bad fields.');
    }
  }

  async utxos(addr) {
    const b = await this.#request(`/v1/address/${encodeURIComponent(addr)}/utxos`);
    if (!isUint(b.tip_height, 0xffffffff) || !Array.isArray(b.utxos)) throw new GatewayError('shape', 'Gateway utxos: bad shape.');
    if (b.utxos.length > 5000) throw new GatewayError('shape', 'Gateway utxos: too many.');
    const utxos = b.utxos.map((u) => {
      if (
        !u || typeof u.txid !== 'string' || !HEX64.test(u.txid) || !isUint(u.vout, 0xffffffff) ||
        !isUint(u.satoshis) || typeof u.script_hex !== 'string' || !/^([0-9a-fA-F]{2})*$/.test(u.script_hex) ||
        typeof u.is_coinbase !== 'boolean' || !isUint(u.confirmations, 0xffffffff)
      ) throw new GatewayError('shape', 'Gateway utxos: bad entry.');
      return {
        txid: u.txid.toLowerCase(),
        vout: u.vout,
        satoshis: u.satoshis,
        height: isUint(u.height, 0xffffffff) ? u.height : 0, // core expects a u32
        confirmations: u.confirmations,
        script_hex: u.script_hex.toLowerCase(),
        is_coinbase: u.is_coinbase,
        spendable: u.spendable === true,
      };
    });
    return { tip_height: b.tip_height, utxos };
  }

  async txs(addr, limit = 25) {
    const n = Math.max(1, Math.min(100, Math.trunc(limit) || 25));
    const b = await this.#request(`/v1/address/${encodeURIComponent(addr)}/txs?limit=${n}`);
    return normalizeTxs(b);
  }

  async ironwoodBlocks(from, limit = 32) {
    if (!Number.isSafeInteger(from) || from < 1 || from > 0xffffffff || !Number.isSafeInteger(limit) || limit < 1 || limit > 200) throw new GatewayError('shape', 'Invalid scan range.');
    const b = await this.#request(`/v1/ironwood/blocks?from=${from}&limit=${limit}`);
    if (!Array.isArray(b.blocks) || b.blocks.length > limit) throw new GatewayError('shape', 'Gateway blocks: bad shape.');
    return b;
  }

  async ironwoodTreeState(height) {
    if (!Number.isSafeInteger(height) || height < 0 || height > 0xffffffff) throw new GatewayError('shape', 'Invalid tree height.');
    const b = await this.#request(`/v1/ironwood/treestate/${height}`);
    if (!isUint(b.height, 0xffffffff) || typeof b.hash !== 'string' || !/^[0-9a-f]{64}$/i.test(b.hash) || typeof b.ironwood_root_hex !== 'string' || !HEX64.test(b.ironwood_root_hex) || !isUint(b.ironwood_size, 0xffffffff)) throw new GatewayError('shape', 'Gateway tree state: bad shape.');
    return b;
  }

  async broadcast(rawTxHex) {
    if (typeof rawTxHex !== 'string' || !/^([0-9a-fA-F]{2})+$/.test(rawTxHex) || rawTxHex.length > MAX_RAW_TX_HEX) {
      throw new GatewayError('shape', 'Refusing to broadcast malformed transaction hex.');
    }
    const b = await this.#request('/v1/tx/broadcast', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ raw_tx_hex: rawTxHex }),
    });
    if (typeof b.txid !== 'string' || !HEX64.test(b.txid)) throw new GatewayError('shape', 'Gateway broadcast: bad txid.');
    return { txid: b.txid.toLowerCase() };
  }
}

/**
 * Tolerant normaliser for the txs endpoint. Accepts {txs|transactions|items:[…]} or a bare array;
 * each item may carry txid, height, direction ('in'|'out'|'self'|'received'|'sent'),
 * amount_zat / satoshis / amount, confirmations.
 */
export function normalizeTxs(body) {
  const arr = Array.isArray(body) ? body : body?.txs ?? body?.transactions ?? body?.items ?? [];
  const tip = isUint(body?.tip_height) ? body.tip_height : null;
  if (!Array.isArray(arr)) throw new GatewayError('shape', 'Gateway txs: bad shape.');
  const out = [];
  for (const item of arr.slice(0, 100)) {
    const o = typeof item === 'string' ? { txid: item } : item;
    if (!o || typeof o.txid !== 'string' || !HEX64.test(o.txid)) continue;
    const height = isUint(o.height) ? o.height : null;
    let confirmations = isUint(o.confirmations) ? o.confirmations : null;
    if (confirmations === null && height !== null && tip !== null) confirmations = Math.max(0, tip - height + 1);
    if (confirmations === null && height === null) confirmations = 0;
    let direction = typeof o.direction === 'string' ? o.direction.toLowerCase() : '';
    if (direction === 'received' || direction === 'incoming') direction = 'in';
    if (direction === 'sent' || direction === 'outgoing') direction = 'out';
    if (!['in', 'out', 'self'].includes(direction)) direction = '';
    let amount = null;
    for (const k of ['amount_zat', 'satoshis', 'amount']) {
      if (o[k] !== undefined && o[k] !== null) {
        const raw = typeof o[k] === 'number' ? Math.abs(o[k]) : o[k];
        try { amount = toBigInt(typeof raw === 'string' ? raw.replace(/^-/, '') : raw); } catch { amount = null; }
        if (amount !== null && direction === '' && typeof o[k] === 'number') direction = o[k] < 0 ? 'out' : 'in';
        break;
      }
    }
    out.push({ txid: o.txid.toLowerCase(), height, confirmations, direction, amount_zat: amount });
  }
  return out;
}
