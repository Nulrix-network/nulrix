import { CORE_NETWORKS, normalizeGatewayUrl } from './networks.js';
const SERVICE = chrome.runtime.getURL('background.js');
const workerUrl = new URL('./prover-worker.js', import.meta.url);
let worker;
let busy = null;
let warm;
let warmWait;
const report = (status) => chrome.runtime.sendMessage({ type: 'job-progress', ...status }).then((r) => {
  if (!r?.ok) throw new Error('Could not record proof status.');
});
function getWorker() {
  if (worker) return worker;
  worker = new Worker(workerUrl, { type: 'module' });
  worker.onmessage = ({ data: m }) => {
    if (m.type === 'warmup') {
      warmWait?.resolve({ ok: true, warmup_ms: m.warmup_ms });
      warmWait = null;
    }
    if (m.type === 'warmup-failed') {
      warmWait?.reject(new Error('Could not initialize Halo 2 prover.'));
      warmWait = null;
      warm = null;
    }
    if (m.type === 'progress' && m.id === busy?.id) {
      const { id, status, txid, fee_zat, prove_ms, error } = m;
      if (status === 'broadcasting') {
        report({ id, status, txid, fee_zat, prove_ms }).then(
          () => { if (busy?.id === id) { busy.broadcasting = true; worker?.postMessage({ type: 'recorded', id, ok: true }); } },
          () => worker?.postMessage({ type: 'recorded', id, ok: false }),
        );
      } else if (['sent', 'failed', 'unconfirmed'].includes(status)) {
        void report({ id, status, txid, fee_zat, prove_ms, error }).catch(() => {}).finally(() => {
          if (busy?.id === id) busy = null;
        });
      }
    }
  };
  worker.onerror = () => {
    warmWait?.reject(new Error('Halo 2 worker stopped.'));
    warmWait = null;
    warm = null;
    worker?.terminate();
    worker = null;
    if (busy) {
      const job = busy;
      void report({ id: job.id, status: job.broadcasting ? 'unconfirmed' : 'failed', error: 'The Halo 2 worker stopped.' }).catch(() => {}).finally(() => { if (busy?.id === job.id) busy = null; });
    }
  };
  return worker;
}
function warmup() {
  if (!warm) {
    warm = new Promise((resolve, reject) => {
      warmWait = { resolve, reject };
      getWorker().postMessage({ type: 'warmup' });
    });
    warm.catch(() => { warm = null; warmWait = null; });
  }
  return warm;
}
function validate(m) {
  const r = m.request;
  const url = normalizeGatewayUrl(m.url);
  if (!url.ok || !CORE_NETWORKS.includes(m.network) || !r || r.network !== m.network
      || !['shield', 'private', 'unshield'].includes(m.mode) || r.mode !== m.mode
      || !Number.isSafeInteger(r.tip_height) || r.tip_height < 1 || r.tip_height > 0xffffffff
      || !Number.isSafeInteger(r.amount_zat) || r.amount_zat < 1 || !Number.isSafeInteger(r.index) || r.index < 0 || r.index >= 2 ** 31
      || typeof m.phrase !== 'string' || m.phrase.length > 512
      || typeof r.destination !== 'string' || r.destination.length > 4096
      || typeof r.memo !== 'string' || new TextEncoder().encode(r.memo).length > 512
      || (r.utxos !== undefined && (!Array.isArray(r.utxos) || r.utxos.length > 8192))
      || (r.state_json !== undefined && (typeof r.state_json !== 'string' || r.state_json.length > 32 * 1024 * 1024))) throw new Error('Invalid Ironwood proving request.');
  return url.url;
}
async function enqueue(m) {
  const url = validate(m);
  if (busy) throw new Error('One proof is already in progress.');
  busy = { id: m.id, broadcasting: false };
  let recorded = false;
  try {
    await report({ id: m.id, status: 'proving' });
    recorded = true;
    getWorker().postMessage({ type: 'send', id: m.id, url, phrase: m.phrase, request: m.request });
    return { ok: true, job: { id: m.id, status: 'proving' } };
  } catch {
    if (recorded) await report({ id: m.id, status: 'failed', error: 'Could not start Halo 2 worker.' }).catch(() => {});
    busy = null;
    throw new Error('Could not start Halo 2 worker.');
  }
}
chrome.runtime.onMessage.addListener((m, sender, respond) => {
  // Chrome may omit the URL for an extension service worker. A document caller
  // has a URL; only the background worker may target the offscreen document.
  if (m?.target !== 'offscreen' || sender.id !== chrome.runtime.id || (sender.url && sender.url !== SERVICE) || sender.tab) return;
  const p = m.type === 'warmup' ? warmup() : m.type === 'ironwood-send' ? enqueue(m) : Promise.reject(new Error('Unknown prover request.'));
  p.then(respond, e => respond({ ok: false, error: String(e?.message ?? 'Prover unavailable.').slice(0, 180) }));
  return true;
});
