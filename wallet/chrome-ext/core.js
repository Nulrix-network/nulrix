// Adapter around the wasm-bindgen module (./wasm/tensorcash_wallet_core.js, `--target web`).
// Exports of the module: default init(), generate_mnemonic, validate_mnemonic, derive_account,
// validate_address, estimate_fee, build_signed_v7_tx.  JSON-returning functions give strings.
//
// u64 parameters are BigInt at the WASM boundary. If the compiled signature turns out to use
// plain numbers for some argument (e.g. u32 tip_height), callWithNumericVariants() retries
// with the alternative encoding on TypeError — the only place that knows about this.
import { toBigInt } from './format.js';

let cached = null;

/** Load + initialise the real WASM module (once). */
export async function loadCore() {
  if (!cached) {
    cached = (async () => {
      const mod = await import('./wasm/tensorcash_wallet_core.js');
      await mod.default();
      return createCore(mod);
    })();
    cached.catch(() => { cached = null; });
  }
  return cached;
}

function parseJson(v, what) {
  if (typeof v === 'string') {
    try { return JSON.parse(v); } catch { throw new Error(`core: ${what} returned invalid JSON`); }
  }
  if (v && typeof v === 'object') return v;
  throw new Error(`core: ${what} returned nothing`);
}

function msg(e) {
  return typeof e === 'string' ? e : e?.message ?? String(e);
}

function callWithNumericVariants(fn, variants) {
  let first;
  for (let i = 0; i < variants.length; i++) {
    try {
      return fn(...variants[i]);
    } catch (e) {
      if (!(e instanceof TypeError) || i === variants.length - 1) throw first ?? e;
      first ??= e;
    }
  }
  return undefined;
}

function utxosJson(utxos) {
  return typeof utxos === 'string' ? utxos : JSON.stringify(utxos);
}

function requireZat(v, name) {
  const b = toBigInt(v);
  if (b < 0n || b > 0xffff_ffff_ffff_ffffn) throw new RangeError(`${name} out of range`);
  return b;
}

function requireHeight(h) {
  if (!Number.isInteger(h) || h < 0 || h > 0xffff_ffff) throw new RangeError('tip height out of range');
  return h;
}

export function createCore(mod) {
  return {
    /** entropy32: Uint8Array(32) from crypto.getRandomValues. Returns 24-word phrase. */
    generateMnemonic(entropy32) {
      if (!(entropy32 instanceof Uint8Array) || entropy32.length !== 32) throw new RangeError('entropy must be 32 bytes');
      try {
        return String(mod.generate_mnemonic(entropy32));
      } catch (e) { throw new Error(`core: ${msg(e)}`); }
    },
    validateMnemonic(phrase) {
      try { return mod.validate_mnemonic(phrase) === true; } catch { return false; }
    },
    deriveAccount(phrase, network, index = 0) {
      try {
        const o = parseJson(mod.derive_account(phrase, network, index), 'derive_account');
        if (typeof o.address !== 'string' || typeof o.tex_address !== 'string') throw new Error('bad shape');
        return { address: o.address, tex_address: o.tex_address, ...(typeof o.shielded_address === 'string' ? { shielded_address: o.shielded_address } : {}), ...(typeof o.fvk_hex === 'string' ? { fvk_hex: o.fvk_hex } : {}) };
      } catch (e) { throw new Error(`core: ${msg(e)}`); }
    },
    validateAddress(addr, network) {
      try { return mod.validate_address(addr, network) === true; } catch { return false; }
    },
    /** utxos: array from gateway; amountZat: BigInt. Throws Error with core message (e.g. insufficient funds). */
    estimateFee(utxos, toAddr, amountZat, tipHeight, network) {
      const amt = requireZat(amountZat, 'amount');
      const tip = requireHeight(tipHeight);
      let raw;
      try {
        raw = callWithNumericVariants(
          (a, t) => mod.estimate_fee(utxosJson(utxos), toAddr, a, t, network),
          [[amt, tip], [amt, BigInt(tip)], [Number(amt), tip]],
        );
      } catch (e) { throw new Error(msg(e)); }
      const o = parseJson(raw, 'estimate_fee');
      return {
        fee_zat: toBigInt(o.fee_zat),
        change_zat: toBigInt(o.change_zat),
        immature_zat: toBigInt(o.immature_zat),
        max_zat: toBigInt(o.max_zat),
      };
    },
    /** rngSeed32: fresh Uint8Array(32). Returns {txid_hex, raw_tx_hex, fee_zat, change_zat}. */
    buildSignedV7Tx(phrase, network, index, utxos, toAddr, amountZat, tipHeight, rngSeed32) {
      if (!(rngSeed32 instanceof Uint8Array) || rngSeed32.length !== 32) throw new RangeError('rng seed must be 32 bytes');
      const amt = requireZat(amountZat, 'amount');
      const tip = requireHeight(tipHeight);
      let raw;
      try {
        raw = callWithNumericVariants(
          (a, t) => mod.build_signed_v7_tx(phrase, network, index, utxosJson(utxos), toAddr, a, t, rngSeed32),
          [[amt, tip], [amt, BigInt(tip)], [Number(amt), tip]],
        );
      } catch (e) { throw new Error(msg(e)); }
      const o = parseJson(raw, 'build_signed_v7_tx');
      if (typeof o.txid_hex !== 'string' || typeof o.raw_tx_hex !== 'string') throw new Error('core: bad build result');
      return {
        txid_hex: o.txid_hex.toLowerCase(),
        raw_tx_hex: o.raw_tx_hex.toLowerCase(),
        fee_zat: toBigInt(o.fee_zat),
        change_zat: toBigInt(o.change_zat),
      };
    },
    addressKind(addr, network) {
      try {
        const kind = mod.address_kind(addr, network);
        if (!['p2pkh', 'tex', 'shielded'].includes(kind)) throw new Error('bad kind');
        return kind;
      } catch (e) { throw new Error(`core: ${msg(e)}`); }
    },
    /** Sign a Testnet-0 reward claim and return parsed receipt JSON. */
    signTestnetClaim(phrase, index, mainnetAddress, snapshotSha256) {
      try {
        return parseJson(mod.sign_testnet_claim(phrase, index, mainnetAddress, snapshotSha256), 'sign_testnet_claim');
      } catch (e) { throw new Error(`core: ${msg(e)}`); }
    },
    /** Verify a claim receipt offline and return parsed verifier result JSON. */
    verifyTestnetClaim(receiptJson) {
      try {
        return parseJson(mod.verify_testnet_claim(typeof receiptJson === 'string' ? receiptJson : JSON.stringify(receiptJson)), 'verify_testnet_claim');
      } catch (e) { throw new Error(`core: ${msg(e)}`); }
    },
    estimateShieldedFee(request) {
      const o = parseJson(mod.estimate_shielded_fee(JSON.stringify(request)), 'estimate_shielded_fee');
      return { fee_zat: toBigInt(o.fee_zat), change_zat: toBigInt(o.change_zat ?? 0), max_zat: toBigInt(o.max_zat ?? 0) };
    },
    buildIronwoodTransaction(phrase, request, rngSeed32) {
      if (!(rngSeed32 instanceof Uint8Array) || rngSeed32.length !== 32) throw new RangeError('rng seed must be 32 bytes');
      const o = parseJson(mod.build_ironwood_transaction(phrase, JSON.stringify(request), rngSeed32), 'build_ironwood_transaction');
      if (typeof o.txid_hex !== 'string' || typeof o.raw_tx_hex !== 'string') throw new Error('core: bad build result');
      return { txid_hex: o.txid_hex.toLowerCase(), raw_tx_hex: o.raw_tx_hex.toLowerCase(), fee_zat: toBigInt(o.fee_zat), change_zat: toBigInt(o.change_zat ?? 0) };
    },
    scanIronwoodBatch(stateJson, fvkHex, blocks) {
      const o = parseJson(mod.scan_ironwood_batch(stateJson, fvkHex, JSON.stringify(blocks)), 'scan_ironwood_batch');
      if (typeof o.reorg_detected !== 'boolean' || (!o.reorg_detected && typeof o.state_json !== 'string') || !Number.isInteger(o.synced_height) || !Array.isArray(o.history)) throw new Error('core: bad scanner result');
      return o;
    },
    warmupProver() {
      return typeof mod.warmup_prover === 'function' ? mod.warmup_prover() : Promise.resolve();
    },
  };
}

/** Fresh 32 random bytes from Web Crypto (never reused; caller must not cache). */
export function freshRandom32() {
  const b = new Uint8Array(32);
  crypto.getRandomValues(b);
  return b;
}
