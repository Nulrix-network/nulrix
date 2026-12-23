const OFFSCREEN = 'offscreen.html';
const OFFSCREEN_URL = chrome.runtime.getURL(OFFSCREEN);
const POPUP_URL = chrome.runtime.getURL('popup.html');
const ID = /^(?:[0-9a-f]{32}|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})$/i;
const HASH = /^[0-9a-f]{64}$/;
const VALID_STATUS = new Set(['proving', 'broadcasting', 'sent', 'failed', 'unconfirmed']);
const TRANSITIONS = { proving: ['broadcasting', 'failed'], broadcasting: ['sent', 'failed', 'unconfirmed'] };
const key = (id) => `tcw_job_${id}`;
let creating;
let admitting = false;

async function ensureOffscreen() {
  const contexts = await chrome.runtime.getContexts({ contextTypes: ['OFFSCREEN_DOCUMENT'], documentUrls: [OFFSCREEN_URL] });
  if (contexts.length) return;
  if (!creating) creating = chrome.offscreen.createDocument({
    url: OFFSCREEN, reasons: ['WORKERS'], justification: 'Keep the local WASM prover and signed transaction broadcast alive after the popup closes.',
  }).finally(() => { creating = null; });
  await creating;
}
async function readJob(id) { return (await chrome.storage.local.get(key(id)))[key(id)] ?? null; }
async function progress({ id, status, txid, fee_zat, prove_ms, error }) {
  if (!ID.test(id) || !VALID_STATUS.has(status)) throw new Error('Invalid proof status.');
  const prior = await readJob(id);
  if (prior && !TRANSITIONS[prior.status]?.includes(status)) throw new Error('Invalid proof status transition.');
  if (!prior && status !== 'proving') throw new Error('Proof job not registered.');
  const job = { ...prior, id, status, updated: Date.now() };
  if (typeof txid === 'string' && HASH.test(txid)) job.txid = txid;
  if (typeof fee_zat === 'string' && /^\d{1,16}$/.test(fee_zat)) job.fee_zat = fee_zat;
  if (Number.isFinite(prove_ms) && prove_ms >= 0) job.prove_ms = prove_ms;
  if (typeof error === 'string') job.error = error.slice(0, 180);
  await chrome.storage.local.set({ [key(id)]: job });
  return { ok: true };
}
async function send(m) {
  if (!ID.test(m.id)) throw new Error('Invalid proof job ID.');
  if (admitting) throw new Error('Another request is being admitted.');
  admitting = true;
  try {
    const existing = await readJob(m.id);
    if (existing) return { ok: true, job: existing, duplicate: true };
    await ensureOffscreen();
    // Only bounded, non-secret receipts are retained. Never evict a pending job.
    const entries = await chrome.storage.local.get(null);
    const jobKeys = Object.keys(entries).filter(k => k.startsWith('tcw_job_') && typeof entries[k]?.updated === 'number');
    const old = jobKeys.filter(k => !['proving', 'broadcasting'].includes(entries[k].status)).sort((a,b) => entries[b].updated - entries[a].updated).slice(39);
    if (old.length) await chrome.storage.local.remove(old);
    return await chrome.runtime.sendMessage({ ...m, target: 'offscreen' });
  } finally { admitting = false; }
}
chrome.runtime.onMessage.addListener((m, sender, respond) => {
  if (!m || m.target === 'offscreen' || sender.id !== chrome.runtime.id) return;
  let work;
  if (sender.url === OFFSCREEN_URL && m.type === 'job-progress') work = progress(m);
  if (sender.url === POPUP_URL) {
    if (m.type === 'ironwood-send') work = send(m);
    if (m.type === 'warmup') work = ensureOffscreen().then(() => chrome.runtime.sendMessage({ type: 'warmup', target: 'offscreen' }));
    if (m.type === 'job-status' && ID.test(m.id)) work = readJob(m.id).then(job => ({ ok: true, job }));
  }
  if (!work) return;
  work.then(respond, e => respond({ ok: false, error: String(e?.message ?? 'Proof job failed.').slice(0, 180) }));
  return true;
});
