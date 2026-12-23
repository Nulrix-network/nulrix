// Nulrix Wallet — popup UI controller (pure ES modules, no dependencies).
// Security notes:
//  * the mnemonic exists in memory only while unlocked (popup lifetime) and is wiped on lock;
//  * nothing secret is ever logged or sent over the network (only addresses / signed raw tx);
//  * every send is reviewed explicitly before it is signed, and the gateway network is
//    re-verified (GET /v1/health) on review and again right before signing.
import { h, clear, toast, copyText } from './ui.js';
import { loadCore, freshRandom32 } from './core.js';
import {
  chromeStorage, hasVault, createVault, unlockVault, unlockVaultData, persistIronwoodData, eraseVault, checkPassword, VaultError,
} from './vault.js';
import { GatewayClient, GatewayError } from './api.js';
import {
  PRESETS, PRESET_ORDER, NETWORK_LABEL, tickerFor, normalizeGatewayUrl, SETTINGS_KEY, IDLE_LOCK_MS,
  sanitizeSettings, defaultSettings,
} from './networks.js';
import { formatZat, normalizeMnemonic, wordCount, shortId, parseAmount } from './format.js';
import { encodeQR, drawQR } from './qr.js';
import { previewSend, prepareSend, prepareIronwoodSend, buildIronwoodRequest, executeSend, SendError, validateMemo, addressKind } from './send.js';

const VERSION = '0.2.2';
const POLL_MS = 20_000;
const REVEAL_MS = 60_000;
const ACCOUNT_INDEX = 0;

const root = document.getElementById('app');
const storage = chromeStorage();

const S = {
  core: null,
  settings: defaultSettings(),
  hasVault: false,
  route: 'loading', // loading | welcome | create | import | lock | main | fatal
  tab: 'home', // home | send | activity | shielded | settings
  session: null, // { phrase } while unlocked
  accounts: {}, // network -> { address, tex_address }
  epoch: 0, // bumped when network/url/lock changes so stale responses are dropped
  conn: 'connecting', // connecting | ok | offline | mismatch | unconfigured
  connMsg: '',
  health: null,
  balance: null,
  shieldedBalance: 0n,
  scanHeight: 0,
  shieldState: '',
  shieldCheckpoint: null,
  receiveKind: 'mining',
  txs: null,
  txsError: null,
  utxosResp: null,
  send: null,
  lastActivity: Date.now(),
  draftPhrase: null,
  lockMessage: null,
  refs: {},
  modal: null,
  pollTimer: null,
  refreshing: false,
  clients: new Map(),
  ironwoodJobs: [],
  shieldHistory: [],
  jobTimer: null,
};

// ---------------------------------------------------------------- utilities
const touch = () => { S.lastActivity = Date.now(); };
for (const ev of ['pointerdown', 'keydown', 'wheel', 'mousemove', 'focusin']) {
  document.addEventListener(ev, touch, { passive: true, capture: true });
}

function errText(e) {
  if (e instanceof VaultError || e instanceof GatewayError || e instanceof SendError) return e.message;
  return String(e?.message ?? e).slice(0, 200);
}

async function saveSettings() {
  await storage.set(SETTINGS_KEY, S.settings);
}

function preset() { return PRESETS[S.settings.network]; }
function gatewayUrl() { return S.settings.urls[S.settings.network] ?? ''; }

/** The core network in effect: fixed for presets, taken from /v1/health for custom URLs. */
function effNet() {
  const p = preset();
  if (p.core) return p.core;
  return S.health && (S.conn === 'ok' || S.conn === 'offline') ? S.health.network : null;
}

function account() {
  const net = effNet();
  if (!net || !S.session) return null;
  if (!S.accounts[net]) S.accounts[net] = S.core.deriveAccount(S.session.phrase, net, ACCOUNT_INDEX);
  return S.accounts[net];
}

function ticker() { return tickerFor(effNet() ?? 'testnet0'); }

function client() {
  const url = gatewayUrl();
  if (!url) return null;
  let c = S.clients.get(url);
  if (!c) {
    try { c = new GatewayClient(url); } catch { return null; }
    S.clients.set(url, c);
  }
  return c;
}

function setRoute(route) {
  S.route = route;
  render();
}

// ---------------------------------------------------------------- modal
function closeModal() {
  if (S.modal?.onClose) S.modal.onClose();
  S.modal?.el.remove();
  S.modal = null;
}

function openModal(title, bodyEls, { onClose } = {}) {
  closeModal();
  const el = h('div', { class: 'overlay', role: 'dialog', 'aria-modal': 'true', 'aria-label': title },
    h('div', { class: 'modal' },
      h('div', { class: 'modal-head' },
        h('h2', { text: title }),
        h('button', { class: 'icon-btn', type: 'button', 'aria-label': 'Close', text: '✕', onclick: closeModal })),
      ...bodyEls));
  el.addEventListener('keydown', (e) => { if (e.key === 'Escape') closeModal(); });
  document.body.append(el);
  S.modal = { el, onClose };
  const first = el.querySelector('input, textarea, button.primary');
  first?.focus();
}

// ---------------------------------------------------------------- render root
function render() {
  closeModal();
  clear(root);
  S.refs = {};
  switch (S.route) {
    case 'loading': root.append(h('div', { class: 'center muted', text: 'Loading…' })); break;
    case 'fatal': break;
    case 'welcome': renderWelcome(); break;
    case 'create': renderCreate(); break;
    case 'import': renderImport(); break;
    case 'lock': renderLock(S.lockMessage); break;
    case 'main': renderMain(); break;
    default: break;
  }
}

function brand(sub) {
  return h('div', { class: 'brand' },
    h('img', { src: 'icons/icon48.png', width: 48, height: 48, alt: '' }),
    h('div', {},
      h('div', { class: 'brand-name', text: 'Nulrix Wallet' }),
      sub ? h('div', { class: 'muted small', text: sub }) : null));
}

function field(label, input, hint) {
  return h('label', { class: 'field' },
    h('span', { class: 'field-label', text: label }),
    input,
    hint ? h('span', { class: 'hint', text: hint }) : null);
}

// ---------------------------------------------------------------- onboarding
function renderWelcome() {
  root.append(
    h('div', { class: 'screen onboard' },
      h('div', { class: 'hero' },
        h('img', { src: 'icons/icon128.png', width: 96, height: 96, alt: '' }),
        h('h1', { text: 'Nulrix Wallet' }),
        h('p', { class: 'muted', text: 'Non-custodial. Your 24 words are encrypted on this device and never leave it.' })),
      h('div', { class: 'stack' },
        h('button', { class: 'primary big', type: 'button', text: 'Create new wallet', onclick: startCreate }),
        h('button', { class: 'secondary big', type: 'button', text: 'Restore from 24 words', onclick: () => setRoute('import') })),
      h('p', { class: 'muted small center', text: `v${VERSION} · transparent V7 (ZIP-248) · testnet software` })));
}

function wordGrid(phrase) {
  return h('ol', { class: 'words' }, ...phrase.split(' ').map((w) => h('li', {}, h('span', { text: w }))));
}

function startCreate() {
  const phrase = S.core.generateMnemonic(freshRandom32());
  if (!S.core.validateMnemonic(phrase) || wordCount(phrase) !== 24) {
    toast('Core produced an invalid phrase — aborting');
    return;
  }
  S.draftPhrase = phrase;
  setRoute('create');
}

function passwordPair() {
  const pw = h('input', { type: 'password', autocomplete: 'new-password', placeholder: 'Password (min 10 characters)', 'aria-label': 'Password' });
  const pw2 = h('input', { type: 'password', autocomplete: 'new-password', placeholder: 'Repeat password', 'aria-label': 'Repeat password' });
  return { pw, pw2 };
}

function renderCreate() {
  const phrase = S.draftPhrase;
  const { pw, pw2 } = passwordPair();
  const ack = h('input', { type: 'checkbox', id: 'ack' });
  const err = h('div', { class: 'error', role: 'alert' });
  const btn = h('button', { class: 'primary big', type: 'submit', text: 'Create wallet', disabled: true });
  const busyLabel = 'Encrypting…';
  const update = () => { btn.disabled = !(ack.checked && !checkPassword(pw.value, pw2.value)); err.textContent = ''; };
  [ack, pw, pw2].forEach((el) => el.addEventListener('input', update));
  const form = h('form', { class: 'screen scroll', autocomplete: 'off' },
    h('button', { class: 'link back', type: 'button', text: '← Back', onclick: () => { S.draftPhrase = null; setRoute('welcome'); } }),
    h('h2', { text: 'Your recovery phrase' }),
    h('p', { class: 'warn-box', text: 'Write these 24 words down on paper, in order. Anyone with them can take your funds; without them a lost password cannot be recovered.' }),
    wordGrid(phrase),
    h('label', { class: 'check' }, ack, h('span', { text: 'I have written down all 24 words and stored them safely.' })),
    h('div', { class: 'stack tight' }, pw, pw2),
    err, btn);
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const problem = checkPassword(pw.value, pw2.value);
    if (problem) { err.textContent = problem; return; }
    if (!ack.checked) return;
    btn.disabled = true; btn.textContent = busyLabel;
    try {
      const fvkHex = S.core.deriveAccount(phrase, preset().core ?? 'testnet0', ACCOUNT_INDEX).fvk_hex ?? '';
      await createVault(pw.value, phrase, storage, { fvkHex });
      const vaultData = await unlockVaultData(pw.value, storage);
      S.hasVault = true;
      S.draftPhrase = null;
      await enterSession(phrase, vaultData);
    } catch (ex) {
      err.textContent = errText(ex);
      btn.textContent = 'Create wallet'; btn.disabled = false;
    }
  });
  root.append(form);
}

function renderImport() {
  const ta = h('textarea', {
    rows: 4, spellcheck: 'false', autocomplete: 'off', autocapitalize: 'off', autocorrect: 'off',
    placeholder: 'Enter your 24 recovery words separated by spaces', 'aria-label': 'Recovery phrase', class: 'mono',
  });
  const status = h('div', { class: 'hint', text: '0 / 24 words' });
  const { pw, pw2 } = passwordPair();
  const err = h('div', { class: 'error', role: 'alert' });
  const btn = h('button', { class: 'primary big', type: 'submit', text: 'Restore wallet', disabled: true });
  const phraseOk = () => {
    const p = normalizeMnemonic(ta.value);
    return wordCount(p) === 24 && S.core.validateMnemonic(p);
  };
  const update = () => {
    const p = normalizeMnemonic(ta.value);
    const n = wordCount(p);
    if (n === 0) status.textContent = '0 / 24 words';
    else if (n !== 24) status.textContent = `${n} / 24 words`;
    else status.textContent = S.core.validateMnemonic(p) ? '✓ 24 words, checksum valid' : '✗ checksum invalid — check for typos';
    status.className = n === 24 ? (S.core.validateMnemonic(p) ? 'hint ok' : 'hint bad') : 'hint';
    btn.disabled = !(phraseOk() && !checkPassword(pw.value, pw2.value));
    err.textContent = '';
  };
  [ta, pw, pw2].forEach((el) => el.addEventListener('input', update));
  const form = h('form', { class: 'screen scroll', autocomplete: 'off' },
    h('button', { class: 'link back', type: 'button', text: '← Back', onclick: () => setRoute('welcome') }),
    h('h2', { text: 'Restore wallet' }),
    ta, status,
    h('p', { class: 'muted small', text: 'Choose a password to encrypt the wallet on this device.' }),
    h('div', { class: 'stack tight' }, pw, pw2),
    err, btn);
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const phrase = normalizeMnemonic(ta.value);
    const problem = checkPassword(pw.value, pw2.value);
    if (problem) { err.textContent = problem; return; }
    if (!phraseOk()) { err.textContent = 'Invalid recovery phrase.'; return; }
    btn.disabled = true; btn.textContent = 'Encrypting…';
    try {
      const fvkHex = S.core.deriveAccount(phrase, preset().core ?? 'testnet0', ACCOUNT_INDEX).fvk_hex ?? '';
      await createVault(pw.value, phrase, storage, { overwrite: false, fvkHex });
      const vaultData = await unlockVaultData(pw.value, storage);
      S.hasVault = true;
      ta.value = '';
      await enterSession(phrase, vaultData);
    } catch (ex) {
      err.textContent = errText(ex);
      btn.textContent = 'Restore wallet'; btn.disabled = false;
    }
  });
  root.append(form);
}

// ---------------------------------------------------------------- lock screen
function renderLock(message) {
  clear(root);
  const pw = h('input', { type: 'password', autocomplete: 'current-password', placeholder: 'Password', 'aria-label': 'Password' });
  const err = h('div', { class: 'error', role: 'alert', text: '' });
  const btn = h('button', { class: 'primary big', type: 'submit', text: 'Unlock' });
  const form = h('form', { class: 'screen onboard' },
    h('div', { class: 'hero' },
      h('img', { src: 'icons/icon128.png', width: 96, height: 96, alt: '' }),
      h('h1', { text: 'Wallet locked' }),
      message ? h('p', { class: 'muted', text: message }) : null),
    h('div', { class: 'stack' }, pw, err, btn),
    h('div', { class: 'center' },
      h('button', { class: 'link danger-link', type: 'button', text: 'Forgot password? Erase wallet…', onclick: eraseDialog })));
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!pw.value) return;
    btn.disabled = true; btn.textContent = 'Unlocking…'; err.textContent = '';
    try {
      const vaultData = await unlockVaultData(pw.value, storage);
      const phrase = vaultData.mnemonic;
      pw.value = '';
      if (!S.core.validateMnemonic(phrase)) throw new VaultError('corrupt', 'Stored phrase failed validation.');
      await enterSession(phrase, vaultData);
    } catch (ex) {
      err.textContent = ex instanceof VaultError && ex.code === 'bad-password' ? 'Wrong password.' : errText(ex);
      btn.disabled = false; btn.textContent = 'Unlock';
      pw.select();
    }
  });
  root.append(form);
  pw.focus();
}

function eraseDialog() {
  const input = h('input', { type: 'text', placeholder: 'Type ERASE to confirm', autocomplete: 'off', spellcheck: 'false' });
  const go = h('button', { class: 'danger', type: 'button', text: 'Erase wallet from this device', disabled: true });
  input.addEventListener('input', () => { go.disabled = input.value.trim() !== 'ERASE'; });
  go.addEventListener('click', async () => {
    if (input.value.trim() !== 'ERASE') return;
    await eraseVault(storage);
    S.hasVault = false;
    S.route = 'welcome';
    render();
    toast('Wallet erased from this device');
  });
  openModal('Erase wallet', [
    h('p', { class: 'warn-box', text: 'This deletes the encrypted vault from this browser. You can only get your funds back with your 24-word recovery phrase.' }),
    input, go,
  ]);
}

// ---------------------------------------------------------------- session lifecycle
async function enterSession(phrase, vaultData = null) {
  S.session = { phrase, vaultKey: vaultData?.key ?? null };
  S.accounts = {};
  S.tab = 'home';
  S.send = null;
  S.balance = null; S.txs = null; S.utxosResp = null; S.health = null;
  const activeNet = preset().core ?? 'testnet0';
  S.shieldState = vaultData?.ironwood?.network === activeNet ? vaultData.ironwood.state_json : '';
  S.scanHeight = vaultData?.ironwood?.network === activeNet ? vaultData.ironwood.height : 0;
  S.shieldCheckpoint = vaultData?.ironwood?.network === activeNet ? { hash: vaultData.ironwood.hash ?? '', root: vaultData.ironwood.root ?? '', size: Number(vaultData.ironwood.size ?? 0) } : null;
  S.shieldedBalance = vaultData?.ironwood?.network === activeNet ? BigInt(vaultData.ironwood.shielded_balance_zat ?? 0) : 0n;
  S.shieldHistory = vaultData?.ironwood?.network === activeNet && Array.isArray(vaultData.ironwood.history) ? vaultData.ironwood.history : [];
  S.conn = 'connecting';
  touch();
  S.route = 'main';
  render();
  startPolling();
  await refreshJobs();
  startJobPolling();
  void globalThis.chrome?.runtime?.sendMessage?.({type: 'warmup'}).catch(() => {});
  refresh();
}

function clearShieldedView() {
  S.shieldState = ''; S.shieldHistory = []; S.shieldCheckpoint = null;
  S.shieldedBalance = 0n; S.scanHeight = 0; S.shieldError = null;
}

function lockWallet(reason) {
  stopPolling();
  S.epoch++;
  S.session = null;
  S.accounts = {};
  clearShieldedView();
  if (S.jobTimer) clearInterval(S.jobTimer); S.jobTimer = null;
  S.balance = null; S.txs = null; S.utxosResp = null; S.health = null; S.send = null;
  S.draftPhrase = null;
  S.conn = 'connecting';
  closeModal();
  S.lockMessage = reason === 'idle' ? 'Locked after 15 minutes of inactivity.' : null;
  S.route = 'lock';
  render();
}

setInterval(() => {
  if (S.session && Date.now() - S.lastActivity > IDLE_LOCK_MS) lockWallet('idle');
}, 5000);
document.addEventListener('visibilitychange', () => {
  if (S.session && Date.now() - S.lastActivity > IDLE_LOCK_MS) lockWallet('idle');
});

function startPolling() {
  stopPolling();
  S.pollTimer = setInterval(() => { if (!document.hidden) refresh(); }, POLL_MS);
}
function stopPolling() {
  if (S.pollTimer) clearInterval(S.pollTimer);
  S.pollTimer = null;
}

async function refreshJobs() {
  const all = await chrome.storage.local.get(null);
  const jobs = Object.entries(all).filter(([key, value]) => /^tcw_job_(?:[a-f0-9]{32}|[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})$/i.test(key) && value && typeof value.updated === 'number').map(([, value]) => value).sort((a, b) => b.updated - a.updated).slice(0, 40);
  S.ironwoodJobs = jobs.filter((j) => j && typeof j.id === 'string').sort((a, b) => b.updated - a.updated);
  if (S.send?.jobId) {
    const job = S.ironwoodJobs.find((j) => j.id === S.send.jobId);
    if (job) { S.send.job = job; if (S.send.view === 'job') renderTab(); }
  }
  if (S.route === 'main' && S.tab === 'activity') renderTab();
}
function startJobPolling() {
  if (S.jobTimer) clearInterval(S.jobTimer);
  S.jobTimer = setInterval(() => { if (S.session && !document.hidden) refreshJobs(); }, 1500);
}

// ---------------------------------------------------------------- data refresh
async function refresh() {
  if (!S.session) return;
  const epoch = S.epoch;
  const c = client();
  if (!c) {
    S.conn = 'unconfigured'; S.connMsg = 'Set a gateway URL in Settings.';
    S.health = null; S.balance = null; S.txs = null;
    updateAll();
    return;
  }
  try {
    const health = await c.health();
    if (epoch !== S.epoch) return;
    const expected = preset().core;
    if (expected && health.network !== expected) {
      S.health = health; S.conn = 'mismatch';
      S.connMsg = `Gateway reports "${health.network}" but this is ${NETWORK_LABEL[expected]}. Funds are hidden and sending is disabled.`;
      S.balance = null; S.txs = null; S.utxosResp = null;
      clearShieldedView();
      updateAll();
      return;
    }
    S.health = health; S.conn = 'ok'; S.connMsg = '';
    const acct = account();
    const [bal, txs] = await Promise.allSettled([c.balance(acct.address), c.txs(acct.address, 25)]);
    if (epoch !== S.epoch) return;
    if (bal.status === 'fulfilled') S.balance = bal.value;
    else { S.conn = 'offline'; S.connMsg = errText(bal.reason); }
    if (txs.status === 'fulfilled') { S.txs = txs.value; S.txsError = null; } else { S.txsError = errText(txs.reason); }
    if (S.tab === 'send') await loadUtxos(epoch);
    if (S.tab === 'home' || S.tab === 'shielded' || S.tab === 'send') await scanShielded(false, epoch);
  } catch (e) {
    if (epoch !== S.epoch) return;
    S.conn = 'offline'; S.connMsg = errText(e);
  }
  updateAll();
}

async function loadUtxos(epoch = S.epoch) {
  const c = client();
  const acct = account();
  if (!c || !acct || S.conn !== 'ok') return;
  try {
    const u = await c.utxos(acct.address);
    if (epoch !== S.epoch) return;
    S.utxosResp = u;
  } catch (e) {
    if (epoch === S.epoch) S.utxosResp = null;
  }
}

async function scanShielded(force = false, epoch = S.epoch) {
  const acct = account(), c = client(), net = effNet();
  if (!acct?.fvk_hex || !c || !net || S.conn !== 'ok' || S.scanning) return;
  S.scanning = true;
  S.shieldError = null;
  updateAll();
  try {
    let stateJson = force ? '' : S.shieldState;
    let cursor = force ? 0 : S.scanHeight;
    let checkpoint = force ? null : S.shieldCheckpoint;
    let restarted = false;
    const reset = () => { stateJson = ''; cursor = 0; checkpoint = null; S.shieldState = ''; S.scanHeight = 0; S.shieldCheckpoint = null; S.shieldedBalance = 0n; S.shieldHistory = []; };
    let canonicalTip = S.health?.height ?? cursor;
    if (cursor > canonicalTip || (cursor > 0 && (!checkpoint?.hash || !checkpoint?.root))) { reset(); restarted = true; }
    if (!force && cursor > 0) {
      const blockResp = await c.ironwoodBlocks(cursor, 1);
      const tree = await c.ironwoodTreeState(cursor);
      if (epoch !== S.epoch) return;
      const canonical = blockResp.blocks.find((b) => b.height === cursor);
      if (!canonical || String(canonical.hash).toLowerCase() !== checkpoint.hash.toLowerCase() || tree.hash.toLowerCase() !== checkpoint.hash.toLowerCase() || tree.ironwood_root_hex.toLowerCase() !== checkpoint.root.toLowerCase() || tree.ironwood_size !== checkpoint.size) {
        if (restarted) throw new Error('Chain reorganization persists after one scanner restart.');
        reset(); restarted = true;
      }
    }
    while (cursor < canonicalTip) {
      const from = cursor + 1;
      const blocks = await c.ironwoodBlocks(from, 32);
      if (epoch !== S.epoch) return;
      if (!blocks.blocks.length) break;
      const tip = blocks.blocks.at(-1).height;
      const tree = await c.ironwoodTreeState(tip);
      const block = blocks.blocks.at(-1);
      if (tree.height !== tip || tree.hash.toLowerCase() !== String(block.hash).toLowerCase()) throw new Error('Tree state block hash mismatch; scan not saved.');
      const result = S.core.scanIronwoodBatch(stateJson, acct.fvk_hex, blocks);
      if (result.reorg_detected) {
        if (restarted) throw new Error('Chain reorganization persists after one scanner restart.');
        reset(); restarted = true; canonicalTip = S.health?.height ?? 0; continue;
      }
      if (result.synced_height !== tip || result.synced_hash.toLowerCase() !== tree.hash.toLowerCase() || result.tree_root_hex.toLowerCase() !== tree.ironwood_root_hex.toLowerCase() || Number(result.tree_size) !== tree.ironwood_size) throw new Error('Scanner tree commitment mismatch; scan not saved.');
      if (epoch !== S.epoch) return;
      stateJson = result.state_json; cursor = result.synced_height;
      checkpoint = { hash: tree.hash, root: tree.ironwood_root_hex, size: tree.ironwood_size };
      S.shieldState = stateJson; S.scanHeight = cursor; S.shieldedBalance = BigInt(result.shielded_balance_zat || 0); S.shieldHistory = Array.isArray(result.history) ? result.history : S.shieldHistory;
      S.shieldCheckpoint = checkpoint;
      if (S.session?.vaultKey) await persistIronwoodData(S.session.vaultKey, { fvk_hex: acct.fvk_hex, network: net, state_json: stateJson, height: cursor, hash: checkpoint.hash, root: checkpoint.root, size: checkpoint.size, shielded_balance_zat: S.shieldedBalance.toString(), history: S.shieldHistory }, storage);
      updateAll();
      if (blocks.blocks.length < 32) break;
    }
  } catch (e) { S.shieldError = errText(e); updateAll(); }
  finally { S.scanning = false; updateAll(); }
}

function updateAll() {
  if (S.route !== 'main') return;
  updateStatus();
  if (['home', 'activity', 'shielded'].includes(S.tab)) renderTab();
  if (S.tab === 'send') updateSendPreview();
}

// ---------------------------------------------------------------- main layout
const TABS = [
  ['home', 'Wallet'], ['send', 'Send'], ['activity', 'Activity'], ['shielded', 'Shielded'], ['settings', 'Settings'],
];

function renderMain() {
  const select = h('select', { class: 'net-select', 'aria-label': 'Network', onchange: (e) => switchNetwork(e.target.value) },
    ...PRESET_ORDER.map((id) => h('option', { value: id, text: PRESETS[id].label, selected: id === S.settings.network })));
  const dot = h('span', { class: 'dot' });
  const statusText = h('span', { class: 'status-text', text: '' });
  S.refs.status = h('div', { class: 'status', title: '' }, dot, statusText);
  S.refs.dot = dot; S.refs.statusText = statusText;
  const header = h('header', { class: 'topbar' },
    h('img', { src: 'icons/icon16.png', width: 16, height: 16, alt: '' }),
    select, S.refs.status,
    h('button', { class: 'icon-btn', type: 'button', title: 'Lock wallet', 'aria-label': 'Lock wallet', text: '🔒', onclick: () => lockWallet('manual') }));
  S.refs.body = h('main', { class: 'body' });
  const bar = h('nav', { class: 'tabbar', role: 'tablist' },
    ...TABS.map(([id, label]) => h('button', {
      type: 'button', role: 'tab', 'data-tab': id, class: `tab${S.tab === id ? ' active' : ''}`, text: label,
      'aria-selected': S.tab === id ? 'true' : 'false', onclick: () => switchTab(id),
    })));
  S.refs.bar = bar;
  root.append(header, S.refs.body, bar);
  updateStatus();
  renderTab();
}

function updateStatus() {
  if (!S.refs.dot) return;
  const map = { ok: ['ok', `Block ${S.health ? S.health.height.toLocaleString('en-US') : '?'}`], offline: ['bad', 'Offline'], mismatch: ['warn', 'Wrong network'], connecting: ['pending', 'Connecting…'], unconfigured: ['pending', 'No gateway'] };
  const [cls, text] = map[S.conn] ?? map.connecting;
  S.refs.dot.className = `dot ${cls}`;
  S.refs.statusText.textContent = text;
  S.refs.status.title = S.connMsg || (S.conn === 'ok' && S.health ? `${S.health.network} · gateway ${S.health.version}` : '');
}

function switchTab(id) {
  S.tab = id;
  S.refs.bar.querySelectorAll('.tab').forEach((b) => {
    const on = b.dataset.tab === id;
    b.classList.toggle('active', on);
    b.setAttribute('aria-selected', on ? 'true' : 'false');
  });
  renderTab();
  if (id === 'send') loadUtxos().then(() => { if (S.tab === 'send') updateSendPreview(); });
}

async function switchNetwork(id) {
  if (!PRESETS[id]) return;
  S.settings.network = id;
  S.epoch++;
  clearShieldedView();
  await saveSettings();
  S.health = null; S.balance = null; S.txs = null; S.utxosResp = null; S.send = null;
  S.conn = 'connecting'; S.connMsg = '';
  render();
  refresh();
}

function renderTab() {
  const body = S.refs.body;
  if (!body) return;
  clear(body);
  S.refs.send = null;
  ({ home: tabHome, send: tabSend, activity: tabActivity, shielded: tabShielded, settings: tabSettings }[S.tab])(body);
}

// ---------------------------------------------------------------- tab: wallet
function banner() {
  if (S.conn === 'mismatch' || S.conn === 'offline' || S.conn === 'unconfigured') {
    return h('div', { class: `banner ${S.conn === 'mismatch' ? 'warn' : 'bad'}`, role: 'alert', text: S.connMsg || 'Gateway unavailable.' });
  }
  return null;
}

function addrBlock(title, addr, note) {
  return h('div', { class: 'card addr' },
    h('div', { class: 'card-title', text: title }),
    h('div', { class: 'mono addr-text', text: addr }),
    note ? h('div', { class: 'muted small', text: note }) : null,
    h('div', { class: 'row' },
      h('button', { class: 'secondary', type: 'button', text: 'Copy', onclick: () => copyText(addr, 'Address copied') }),
      h('button', { class: 'secondary', type: 'button', text: 'QR code', onclick: () => qrDialog(title, addr) })));
}

function receiveBlock(acct) {
  if (!acct.shielded_address) return [addrBlock('Your address (transparent)', acct.address), addrBlock('Exchange-compatible TEX address', acct.tex_address)];
  const choices = {
    mining: ['Mining · transparent', acct.address, 'Use this address for coinbase rewards.'],
    private: ['Private · Ironwood', acct.shielded_address, 'Shielded-only Unified Address. Use it only on the selected Nulrix network.'],
    tex: ['Exchange · TEX', acct.tex_address, 'ZIP-320 encoding for the same transparent balance.'],
  };
  const selected = choices[S.receiveKind];
  return h('section', { class: 'receive-picker', 'aria-label': 'Receive address' },
    h('div', { class: 'row receive-options' }, ...Object.entries({ mining: 'Mining', private: 'Private', tex: 'Exchange (TEX)' }).map(([kind,label]) =>
      h('button', { type: 'button', class: S.receiveKind === kind ? 'primary' : 'secondary', 'aria-pressed': String(S.receiveKind === kind), text: label,
        onclick: () => { S.receiveKind = kind; renderTab(); } }))), addrBlock(...selected));
}
function scanLabel() {
  return `Scanned ${S.scanHeight} / Tip ${S.health?.height ?? '—'}${S.scanning ? ' · scanning…' : ''}`;
}

function tabHome(body) {
  const acct = account();
  const tk = ticker();
  const bal = S.balance;
  body.append(h('div', { class: 'scroll pad' },
    banner(),
    h('div', { class: 'card balance' },
      h('div', { class: 'muted small', text: 'Available balance · Transparent' }),
      h('div', { class: 'big-amount' },
        h('span', { class: 'amt', text: bal ? formatZat(bal.spendable_zat, 2) : '—' }),
        h('span', { class: 'tk', text: tk })),
      bal && bal.immature_zat > 0n
        ? h('div', { class: 'maturing' }, `Maturing (coinbase): ${formatZat(bal.immature_zat)} ${tk}`)
        : null,
      bal && bal.immature_zat > 0n
        ? h('div', { class: 'muted small', text: `Total incl. maturing: ${formatZat(bal.balance_zat)} ${tk} · coinbase needs 100 confirmations` })
        : null),
    acct
      ? [
        h('div', { class: 'card balance' },
          h('div', { class: 'muted small', text: 'Shielded Ironwood' }),
          h('div', { class: 'big-amount' }, h('span', { class: 'amt', text: formatZat(S.shieldedBalance, 2) }), h('span', { class: 'tk', text: tk })),
          h('div', { class: 'muted small', text: scanLabel() }),
          S.shieldError ? h('div', { class: 'error', text: S.shieldError }) : null,
          h('button', { class: 'secondary', type: 'button', text: 'Rescan', disabled: S.scanning, onclick: () => scanShielded(true) })),
        ...[].concat(receiveBlock(acct)),
        h('button', { class: 'secondary big', type: 'button', text: 'Shield (t → z)', onclick: () => { S.send = { mode: 'shield', to: acct.shielded_address ?? '', amount: '', memo: '', max: false, view: 'form', snapshot: null, result: null, busy: false, error: null }; switchTab('send'); } }),
      ]
      : h('div', { class: 'card muted', text: 'Connect to a gateway to determine the network and show your address.' })));
}

function qrDialog(title, addr) {
  const canvas = h('canvas', { class: 'qr', role: 'img', 'aria-label': `QR code for ${addr}` });
  const q = encodeQR(addr);
  drawQR(canvas, addr, { scale: Math.max(2, Math.floor(232 / (q.size + 8))) });
  openModal(title, [
    h('div', { class: 'qr-wrap' }, canvas),
    h('div', { class: 'mono addr-text small', text: addr }),
    h('div', { class: 'row' },
      h('button', { class: 'secondary', type: 'button', text: 'Copy', onclick: () => copyText(addr, 'Address copied') }),
      h('button', { class: 'primary', type: 'button', text: 'Close', onclick: closeModal })),
  ]);
}

// ---------------------------------------------------------------- tab: activity
function tabActivity(body) {
  const tk = ticker();
  const list = h('div', { class: 'txlist' });
  if (S.txs === null) {
    list.append(h('div', { class: 'muted center pad', text: S.conn === 'ok' ? 'Loading…' : 'Not connected.' }));
  } else if (S.txs.length === 0) {
    list.append(h('div', { class: 'muted center pad', text: 'No transactions yet.' }));
  } else {
    for (const t of S.txs) {
      const pending = t.confirmations === 0 || t.height === null;
      const dir = t.direction === 'in' ? '↓' : t.direction === 'out' ? '↑' : '↔';
      const sign = t.direction === 'in' ? '+' : t.direction === 'out' ? '−' : '';
      list.append(h('div', { class: 'tx' },
        h('div', { class: `tx-dir ${t.direction || 'self'}`, text: dir }),
        h('div', { class: 'tx-main' },
          h('div', { class: 'mono', title: t.txid, text: shortId(t.txid, 10, 10) }),
          h('div', { class: 'muted small', text: pending ? 'Pending' : `${t.confirmations >= 1000 ? '999+' : t.confirmations} confirmation${t.confirmations === 1 ? '' : 's'}${t.height !== null ? ` · block ${t.height.toLocaleString('en-US')}` : ''}` })),
        h('div', { class: 'tx-amt' },
          t.amount_zat !== null ? h('div', { class: t.direction, text: `${sign}${formatZat(t.amount_zat)} ${tk}` }) : null,
          h('button', { class: 'link small', type: 'button', text: 'Copy ID', onclick: () => copyText(t.txid, 'Transaction ID copied') }))));
    }
  }
  for (const item of S.shieldHistory.slice(-30).reverse()) {
    list.append(h('div', { class: 'tx' }, h('div', { class: 'tx-dir self', text: '◈' }),
      h('div', { class: 'tx-main' }, h('div', { class: 'mono', text: shortId(item.txid ?? '', 10, 10) }),
        h('div', { class: 'muted small', text: `${item.scope ?? 'Shielded'} · block ${item.height ?? '?'}` }),
        typeof item.memo === 'string' && item.memo ? h('div', { class: 'small', text: `Memo: ${item.memo}` }) : null),
      h('div', { class: 'tx-amt' }, item.value_zat !== undefined ? formatZat(BigInt(item.value_zat)) : '',
        item.txid ? h('button', { class: 'link small', type: 'button', text: 'Copy ID', onclick: () => copyText(item.txid, 'Transaction ID copied') }) : null)));
  }
  for (const job of S.ironwoodJobs) {
    list.append(h('div', { class: 'tx' }, h('div', { class: 'tx-dir self', text: '◈' }),
      h('div', { class: 'tx-main' }, h('div', { class: 'mono', text: job.txid ? shortId(job.txid, 10, 10) : shortId(job.id, 8, 8) }),
        h('div', { class: 'muted small', text: `${job.mode ?? 'Ironwood'} · ${job.status}` }),
        job.error ? h('div', { class: 'small error', text: job.error }) : null),
      h('button', { class: 'link small', type: 'button', text: 'Details', onclick: () => { S.send = { mode: job.mode ?? 'private', view: 'job', jobId: job.id, job, busy: false }; S.tab = 'send'; renderTab(); } })));
  }
  body.append(h('div', { class: 'scroll pad' },
    banner(),
    h('div', { class: 'row between' },
      h('h2', { text: 'Recent transactions' }),
      h('button', { class: 'link', type: 'button', text: 'Refresh', onclick: () => refresh() })),
    S.txsError ? h('div', { class: 'banner warn', text: `Could not load history: ${S.txsError}` }) : null,
    list));
}

// ---------------------------------------------------------------- tab: shielded
function tabShielded(body) {
  const acct = account();
  body.append(h('div', { class: 'scroll pad' }, banner(),
    h('h2', { text: 'Shielded (Ironwood)' }), h('span', { class: 'small muted', text: 'Shielded scanning enabled in v0.2' }),
    acct?.shielded_address ? addrBlock('Private shielded address', acct.shielded_address) : h('div', { class: 'banner warn', text: 'Shielded address unavailable from wallet core.' }),
    h('div', { class: 'card balance' }, h('div', { class: 'muted small', text: 'Shielded balance' }), h('div', { class: 'big-amount' }, h('span', { class: 'amt', text: formatZat(S.shieldedBalance, 2) }), h('span', { class: 'tk', text: ticker() })), h('div', { class: 'muted small', text: scanLabel() }), S.shieldError ? h('div', { class: 'error', text: S.shieldError }) : null,
      h('button', { class: 'secondary', type: 'button', text: 'Rescan', disabled: S.scanning, onclick: () => scanShielded(true) }))));
}

// ---------------------------------------------------------------- tab: send
function sendState() {
  S.send ??= { mode: 'transparent', to: '', amount: '', memo: '', max: false, view: 'form', snapshot: null, result: null, busy: false, error: null };
  return S.send;
}

function tabSend(body) {
  const st = sendState();
  if (st.view === 'review') return renderReview(body, st);
  if (st.view === 'ironwood-review') return renderIronwoodReview(body, st);
  if (st.view === 'job') return renderJob(body, st);
  if (st.view === 'done') return renderDone(body, st);
  return renderSendForm(body, st);
}

function renderSendForm(body, st) {
  const tk = ticker();
  const sourceOf = () => ['shield', 'transparent'].includes(st.mode) ? 'transparent' : 'shielded';
  const modeInput = h('select', { 'aria-label': 'Source' }, ...[
    ['transparent', 'Transparent'], ['shielded', 'Shielded Ironwood'],
  ].map(([value, text]) => h('option', { value, text, selected: value === sourceOf() })));
  const setMode = (source) => {
    const kind = addressKind(st.to, S.core, effNet());
    st.mode = source === 'shielded' ? (['t', 'tex'].includes(kind) ? 'unshield' : 'private') : (kind === 'shielded' ? 'shield' : 'transparent');
  };
  const toInput = h('input', { type: 'text', class: 'mono', placeholder: st.mode === 'transparent' ? 'tm… or textest… address' : 'Recipient address', spellcheck: 'false', autocomplete: 'off', value: st.to, 'aria-label': 'Recipient address' });
  const toStatus = h('div', { class: 'hint' });
  const amtInput = h('input', { type: 'text', inputmode: 'decimal', placeholder: '0.00', autocomplete: 'off', value: st.amount, 'aria-label': `Amount in ${tk}` });
  const memoInput = h('textarea', { rows: 2, placeholder: 'Optional UTF-8 memo (512 bytes max)', 'aria-label': 'Memo' });
  memoInput.value = st.memo ?? '';
  const memoField = field('Memo (optional)', memoInput, 'At most 512 UTF-8 bytes.');
  memoField.hidden = !['shield', 'private'].includes(st.mode);
  const maxBtn = h('button', { class: 'secondary maxbtn', type: 'button', text: 'MAX' });
  const avail = h('div', { class: 'muted small' });
  const feeLine = h('div', { class: 'feebox' });
  const err = h('div', { class: 'error', role: 'alert' });
  const reviewBtn = h('button', { class: 'primary big', type: 'submit', text: 'Review', disabled: true });
  S.refs.send = { modeInput, toInput, toStatus, amtInput, memoInput, maxBtn, avail, feeLine, err, reviewBtn };

  const updateMode = (source) => {
    setMode(source);
    memoField.hidden = !['shield', 'private'].includes(st.mode);
    memoInput.disabled = memoField.hidden;
    st.error = null;
    updateSendPreview();
  };
  modeInput.addEventListener('change', () => updateMode(modeInput.value));
  toInput.addEventListener('input', () => { st.to = toInput.value; updateMode(sourceOf()); });
  amtInput.addEventListener('input', () => { st.amount = amtInput.value; st.max = false; st.error = null; updateSendPreview(); });
  memoInput.addEventListener('input', () => { st.memo = memoInput.value; updateSendPreview(); });
  maxBtn.addEventListener('click', () => {
    st.max = true; st.error = null;
    const p = lastPreview();
    if (p?.max && p.max > 0n) { st.amount = formatZat(p.max, 0).replace(/,/g, ''); amtInput.value = st.amount; }
    updateSendPreview();
  });
  const form = h('form', { class: 'scroll pad', autocomplete: 'off' },
    banner(),
    h('h2', { text: 'Send' }),
    field('Source', modeInput),
    field('To', toInput), toStatus,
    field(`Amount (${tk})`, h('div', { class: 'row grow' }, amtInput, maxBtn)),
    memoField,
    avail, feeLine, err, reviewBtn);
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (reviewBtn.disabled || st.busy) return;
    const acct = account();
    st.busy = true; reviewBtn.disabled = true; reviewBtn.textContent = 'Checking gateway…'; err.textContent = '';
    try {
      if (st.mode !== 'transparent') {
        const p = lastPreview();
        const amount = st.max ? p?.max : parseAmount(st.amount);
        if (amount === null || amount === undefined || amount <= 0n) throw new SendError('invalid-amount', 'Enter an amount greater than zero.');
        st.snapshot = await prepareIronwoodSend({ client: client(), core: S.core, account: acct, network: effNet(), mode: st.mode, destination: st.to.trim(), amount, memo: st.mode === 'unshield' ? '' : st.memo, stateJson: S.shieldState, shieldedBalance: S.shieldedBalance });
        st.view = 'ironwood-review';
        st.busy = false;
        renderTab();
        return;
      }
      st.snapshot = await prepareSend({
        client: client(), core: S.core, account: acct, network: effNet(), toText: st.to, amountText: st.amount, maxMode: st.max,
      });
      st.view = 'review';
      st.busy = false;
      renderTab();
    } catch (ex) {
      st.error = errText(ex);
      st.busy = false;
      reviewBtn.textContent = 'Review';
      updateSendPreview();
      return;
    } finally {
      st.busy = false;
    }
  });
  body.append(form);
  updateSendPreview();
}

let previewCache = null;
function lastPreview() { return previewCache; }

function updateSendPreview() {
  const r = S.refs.send;
  const st = S.send;
  if (!r || !st || st.view !== 'form') return;
  const tk = ticker();
  const net = effNet();
  const acct = account();
  const ready = S.conn === 'ok' && net && acct;
  if (!ready) {
    r.reviewBtn.disabled = true;
    r.err.textContent = '';
    r.feeLine.textContent = '';
    r.avail.textContent = 'Connect to a matching gateway to send.';
    return;
  }
  if (st.mode !== 'transparent') {
    const kind = addressKind(st.to, S.core, net);
    const kindOk = st.mode === 'unshield' ? ['t', 'tex'].includes(kind) : kind === 'shielded';
    const parsed = st.max ? null : parseAmount(st.amount);
    const memoOk = st.mode === 'shield' || st.mode === 'private' ? validateMemo(st.memo ?? '') : true;
    let estimate = null, error = null;
    const amountForEstimate = st.max ? 1n : parsed;
    if (kindOk && amountForEstimate !== null && amountForEstimate > 0n && memoOk && (st.mode !== 'shield' || S.utxosResp !== null)) {
      try {
        const feeRequest = (amount) => buildIronwoodRequest({ network: net, index: ACCOUNT_INDEX, tipHeight: st.mode === 'shield' ? S.utxosResp.tip_height : S.health.height,
          destination: st.to.trim(), amount, utxos: st.mode === 'shield' ? S.utxosResp.utxos : [], mode: st.mode,
          memo: st.mode === 'unshield' ? '' : st.memo ?? '', stateJson: S.shieldState });
        estimate = S.core.estimateShieldedFee(feeRequest(amountForEstimate));
        if (st.max && estimate.max_zat > 0n) estimate = S.core.estimateShieldedFee(feeRequest(estimate.max_zat));
      } catch (e) { error = String(e?.message ?? e).slice(0, 200); }
    }
    const max = estimate?.max_zat ?? null;
    const amount = st.max ? (max > 0n ? max : null) : parsed;
    const fee = estimate?.fee_zat ?? null;
    const targetMatches = kindOk;
    r.toStatus.textContent = st.to ? (targetMatches ? `✓ ${kind === 'tex' ? 'TEX transparent' : kind} address` : '✗ Address does not match transfer mode') : '';
    r.toStatus.className = `hint ${st.to && !targetMatches ? 'bad' : targetMatches ? 'ok' : ''}`;
    r.avail.textContent = st.mode === 'shield' ? `Transparent available: ${formatZat(S.balance?.spendable_zat ?? 0n)} ${tk}` : `Shielded available: ${formatZat(S.shieldedBalance)} ${tk}`;
    r.feeLine.textContent = '';
    const row = (label, value) => h('div', { class: 'row between' }, h('span', { class: 'muted', text: label }), h('span', { class: 'mono', text: value }));
    r.feeLine.append(row('Exact Ironwood fee', fee !== null ? `${formatZat(fee, 5)} ${tk}` : '—'));
    if (amount !== null && fee !== null) r.feeLine.append(row('Total deducted', `${formatZat(amount + fee)} ${tk}`));
    r.err.textContent = st.error || (!memoOk ? 'Memo exceeds 512 UTF-8 bytes.' : error || (st.mode !== 'shield' && !S.shieldState ? 'Shielded scanner state is not ready.' : (st.mode === 'shield' && S.utxosResp === null ? 'Loading coins…' : '')));
    r.maxBtn.disabled = !(max && max > 0n);
    r.reviewBtn.disabled = st.busy || !targetMatches || amount === null || amount <= 0n || fee === null || !memoOk || !!error || (st.mode !== 'shield' && (!S.shieldState || amount > S.shieldedBalance));
    previewCache = { amount, fee, max, error };
    return;
  }
  const p = previewSend({ core: S.core, utxosResp: S.utxosResp, network: net, ownAddress: acct.address, toText: st.to, amountText: st.amount, maxMode: st.max });
  previewCache = p;
  const toMsg = { empty: '', invalid: `✗ Not a valid ${NETWORK_LABEL[net]} address`, t: '✓ Transparent address (P2PKH)', tex: '✓ TEX address (ZIP-320)' }[p.toStatus];
  r.toStatus.textContent = toMsg;
  r.toStatus.className = `hint ${p.toStatus === 'invalid' ? 'bad' : p.toStatus === 'empty' ? '' : 'ok'}`;
  const spendable = S.balance ? S.balance.spendable_zat : null;
  r.avail.textContent = spendable === null ? '' : `Available: ${formatZat(spendable)} ${tk}${p.immature ? ` · ${formatZat(p.immature)} still maturing` : ''}`;
  r.feeLine.textContent = '';
  const row = (label, value) => h('div', { class: 'row between' }, h('span', { class: 'muted', text: label }), h('span', { class: 'mono', text: value }));
  r.feeLine.append(row('Network fee (ZIP-317)', p.fee !== null ? `${formatZat(p.fee, 5)} ${tk}` : '—'));
  if (p.amount !== null && p.fee !== null) r.feeLine.append(row('Total', `${formatZat(p.amount + p.fee)} ${tk}`));
  const msg = st.error || p.amountError || p.error || (S.utxosResp === null ? 'Loading your coins…' : '');
  r.err.textContent = msg;
  r.err.className = S.utxosResp === null && !st.error ? 'hint' : 'error';
  r.maxBtn.disabled = !(p.max && p.max > 0n);
  r.reviewBtn.textContent = st.busy ? 'Checking gateway…' : 'Review';
  r.reviewBtn.disabled = st.busy || !(['t', 'tex'].includes(p.toStatus) && p.amount !== null && p.fee !== null && !p.error);
}

function renderReview(body, st) {
  const snap = st.snapshot;
  const tk = ticker();
  const err = h('div', { class: 'error', role: 'alert', text: st.error ?? '' });
  const confirmBtn = h('button', { class: 'primary big', type: 'button', text: 'Confirm & broadcast' });
  const backBtn = h('button', { class: 'secondary big', type: 'button', text: 'Back', onclick: () => { st.busy = false; st.view = 'form'; st.snapshot = null; st.error = null; renderTab(); } });
  const line = (label, value, cls = '') => h('div', { class: 'review-row' }, h('div', { class: 'muted small', text: label }), h('div', { class: `mono ${cls}`, text: value }));
  confirmBtn.addEventListener('click', async () => {
    if (st.busy) return;
    st.busy = true; confirmBtn.disabled = true; backBtn.disabled = true; confirmBtn.textContent = 'Signing & broadcasting…'; err.textContent = '';
    try {
      const res = await executeSend({ client: client(), core: S.core, phrase: S.session.phrase, accountIndex: ACCOUNT_INDEX, snapshot: snap });
      st.result = res; st.view = 'done'; st.snapshot = null; st.to = ''; st.amount = ''; st.max = false; st.error = null;
      st.busy = false;
      S.utxosResp = null;
      renderTab();
      refresh();
    } catch (ex) {
      st.busy = false;
      if (ex instanceof SendError && ex.code === 'changed') {
        st.view = 'form'; st.snapshot = null; st.error = ex.message; renderTab(); return;
      }
      err.textContent = errText(ex);
      confirmBtn.disabled = false; backBtn.disabled = false; confirmBtn.textContent = 'Try again';
    }
  });
  body.append(h('div', { class: 'scroll pad' },
    h('h2', { text: 'Review transaction' }),
    h('div', { class: 'card review' },
      line('Network', NETWORK_LABEL[snap.network]),
      line('To', snap.to, 'addr-text'),
      snap.toKind === 'tex' ? h('div', { class: 'muted small', text: 'TEX (ZIP-320) address: only transparent senders can pay it — irreversible.' }) : null,
      line('Amount', `${formatZat(snap.amount)} ${tk}`, 'big-line'),
      line('Network fee (ZIP-317)', `${formatZat(snap.fee, 5)} ${tk}`),
      line('Total deducted', `${formatZat(snap.total)} ${tk}`, 'big-line'),
      snap.change > 0n ? line('Change returned to you', `${formatZat(snap.change)} ${tk}`) : null),
    h('p', { class: 'muted small', text: 'Broadcasting cannot be undone. Check the address character by character.' }),
    err,
    h('div', { class: 'row' }, backBtn, confirmBtn)));
}

function newJobId() {
  const b = crypto.getRandomValues(new Uint8Array(16));
  return [...b].map((x) => x.toString(16).padStart(2, '0')).join('');
}

function renderIronwoodReview(body, st) {
  const snap = st.snapshot, tk = ticker();
  const err = h('div', { class: 'error', role: 'alert', text: st.error ?? '' });
  const confirm = h('button', { class: 'primary big', type: 'button', text: 'Prove & broadcast' });
  const back = h('button', { class: 'secondary big', type: 'button', text: 'Back', onclick: () => { st.busy = false; st.view = 'form'; st.snapshot = null; renderTab(); } });
  const line = (label, value, cls = '') => h('div', { class: 'review-row' }, h('div', { class: 'muted small', text: label }), h('div', { class: `mono ${cls}`, text: value }));
  confirm.addEventListener('click', async () => {
    if (st.busy) return;
    st.busy = true; confirm.disabled = true; back.disabled = true; confirm.textContent = 'Starting local prover…'; err.textContent = '';
    const id = newJobId();
    try {
      const reply = await chrome.runtime.sendMessage({ type: 'ironwood-send', id, url: gatewayUrl(), network: snap.network, mode: snap.mode, phrase: S.session.phrase, request: snap.request });
      if (!reply?.ok) throw new Error(reply?.error ?? 'Background prover did not accept the job.');
      st.jobId = id; st.job = reply.job; st.view = 'job'; st.snapshot = null; st.busy = false;
      await refreshJobs(); renderTab();
    } catch (e) { err.textContent = errText(e); st.busy = false; confirm.disabled = false; back.disabled = false; confirm.textContent = 'Try again'; }
  });
  body.append(h('div', { class: 'scroll pad' }, h('h2', { text: 'Review Ironwood transaction' }), h('div', { class: 'card review' },
    line('Mode', snap.mode), line('Network', NETWORK_LABEL[snap.network]), line('To', snap.destination, 'addr-text'),
    line('Amount', `${formatZat(snap.amount)} ${tk}`, 'big-line'), line('Exact network fee', `${formatZat(snap.fee, 5)} ${tk}`),
    line('Total deducted', `${formatZat(snap.amount + snap.fee)} ${tk}`, 'big-line'), snap.request.memo ? line('Memo', snap.request.memo) : null),
    h('p', { class: 'muted small', text: 'Halo 2 took about 32 s warm (45 s including first-time setup) on the test host. It continues if this popup closes. Check Activity for status.' }), err, h('div', { class: 'row' }, back, confirm)));
}

function renderJob(body, st) {
  const j = st.job ?? S.ironwoodJobs.find((x) => x.id === st.jobId);
  const labels = { proving: 'Proving locally…', broadcasting: 'Broadcasting…', unconfirmed: 'Broadcast outcome unconfirmed — verify txid on chain', sent: 'Transaction sent', failed: 'Failed', broadcast_mismatch: 'Broadcast txid mismatch — verify manually' };
  body.append(h('div', { class: 'scroll pad' }, h('h2', { text: 'Ironwood transfer' }),
    h('div', { class: `banner ${['failed','unconfirmed','broadcast_mismatch'].includes(j?.status) ? 'warn' : 'ok'}`, text: labels[j?.status] ?? 'Checking job status…' }),
    j?.error ? h('div', { class: 'error', text: j.error }) : null,
    j?.txid ? h('div', { class: 'card' }, h('div', { class: 'muted small', text: 'Transaction ID' }), h('div', { class: 'mono addr-text', text: j.txid }), j.gatewayTxid && j.gatewayTxid !== j.txid ? h('div', { class: 'banner warn', text: `Gateway txid: ${j.gatewayTxid}` }) : null) : null,
    h('div', { class: 'row' }, j?.txid ? h('button', { class: 'secondary', type: 'button', text: 'Copy txid', onclick: () => copyText(j.txid, 'Transaction ID copied') }) : null,
      h('button', { class: 'primary', type: 'button', text: 'Activity', onclick: () => switchTab('activity') }),
      h('button', { class: 'secondary', type: 'button', text: 'New send', onclick: () => { st.busy = false; st.view = 'form'; st.job = null; st.jobId = null; st.mode = 'transparent'; st.to = ''; st.amount = ''; st.memo = ''; renderTab(); } }))));
}

function renderDone(body, st) {
  const r = st.result;
  body.append(h('div', { class: 'scroll pad' },
    h('div', { class: 'card success' },
      h('div', { class: 'big-check', text: '✓' }),
      h('h2', { text: 'Transaction broadcast' }),
      h('div', { class: 'muted small', text: 'Transaction ID' }),
      h('div', { class: 'mono addr-text', text: r.txid }),
      r.txidMatches ? null : h('div', { class: 'banner warn', text: 'Gateway returned a different txid than expected. Verify the transaction on a node.' }),
      h('div', { class: 'muted small', text: `Fee ${formatZat(r.fee, 5)} ${ticker()}. It will show as pending until mined.` })),
    h('div', { class: 'row' },
      h('button', { class: 'secondary big', type: 'button', text: 'Copy txid', onclick: () => copyText(r.txid, 'Transaction ID copied') }),
      h('button', { class: 'primary big', type: 'button', text: 'Done', onclick: () => { st.view = 'form'; st.result = null; renderTab(); loadUtxos().then(updateSendPreview); } }))));
}

// ---------------------------------------------------------------- tab: settings
function tabSettings(body) {
  const net = S.settings.network;
  const p = PRESETS[net];
  const urlInput = h('input', { type: 'url', class: 'mono', value: gatewayUrl(), placeholder: net === 'custom' ? 'https://wallet-api.example.org' : p.defaultUrl, spellcheck: 'false', autocomplete: 'off', 'aria-label': 'Gateway URL' });
  const msg = h('div', { class: 'hint' });
  const save = async () => {
    const raw = urlInput.value.trim();
    const n = normalizeGatewayUrl(raw);
    if (!n.ok) { msg.textContent = n.error; msg.className = 'hint bad'; return; }
    S.settings.urls[net] = n.url;
    S.epoch++;
    clearShieldedView(); S.send = null;
    await saveSettings();
    S.health = null; S.balance = null; S.txs = null; S.utxosResp = null; S.conn = 'connecting';
    msg.textContent = 'Saved. Connecting…'; msg.className = 'hint ok';
    urlInput.value = n.url;
    updateStatus();
    refresh();
  };
  body.append(h('div', { class: 'scroll pad' },
    h('h2', { text: 'Settings' }),
    h('div', { class: 'card' },
      h('div', { class: 'card-title', text: `Gateway URL — ${p.label}` }),
      urlInput, msg,
      h('p', { class: 'muted small', text: 'Allowed: https://… or http://127.0.0.1 / http://localhost. The wallet refuses to use a gateway whose /v1/health network does not match.' }),
      h('div', { class: 'row' },
        net !== 'custom' ? h('button', { class: 'secondary', type: 'button', text: 'Reset default', onclick: () => { urlInput.value = p.defaultUrl; save(); } }) : null,
        h('button', { class: 'primary', type: 'button', text: 'Save', onclick: save }))),
    h('div', { class: 'card' },
      h('div', { class: 'card-title', text: 'Testnet-0 Reward Claim' }),
      h('p', { class: 'muted small', text: 'Bind your Testnet-0 tm… address to a brand-new Mainnet address without reusing your Testnet seed.' }),
      h('button', { class: 'secondary', type: 'button', text: 'Sign Testnet-0 Claim…', onclick: openClaimSignDialog }),
      h('button', { class: 'secondary', type: 'button', text: 'Verify Claim JSON…', onclick: openClaimVerifyDialog })),
    h('div', { class: 'card' },
      h('div', { class: 'card-title', text: 'Security' }),
      h('p', { class: 'muted small', text: 'Auto-locks after 15 minutes of inactivity.' }),
      h('div', { class: 'stack tight' },
        h('button', { class: 'secondary', type: 'button', text: 'Show recovery phrase (24 words)…', onclick: revealDialog }),
        h('button', { class: 'secondary', type: 'button', text: '🔒 Lock wallet now', onclick: () => lockWallet('manual') }))),
    h('div', { class: 'muted small center', text: `Nulrix Wallet v${VERSION} · keys never leave this device` })));
}

function openClaimSignDialog() {
  if (!S.session?.phrase) { toast('Unlock wallet to sign a claim'); return; }
  let testnetAddress;
  try { testnetAddress = S.core.deriveAccount(S.session.phrase, 'testnet0', ACCOUNT_INDEX).address; }
  catch { toast('Could not derive Testnet-0 address'); return; }
  const destination = h('input', { type: 'text', autocomplete: 'off', spellcheck: 'false', placeholder: 'Mainnet payout address (t1…, tex1… or u1…)', 'aria-label': 'Mainnet payout address' });
  const kind = h('span', { class: 'hint', text: 'Address type: —' });
  const error = h('div', { class: 'error', role: 'alert' });
  const snapshot = h('input', { type: 'text', autocomplete: 'off', spellcheck: 'false', placeholder: '64 lowercase hex characters', 'aria-label': 'Snapshot SHA-256' });
  const sign = h('button', { class: 'primary', type: 'button', text: 'Sign Claim', disabled: true });
  const output = h('div', {});
  const validateFields = () => {
    const v = destination.value.trim();
    let valid = false; let k = '';
    try {
      if (/^(?:t1|tex1|u1)/.test(v)) { k = S.core.addressKind(v, 'mainnet'); valid = ['p2pkh', 'tex', 'shielded'].includes(k); }
    } catch { valid = false; }
    kind.textContent = `Address type: ${valid ? k : (v ? 'invalid' : '—')}`;
    if (v && !valid) error.textContent = 'Wrong network or invalid Mainnet payout address.';
    const hashValid = /^[0-9a-f]{64}$/.test(snapshot.value);
    if ((!v || valid) && snapshot.value && !hashValid) error.textContent = 'Snapshot SHA-256 must be 64 lowercase hex characters.';
    return valid && hashValid;
  };
  const update = () => {
    error.textContent = ''; clear(output);
    sign.disabled = !validateFields();
  };
  destination.addEventListener('input', update); snapshot.addEventListener('input', update);
  sign.addEventListener('click', () => {
    sign.disabled = true; error.textContent = ''; clear(output);
    try {
      const receipt = S.core.signTestnetClaim(S.session.phrase, ACCOUNT_INDEX, destination.value.trim(), snapshot.value);
      const json = JSON.stringify(receipt, null, 2);
      const checked = S.core.verifyTestnetClaim(json);
      if (checked?.valid !== true) throw new Error('Local verification failed; receipt withheld.');
      output.append(h('div', { class: 'hint ok', text: 'Verified locally ✓' }),
        h('textarea', { class: 'mono', value: json, readOnly: true, rows: '8', 'aria-label': 'Signed claim receipt JSON' }),
        h('button', { class: 'secondary', type: 'button', text: 'Copy JSON', onclick: () => copyText(json, 'Claim JSON copied') }));
    } catch (e) { error.textContent = errText(e); }
    sign.disabled = !validateFields();
  });
  openModal('Sign Testnet-0 Claim', [
    h('p', { class: 'warn-box', text: 'A valid signature shows control of the Testnet-0 key and binds the addresses; it does not prove snapshot eligibility, payout-address ownership, or seed independence. Generate a fresh Mainnet seed separately and paste only its address. Never restore this Testnet seed for Mainnet funds.' }),
    field('Testnet-0 transparent address (read-only)', h('input', { type: 'text', value: testnetAddress, readOnly: true, class: 'mono', 'aria-label': 'Testnet-0 transparent address' })),
    field('Mainnet payout address', destination, kind),
    field('Published snapshot SHA-256', snapshot, h('span', { text: 'Paste snapshot_sha256 from the published immutable Testnet-0 rewards snapshot.' })),
    error, sign, output,
  ]);
}

function openClaimVerifyDialog() {
  const input = h('textarea', { class: 'mono', rows: '7', placeholder: 'Paste claim receipt JSON', 'aria-label': 'Claim receipt JSON' });
  const status = h('div', { role: 'status' });
  const verify = h('button', { class: 'primary', type: 'button', text: 'Verify offline' });
  verify.addEventListener('click', () => {
    clear(status);
    try {
      const result = S.core.verifyTestnetClaim(input.value);
      if (result?.valid !== true) throw new Error('Signature or receipt validation failed.');
      status.append(h('div', { class: 'hint ok', text: 'Signature verified locally. Eligibility and payout-address ownership are not established.' }),
        h('p', { text: `Testnet address: ${result.testnet_address}` }),
        h('p', { text: `Mainnet address: ${result.mainnet_address}` }),
        h('p', { text: `Kind: ${result.mainnet_address_kind}` }),
        h('p', { text: `Snapshot: ${result.snapshot_sha256}` }));
    } catch (e) { status.append(h('div', { class: 'error', role: 'alert', text: errText(e) })); }
  });
  openModal('Verify Claim JSON', [input, verify, status]);
}

function revealDialog() {
  const pw = h('input', { type: 'password', autocomplete: 'current-password', placeholder: 'Enter your password', 'aria-label': 'Password' });
  const err = h('div', { class: 'error', role: 'alert' });
  const btn = h('button', { class: 'primary', type: 'submit', text: 'Show phrase' });
  const holder = h('div', {});
  let timer = null;
  const form = h('form', { class: 'stack' },
    h('p', { class: 'warn-box', text: 'Make sure nobody is watching your screen. Never type these words into a website or share them.' }),
    pw, err, btn);
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    btn.disabled = true; err.textContent = '';
    try {
      const phrase = await unlockVault(pw.value, storage); // re-verify password against the vault
      pw.value = '';
      clear(holder);
      holder.append(wordGrid(phrase), h('div', { class: 'hint', text: 'Hides automatically in 60 seconds.' }));
      form.hidden = true;
      timer = setTimeout(closeModal, REVEAL_MS);
    } catch (ex) {
      err.textContent = ex instanceof VaultError && ex.code === 'bad-password' ? 'Wrong password.' : errText(ex);
      btn.disabled = false;
    }
  });
  openModal('Recovery phrase', [form, holder, h('button', { class: 'secondary', type: 'button', text: 'Close', onclick: closeModal })], {
    onClose: () => { clearTimeout(timer); clear(holder); },
  });
}

// ---------------------------------------------------------------- boot
async function boot() {
  try {
    S.settings = sanitizeSettings(await storage.get(SETTINGS_KEY));
    S.core = await loadCore();
    S.hasVault = await hasVault(storage);
    S.route = S.hasVault ? 'lock' : 'welcome';
    render();
  } catch (e) {
    S.route = 'fatal';
    clear(root);
    root.append(h('div', { class: 'screen center' },
      h('h2', { text: 'Wallet core failed to load' }),
      h('p', { class: 'muted', text: errText(e) }),
      h('p', { class: 'muted small', text: 'Reinstall the extension (the wasm/ folder must be present).' })));
  }
}

boot();
