import { loadCore, freshRandom32 } from './core.js';
import { GatewayClient } from './api.js';
let cachedWarmup;
let active;
let ack;
async function warmup() {
  if (!cachedWarmup) {
    cachedWarmup = (async () => {
      const core = await loadCore();
      const start = performance.now();
      await core.warmupProver();
      return { core, warmup_ms: +(performance.now() - start).toFixed(2) };
    })();
    cachedWarmup.catch(() => { cachedWarmup = null; });
  }
  return cachedWarmup;
}
function progress(id, status, data = {}) { self.postMessage({ type: 'progress', id, status, ...data }); }
function waitRecorded(id) {
  return new Promise(resolve => {
    const timer = setTimeout(() => { ack = null; resolve(false); }, 8000);
    ack = { id, resolve: value => { clearTimeout(timer); ack = null; resolve(value); } };
  });
}
async function send(m) {
  const { id, request } = m;
  if (active) return; // offscreen also enforces this; do not queue spending secrets.
  active = id;
  let built;
  try {
    const client = new GatewayClient(m.url);
    const { core } = await warmup();
    if ((await client.health()).network !== request.network) throw new Error('Wrong gateway network');
    const seed = freshRandom32();
    const start = performance.now();
    try { built = core.buildIronwoodTransaction(m.phrase, request, seed); }
    finally { seed.fill(0); m.phrase = null; }
    const prove_ms = +(performance.now() - start).toFixed(2);
    // Confirm that the wallet's spend anchor still belongs to the same chain;
    // a new tip is fine, but a reorg of the scanned block is not.
    if (request.mode !== 'shield') {
      const checkpoint = JSON.parse(request.state_json);
      const tree = await client.ironwoodTreeState(checkpoint.synced_height);
      if (tree.height !== checkpoint.synced_height || tree.hash !== checkpoint.synced_hash) {
        progress(id, 'failed', { error: 'The spend checkpoint was reorganized. Rescan and try again.' });
        return;
      }
    }
    const proof = { txid: built.txid_hex, fee_zat: built.fee_zat.toString(), prove_ms };
    const confirmed = waitRecorded(id);
    progress(id, 'broadcasting', proof);
    if (!(await confirmed)) { progress(id, 'failed', { error: 'Broadcast was not started: could not record the job.' }); return; }
    try {
      const sent = await client.broadcast(built.raw_tx_hex);
      if (sent.txid !== built.txid_hex) {
        progress(id, 'unconfirmed', { ...proof, error: 'Gateway returned a different txid. Check the local txid before retrying.' });
      } else progress(id, 'sent', proof);
    } catch (e) {
      // A socket timeout or 5xx can follow successful submission to the node.
      const rejected = e?.kind === 'http' && [400, 409, 422, 429].includes(e.status);
      progress(id, rejected ? 'failed' : 'unconfirmed', {
        ...proof, error: rejected ? 'Gateway rejected the transaction. Refresh balances and check the txid.' : 'Broadcast not confirmed. Check the txid before retrying.',
      });
    }
  } catch {
    progress(id, 'failed', { error: 'Could not sign on the selected chain. Refresh balances and try again.' });
  } finally {
    m.phrase = null;
    if (built) built.raw_tx_hex = null;
    m.request = null;
    active = null;
  }
}
self.onmessage = ({ data: m }) => {
  if (m?.type === 'recorded' && m.id === ack?.id) ack.resolve(m.ok === true);
  if (m?.type === 'warmup') void warmup().then(r => self.postMessage({ type: 'warmup', warmup_ms: r.warmup_ms }), () => self.postMessage({ type: 'warmup-failed' }));
  if (m?.type === 'send') void send(m);
};
