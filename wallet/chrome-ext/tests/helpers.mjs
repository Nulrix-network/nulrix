// Shared test helpers: in-memory chrome.storage, mock wasm module, mock gateway fetch.
export function memStorage() {
  const m = new Map();
  return {
    get: async (k) => (m.has(k) ? structuredClone(m.get(k)) : undefined),
    set: async (k, v) => { m.set(k, structuredClone(v)); },
    remove: async (k) => { m.delete(k); },
    _m: m,
  };
}

const NET_PREFIX = { testnet0: ['tm', 'textest'], regtest: ['tm', 'textest'], mainnet: ['t1', 'tex1'] };

/** Fake wasm-bindgen module: same export names/signatures (u64 as BigInt, JSON strings out). */
export function mockWasm({ strictBigInt = true } = {}) {
  const calls = { build: [], estimate: [], claims: [], verifications: [] };
  const mod = {
    calls,
    default: async () => {},
    generate_mnemonic: (e) => {
      if (!(e instanceof Uint8Array) || e.length !== 32) throw 'bad entropy';
      return Array.from({ length: 24 }, (_, i) => `word${(e[i] % 10) + 1}`).join(' ');
    },
    validate_mnemonic: (p) => p.split(' ').length === 24,
    derive_account: (phrase, net, idx) => JSON.stringify({ address: `${NET_PREFIX[net][0]}Own${net}${idx}`, tex_address: `${NET_PREFIX[net][1]}1own${net}${idx}` }),
    validate_address: (a, net) => NET_PREFIX[net].some((p) => a.startsWith(p)) && a.length > 8,
    address_kind: (a, net) => {
      if (!NET_PREFIX[net].some((p) => a.startsWith(p)) || a.length <= 8) throw 'invalid address';
      return a.startsWith('u1') ? 'shielded' : a.startsWith('tex1') ? 'tex' : 'p2pkh';
    },
    sign_testnet_claim: (phrase, index, mainnetAddress, snapshotSha256) => {
      calls.claims.push({ phrase, index, mainnetAddress, snapshotSha256 });
      return JSON.stringify({ version: 1, testnet_address: 'tmOwnTestnet00', mainnet_address: mainnetAddress, snapshot_sha256: snapshotSha256, pubkey_hex: '11'.repeat(33), signature_hex: '22'.repeat(64) });
    },
    verify_testnet_claim: (json) => {
      calls.verifications.push(json);
      const r = JSON.parse(json);
      return JSON.stringify({ valid: true, mainnet_address_kind: 'p2pkh', testnet_address: r.testnet_address, mainnet_address: r.mainnet_address, snapshot_sha256: r.snapshot_sha256 });
    },
    estimate_fee: (utxosJson, to, amount, tip, net) => {
      if (strictBigInt && typeof amount !== 'bigint') throw new TypeError('Cannot convert to BigInt');
      calls.estimate.push({ to, amount, tip });
      amount = BigInt(amount);
      const utxos = JSON.parse(utxosJson);
      let spendable = 0n; let immature = 0n;
      for (const u of utxos) (u.spendable ? (spendable += BigInt(u.satoshis)) : (immature += BigInt(u.satoshis)));
      const fee = 10000n;
      const max = spendable > fee ? spendable - fee : 0n;
      if (amount + fee > spendable) throw 'insufficient funds';
      const change = spendable - amount - fee;
      return JSON.stringify({ fee_zat: Number(fee), change_zat: Number(change), immature_zat: Number(immature), max_zat: Number(max) });
    },
    build_signed_v7_tx: (phrase, net, idx, utxosJson, to, amount, tip, seed) => {
      if (strictBigInt && typeof amount !== 'bigint') throw new TypeError('Cannot convert to BigInt');
      calls.build.push({ phrase, net, idx, to, amount, tip, seed: Uint8Array.from(seed) });
      const est = JSON.parse(mod.estimate_fee(utxosJson, to, BigInt(amount), tip, net));
      return JSON.stringify({ txid_hex: 'ab'.repeat(32), raw_tx_hex: '0900' + 'cd'.repeat(10), fee_zat: est.fee_zat, change_zat: est.change_zat });
    },
  };
  return mod;
}

export const TXID = 'ab'.repeat(32);
export const mkUtxo = (sat, o = {}) => ({
  txid: 'ee'.repeat(32), vout: 0, satoshis: sat, height: 10, confirmations: 120, script_hex: '76a914' + '00'.repeat(20) + '88ac',
  is_coinbase: false, spendable: true, ...o,
});

/** Fake gateway: routes → handler functions. Records requests. */
export function mockFetch(routes) {
  const log = [];
  const fn = async (url, init = {}) => {
    const u = new URL(url);
    log.push({ method: init.method ?? 'GET', path: u.pathname + u.search, body: init.body, init });
    for (const [pattern, handler] of routes) {
      const m = (init.method ?? 'GET') + ' ' + u.pathname;
      if (typeof pattern === 'string' ? m === pattern : pattern.test(m)) {
        const r = await handler(u, init);
        const text = typeof r.body === 'string' ? r.body : JSON.stringify(r.body);
        return { ok: (r.status ?? 200) < 400, status: r.status ?? 200, headers: { get: () => null }, text: async () => text };
      }
    }
    return { ok: false, status: 404, headers: { get: () => null }, text: async () => '{"error":"not found"}' };
  };
  fn.log = log;
  return fn;
}
