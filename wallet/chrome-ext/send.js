// Send flow logic (UI-independent so it can be unit tested with mocks).
//   previewSend()  – live validation / ZIP-317 fee / MAX while the user types
//   prepareSend()  – on "Review": re-check gateway network, fetch fresh UTXOs, estimate; returns a snapshot
//   executeSend()  – on "Confirm": re-check network, sign with fresh rng seed, verify == reviewed, broadcast
import { parseAmount } from './format.js';
import { freshRandom32 } from './core.js';

export class SendError extends Error {
  constructor(code, message) {
    super(message);
    this.name = 'SendError';
    this.code = code; // 'network-mismatch' | 'invalid-address' | 'invalid-amount' | 'estimate' | 'changed' | 'build' | 'broadcast'
  }
}

export function addressKind(addr, core, network) {
  const a = String(addr ?? '').trim();
  if (core?.addressKind) {
    try { const kind = core.addressKind(a, network); return kind === 'p2pkh' ? 't' : kind; } catch { return 'invalid'; }
  }
  if (a.toLowerCase().startsWith('tex')) return 'tex';
  return 't';
}

export function validateMemo(memo) {
  return typeof memo === 'string' && new TextEncoder().encode(memo).length <= 512;
}

export function buildIronwoodRequest({ network, index = 0, tipHeight, destination, amount, utxos, mode, memo = '', stateJson = '' }) {
  if (!['shield', 'private', 'unshield'].includes(mode)) throw new SendError('invalid-mode', 'Invalid Ironwood transfer mode.');
  if (!Number.isSafeInteger(tipHeight) || tipHeight < 0 || !validateMemo(memo)) throw new SendError('invalid-memo', 'Memo must be at most 512 UTF-8 bytes.');
  if (typeof amount !== 'bigint' || amount <= 0n || amount > BigInt(Number.MAX_SAFE_INTEGER)) throw new SendError('invalid-amount', 'Amount is outside the supported exact JSON integer range.');
  if (typeof destination !== 'string' || destination.length > 256) throw new SendError('invalid-address', 'Invalid destination.');
  return { network, index, tip_height: tipHeight, destination, amount_zat: Number(amount), utxos, mode, memo, state_json: stateJson };
}

export async function executeIronwoodSend({ gateway, jobId, url, network, phrase, fvkHex, request }) {
  if (!gateway?.runtime?.sendMessage) throw new SendError('build', 'Background prover is unavailable.');
  const reply = await gateway.runtime.sendMessage({ type: 'ironwood-send', id: jobId, url, network, phrase, fvkHex, mode: request.mode, request });
  if (!reply?.ok) throw new SendError('broadcast', String(reply?.error ?? 'Ironwood transfer failed.'));
  return reply.job;
}

/** Zero-trust cleanup of text coming from a text box: only strip surrounding whitespace. */
export function cleanAddress(s) {
  return String(s ?? '').trim();
}

/**
 * Compute everything the Send form needs to show live.
 * utxosResp: {tip_height, utxos} or null (not loaded yet).
 */
export function previewSend({ core, utxosResp, network, ownAddress, toText, amountText, maxMode }) {
  const out = {
    toStatus: 'empty', // empty | invalid | t | tex
    amount: null, amountError: null,
    fee: null, change: null, max: null, immature: null,
    error: null,
  };
  const to = cleanAddress(toText);
  if (to) {
    out.toStatus = core.validateAddress(to, network) ? addressKind(to) : 'invalid';
  }
  if (!utxosResp) return out;
  const dest = out.toStatus === 't' || out.toStatus === 'tex' ? to : ownAddress;

  // MAX / immature info does not depend on the typed amount.
  try {
    const probe = core.estimateFee(utxosResp.utxos, dest, 1n, utxosResp.tip_height, network);
    out.max = probe.max_zat;
    out.immature = probe.immature_zat;
  } catch (e) {
    out.max = 0n;
    out.probeError = String(e.message ?? e).slice(0, 200);
  }

  let amount = null;
  if (maxMode) {
    amount = out.max && out.max > 0n ? out.max : null;
  } else if (amountText && amountText.trim() !== '') {
    amount = parseAmount(amountText);
    if (amount === null) out.amountError = 'Enter a valid amount (max 8 decimals).';
    else if (amount === 0n) { out.amountError = 'Amount must be greater than zero.'; amount = null; }
  }
  out.amount = amount;
  if (amount !== null) {
    try {
      const est = core.estimateFee(utxosResp.utxos, dest, amount, utxosResp.tip_height, network);
      out.fee = est.fee_zat;
      out.change = est.change_zat;
      out.max = est.max_zat;
      out.immature = est.immature_zat;
    } catch (e) {
      out.error = String(e.message ?? e).slice(0, 200);
    }
  }
  return out;
}

async function checkNetwork(client, expected) {
  const health = await client.health();
  if (health.network !== expected) {
    throw new SendError('network-mismatch', `Gateway is on ${health.network}, wallet is on ${expected}. Refusing to continue.`);
  }
  return health;
}

/** Build the immutable review snapshot. Nothing is signed or broadcast here. */
export async function prepareSend({ client, core, account, network, toText, amountText, maxMode }) {
  const to = cleanAddress(toText);
  if (!core.validateAddress(to, network)) throw new SendError('invalid-address', `Not a valid ${network} address.`);
  if (addressKind(to, core, network) === 'shielded') throw new SendError('invalid-address', 'Shielded destinations require the Ironwood send review flow.');
  const health = await checkNetwork(client, network);
  const utxosResp = await client.utxos(account.address);
  let amount;
  if (maxMode) {
    let probe;
    try { probe = core.estimateFee(utxosResp.utxos, to, 1n, utxosResp.tip_height, network); } catch (e) { throw new SendError('estimate', String(e.message ?? e).slice(0, 200)); }
    amount = probe.max_zat;
    if (amount <= 0n) throw new SendError('invalid-amount', 'No spendable funds.');
  } else {
    amount = parseAmount(amountText);
    if (amount === null || amount <= 0n) throw new SendError('invalid-amount', 'Enter a valid amount.');
  }
  let est;
  try { est = core.estimateFee(utxosResp.utxos, to, amount, utxosResp.tip_height, network); } catch (e) { throw new SendError('estimate', String(e.message ?? e).slice(0, 200)); }
  return Object.freeze({
    network,
    from: account.address,
    to,
    toKind: addressKind(to),
    amount,
    fee: est.fee_zat,
    change: est.change_zat,
    immature: est.immature_zat,
    total: amount + est.fee_zat,
    tipHeight: utxosResp.tip_height,
    healthHeight: health.height,
    utxos: utxosResp.utxos,
  });
}

/** Sign + broadcast exactly what was reviewed. Throws SendError('changed') if the core output differs. */
export async function executeSend({ client, core, phrase, accountIndex = 0, snapshot, rng = freshRandom32 }) {
  await checkNetwork(client, snapshot.network);
  const seed = rng();
  let built;
  try {
    built = core.buildSignedV7Tx(phrase, snapshot.network, accountIndex, snapshot.utxos, snapshot.to, snapshot.amount, snapshot.tipHeight, seed);
  } catch (e) {
    throw new SendError('build', String(e.message ?? e).slice(0, 200));
  } finally {
    seed.fill(0);
  }
  if (built.fee_zat !== snapshot.fee || built.change_zat !== snapshot.change) {
    throw new SendError('changed', 'Transaction differs from the reviewed one (fee/change). Nothing was sent — please review again.');
  }
  let sent;
  try { sent = await client.broadcast(built.raw_tx_hex); } catch (e) {
    throw new SendError('broadcast', String(e.message ?? e).slice(0, 300));
  }
  return {
    txid: built.txid_hex,
    gatewayTxid: sent.txid,
    txidMatches: sent.txid === built.txid_hex,
    fee: built.fee_zat,
    change: built.change_zat,
  };
}

export async function prepareIronwoodSend({ client, core, account, network, mode, destination, amount, memo = '', stateJson = '', shieldedBalance = 0n }) {
  if (!['shield', 'private', 'unshield'].includes(mode)) throw new SendError('invalid-mode', 'Choose a transfer mode.');
  if (!validateMemo(memo)) throw new SendError('invalid-memo', 'Memo must be at most 512 UTF-8 bytes.');
  if (!account?.fvk_hex) throw new SendError('build', 'This wallet core has no shielded viewing key.');
  const kind = addressKind(destination, core, network);
  const valid = core.validateAddress(destination, network);
  if (!valid || (mode === 'unshield' ? !['t', 'tex'].includes(kind) : kind !== 'shielded')) throw new SendError('invalid-address', 'Destination address does not match the selected transfer mode.');
  if ((mode === 'private' || mode === 'unshield') && !stateJson) throw new SendError('estimate', 'Scan shielded notes before sending.');
  const health = await checkNetwork(client, network);
  const utxosResp = mode === 'shield' ? await client.utxos(account.address) : { tip_height: health.height, utxos: [] };
  if (mode !== 'shield' && amount > shieldedBalance) throw new SendError('invalid-amount', 'Amount exceeds the shielded balance.');
  const request = buildIronwoodRequest({ network, index: 0, tipHeight: utxosResp.tip_height ?? health.height, destination, amount, utxos: utxosResp.utxos, mode, memo, stateJson });
  let est;
  try { est = core.estimateShieldedFee(request); }
  catch (e) { throw new SendError('estimate', String(e?.message ?? e).slice(0, 240)); }
  return Object.freeze({ network, mode, destination, destinationKind: kind, amount, fee: est.fee_zat, change: est.change_zat, tipHeight: request.tip_height, request, healthHeight: health.height });
}
