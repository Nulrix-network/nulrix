// Nulrix Testnet-0 dashboard. Zero dependencies, no CDN, no HTML-string sinks:
// every node is created with createElement/createElementNS and filled via textContent.
// Pure helpers are exported for tests; the bootstrap at the bottom only runs in a browser.

export const TARGET_SPACING = 15;
export const REFRESH_SECS = 10;
export const STALE_TIP_SECS = 300;
export const EPOCH_BLOCKS_DEFAULT = 16384;
export const MAGIC_FALLBACK = '544e4302';
export const P2P_SEEDS = ['dnsseed.testnet.nulrix.org:28233', 'seed1.testnet.nulrix.org:28233', 'seed2.testnet.nulrix.org:28233'];
export const DEFAULT_STRATUM_HOST = 'pool.testnet.nulrix.org:3333';
export const SVG_NS = 'http://www.w3.org/2000/svg';
export const DASH = '-';
export const REQUIRED_IDS = [
  'net-badge', 'stage-label', 'health-pill', 'health-detail', 'refresh-countdown', 'refresh-btn',
  'search-form', 'search-input', 'search-error', 'error-banner',
  'kpi-height', 'kpi-height-sub', 'kpi-epoch', 'kpi-epoch-sub', 'epoch-bar', 'epoch-bar-fill',
  'kpi-diff', 'kpi-diff-sub', 'kpi-speed', 'kpi-speed-sub', 'kpi-avg', 'kpi-avg-sub',
  'kpi-iron', 'kpi-iron-sub',
  'seed-list', 'chart-spacing', 'chart-diff', 'blocks-body', 'blocks-status', 'connect-list',
  'modal', 'modal-title', 'modal-body', 'modal-close', 'modal-backdrop', 'footer-updated', 'footer-build',
  'tab-overview', 'tab-pools', 'tab-rewards', 'overview-view', 'pools-view', 'rewards-view',
  'pools-summary', 'pools-body', 'pools-empty',
  'reward-total', 'reward-dev-share', 'miner-copy', 'miner-command',
  'pool-status', 'pool-age', 'pool-workers', 'pool-speed', 'pool-diff', 'pool-blocks', 'pool-host', 'rewards-filter',
  'track-a-summary', 'track-a-warning', 'track-a-body', 'track-a-empty', 'track-a-meta', 'track-b-summary', 'track-b-slots', 'track-b-entries', 'track-c-summary', 'track-c-slots', 'track-c-entries',
];

// ---------- value helpers ----------

export function num(v) {
  if (typeof v === 'number') return Number.isFinite(v) ? v : null;
  if (typeof v === 'string' && /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/.test(v.trim())) {
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

export function fmtInt(v) {
  const n = num(v);
  return n === null ? DASH : Math.trunc(n).toLocaleString('en-US');
}

const trimFixed = (x, d) => String(Number(x.toFixed(d)));

export function fmtCompact(v, digits = 2) {
  const n = num(v);
  if (n === null) return DASH;
  const a = Math.abs(n);
  if (a >= 1e15) return n.toExponential(2);
  for (const [d, s] of [[1e12, 'T'], [1e9, 'G'], [1e6, 'M'], [1e3, 'K']]) {
    if (a >= d) return trimFixed(n / d, digits) + s;
  }
  return trimFixed(n, digits);
}

export function fmtRate(v) {
  const n = num(v);
  if (n === null || n < 0) return DASH;
  for (const [d, p] of [[1e9, 'G'], [1e6, 'M'], [1e3, 'K']]) {
    if (n >= d) return `${(n / d).toFixed(2)} ${p} nonces/s`;
  }
  return `${n.toFixed(n < 10 ? 2 : 0)} nonces/s`;
}

export function fmtDuration(secs) {
  const n = num(secs);
  if (n === null) return DASH;
  const s = Math.max(0, Math.round(n));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
}

export function fmtAgo(secs) {
  const n = num(secs);
  if (n === null) return DASH;
  if (n < 1) return 'just now';
  return `${fmtDuration(n)} ago`;
}

/** Unix seconds -> "YYYY-MM-DD HH:MM:SS UTC". */
export function fmtTime(unix) {
  const n = num(unix);
  if (n === null) return DASH;
  const d = new Date(n * 1000);
  if (!Number.isFinite(d.getTime())) return DASH;
  return d.toISOString().slice(0, 19).replace('T', ' ') + ' UTC';
}

export function fmtBytes(v) {
  const n = num(v);
  if (n === null || n < 0) return DASH;
  return n < 1024 ? `${Math.trunc(n)} B` : `${(n / 1024).toFixed(2)} KiB`;
}

export function fmtSecs(v) {
  const n = num(v);
  return n === null ? DASH : `${trimFixed(n, 1)} s`;
}

export function shortHash(h, head = 8, tail = 6) {
  if (typeof h !== 'string' || h === '') return DASH;
  return h.length <= head + tail + 1 ? h : `${h.slice(0, head)}…${h.slice(-tail)}`;
}

const HEX64 = /^[0-9a-fA-F]{64}$/;
export const isHash = (s) => typeof s === 'string' && HEX64.test(s);
const isZeroHash = (s) => isHash(s) && /^0+$/.test(s);

/** Client-side guard before anything is put in a URL path. */
export function validateQuery(raw) {
  const q = String(raw ?? '').trim();
  if (q === '') return { ok: false, error: 'Enter a height, block hash, txid or address.' };
  if (q.length > 128) return { ok: false, error: 'Query is too long.' };
  if (!/^[A-Za-z0-9]+$/.test(q)) return { ok: false, error: 'Only letters and digits are allowed.' };
  return { ok: true, q };
}

const SEED_STATUS = {
  synced: ['SYNCED', 'ok'],
  lagging: ['LAGGING', 'warn'],
  diverged: ['DIVERGED', 'bad'],
  offline: ['OFFLINE', 'bad'],
};
/** Unknown statuses fail closed (warn, never "ok"). Class names come from a fixed whitelist. */
export function seedStatusView(status) {
  return Object.prototype.hasOwnProperty.call(SEED_STATUS, status) ? SEED_STATUS[status] : ['UNKNOWN', 'warn'];
}

/** Overall pill: fetch failure/old tip -> STALE (or IDLE when nodes synced and 0 active workers), any diverged seed -> DIVERGED, then LAGGING/SYNCED. */
export function computeHealth(overview, error, nowSec, activeWorkers = null) {
  if (error) return { state: 'stale', label: 'STALE', detail: overview ? 'refresh failing - data may be old' : 'API unreachable' };
  if (!overview) return { state: 'stale', label: 'STALE', detail: 'loading…' };
  const seeds = Array.isArray(overview.seeds) ? overview.seeds : [];
  if (seeds.some((s) => s && s.status === 'diverged')) {
    return { state: 'diverged', label: 'DIVERGED', detail: 'a seed disagrees with this node' };
  }
  const tip = num(overview.tip_time);
  if (tip !== null) {
    const age = nowSec - tip;
    if (age > STALE_TIP_SECS) {
      const allSynced = seeds.length > 0 && seeds.every((s) => s && s.status === 'synced');
      const workers = num(activeWorkers ?? overview.active_workers);
      if (allSynced && workers === 0) {
        return {
          state: 'idle',
          label: 'IDLE',
          detail: `Idle / waiting for hash (nodes synced, last block ${fmtDuration(age)} ago)`,
        };
      }
      return { state: 'stale', label: 'STALE', detail: `tip is ${fmtDuration(age)} old` };
    }
    if (!seeds.length || seeds.some((s) => !s || !['synced', 'lagging'].includes(s.status))) {
      return { state: 'stale', label: 'STALE', detail: 'seed status unavailable' };
    }
    if (seeds.some((s) => s.status === 'lagging')) {
      return { state: 'lagging', label: 'LAGGING', detail: 'a seed is more than two blocks apart' };
    }
    return { state: 'synced', label: 'SYNCED', detail: `tip ${fmtDuration(Math.max(0, age))} old` };
  }
  return { state: 'stale', label: 'STALE', detail: 'no tip time' };
}

export function formatBuildFooter(b) {
  if (!b || typeof b !== 'object') return '';
  const version = typeof b.version === 'string' && b.version ? b.version : 'unknown';
  const commit = typeof b.git_commit === 'string' && b.git_commit ? b.git_commit : 'unknown';
  const sha = typeof b.binary_sha256 === 'string' && /^[0-9a-fA-F]{64}$/.test(b.binary_sha256)
    ? b.binary_sha256.slice(0, 12).toLowerCase()
    : 'none';
  return `api v${version} · ${commit} · sha256:${sha}`;
}

export function viewFromLocation(loc) {
  const path = String(loc?.pathname || '');
  const hash = String(loc?.hash || '');
  if (path === '/pools' || path === '/pools/' || hash === '#pools') return 'pools';
  if (path === '/rewards' || path === '/rewards/' || hash === '#rewards') return 'rewards';
  return 'overview';
}

export function epochInfo(ov) {
  const total = num(ov.epoch_blocks) ?? EPOCH_BLOCKS_DEFAULT;
  const offset = num(ov.epoch_block_offset);
  const frac = offset === null || total <= 0 ? null : Math.min(1, Math.max(0, offset / total));
  return { epoch: num(ov.epoch), total, offset, toNext: num(ov.blocks_to_next_epoch), frac };
}

// ---------- DOM helpers (HTML strings are never parsed) ----------

export function el(doc, tag, opts = {}, children = []) {
  const e = doc.createElement(tag);
  if (opts.cls) e.setAttribute('class', opts.cls);
  if (opts.text !== undefined) e.textContent = String(opts.text);
  if (opts.attrs) for (const [k, v] of Object.entries(opts.attrs)) e.setAttribute(k, String(v));
  for (const c of children) if (c) e.append(c);
  return e;
}

function svgEl(doc, tag, attrs = {}, text) {
  const e = doc.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, String(v));
  if (text !== undefined) e.textContent = String(text);
  return e;
}

const clear = (node) => node.replaceChildren();

// ---------- charts ----------

/**
 * Inline SVG line chart. points: [{height, ...}], key: numeric field. Points are sorted
 * chronologically by height; null/invalid values leave gaps rather than zeros.
 */
export function buildChart(doc, points, { key, target = null, label, fmtY = fmtCompact, max = 120, zeroBase = false }) {
  const pts = (Array.isArray(points) ? points : [])
    .map((p) => (p && typeof p === 'object' ? { h: num(p.height), v: num(p[key]), t: num(p.time) } : null))
    .filter((p) => p && p.h !== null)
    .sort((a, b) => a.h - b.h)
    .slice(-max);
  const valid = pts.filter((p) => p.v !== null);
  if (valid.length < 2) return el(doc, 'p', { cls: 'empty muted', text: 'Not enough data yet.' });

  const W = 640; const H = 220; const L = 58; const R = 12; const T = 12; const B = 28;
  let lo = Math.min(...valid.map((p) => p.v));
  let hi = Math.max(...valid.map((p) => p.v));
  if (target !== null) { lo = Math.min(lo, target); hi = Math.max(hi, target); }
  if (zeroBase) lo = 0;
  if (hi === lo) { const pad = Math.abs(hi) * 0.05 || 1; lo -= pad; hi += pad; } else {
    const pad = (hi - lo) * 0.08;
    hi += pad; if (!zeroBase) lo -= pad;
  }
  const hMin = pts[0].h; const hMax = pts[pts.length - 1].h;
  const x = (h) => (hMax === hMin ? (L + W - R) / 2 : L + ((h - hMin) / (hMax - hMin)) * (W - L - R));
  const y = (v) => T + (1 - (v - lo) / (hi - lo)) * (H - T - B);
  const f = (n) => n.toFixed(1);

  const svg = svgEl(doc, 'svg', { viewBox: `0 0 ${W} ${H}`, class: 'chart-svg', role: 'img', 'aria-label': label, preserveAspectRatio: 'xMidYMid meet' });
  svg.append(svgEl(doc, 'title', {}, label));
  for (let i = 0; i <= 3; i++) {
    const v = lo + ((hi - lo) * i) / 3;
    svg.append(svgEl(doc, 'line', { class: 'grid', x1: L, x2: W - R, y1: f(y(v)), y2: f(y(v)) }));
    svg.append(svgEl(doc, 'text', { class: 'axis', x: L - 6, y: f(y(v) + 4), 'text-anchor': 'end' }, fmtY(v)));
  }
  svg.append(svgEl(doc, 'text', { class: 'axis', x: L, y: H - 8, 'text-anchor': 'start' }, `#${fmtInt(hMin)}`));
  svg.append(svgEl(doc, 'text', { class: 'axis', x: W - R, y: H - 8, 'text-anchor': 'end' }, `#${fmtInt(hMax)}`));
  if (target !== null) {
    svg.append(svgEl(doc, 'line', { class: 'target', x1: L, x2: W - R, y1: f(y(target)), y2: f(y(target)) }));
    svg.append(svgEl(doc, 'text', { class: 'axis target-label', x: W - R - 4, y: f(y(target) - 4), 'text-anchor': 'end' }, `${target} s target`));
  }
  let d = ''; let pen = false;
  for (const p of pts) {
    if (p.v === null) { pen = false; continue; }
    d += `${pen ? 'L' : 'M'}${f(x(p.h))} ${f(y(p.v))} `;
    pen = true;
  }
  svg.append(svgEl(doc, 'path', { class: 'series', d: d.trim() }));
  for (const p of valid) {
    const c = svgEl(doc, 'circle', { class: 'dot', cx: f(x(p.h)), cy: f(y(p.v)), r: 2 });
    c.append(svgEl(doc, 'title', {}, `#${fmtInt(p.h)}: ${fmtY(p.v)}`));
    svg.append(c);
  }
  return svg;
}

// ---------- API client ----------

export class ApiError extends Error {
  constructor(kind, message, status = 0) { super(message); this.kind = kind; this.status = status; }
}

const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

export class Api {
  constructor(base, fetchImpl, { timeoutMs = 8000 } = {}) {
    this.base = String(base || '').replace(/\/+$/, '');
    this.fetch = fetchImpl;
    this.timeoutMs = timeoutMs;
  }

  async getJson(path) {
    const ctl = typeof AbortController === 'function' ? new AbortController() : null;
    const timer = ctl ? setTimeout(() => ctl.abort(), this.timeoutMs) : null;
    let res;
    try {
      res = await this.fetch(this.base + path, {
        method: 'GET', headers: { accept: 'application/json' }, credentials: 'omit',
        cache: 'no-store', redirect: 'error', signal: ctl ? ctl.signal : undefined,
      });
    } catch (e) {
      throw new ApiError('network', e && e.name === 'AbortError' ? 'Request timed out.' : 'Network error.');
    } finally {
      if (timer) clearTimeout(timer);
    }
    let body = null;
    try { body = await res.json(); } catch { body = null; }
    if (!res.ok) {
      const msg = isObj(body) && typeof body.error === 'string' ? body.error.slice(0, 200) : `HTTP ${res.status}`;
      throw new ApiError('http', msg, res.status);
    }
    if (!isObj(body)) throw new ApiError('shape', 'Unexpected response from the API.');
    return body;
  }

  async overview() {
    const b = await this.getJson('/v1/network/overview');
    if (num(b.height) === null) throw new ApiError('shape', 'Overview is missing height.');
    return b;
  }

  async recent(limit = 20, chart = 120) {
    const b = await this.getJson(`/v1/blocks/recent?limit=${Math.trunc(limit)}&chart=${Math.trunc(chart)}`);
    if (!Array.isArray(b.blocks) || !Array.isArray(b.chart)) throw new ApiError('shape', 'Recent blocks response malformed.');
    return b;
  }

  async rewards() {
    const b = await this.getJson('/v1/rewards/leaderboard');
    if (!isObj(b.program) || !isObj(b.pool) || !isObj(b.track_a) || !isObj(b.track_b) || !isObj(b.track_c) || !Array.isArray(b.track_a.rows)) throw new ApiError('shape', 'Rewards response malformed.');
    return b;
  }

  async pools() {
    const b = await this.getJson('/v1/pools');
    if (!Array.isArray(b.pools)) throw new ApiError('shape', 'Pools response malformed.');
    return b;
  }

  async build() {
    const b = await this.getJson('/v1/build');
    if (typeof b.service !== 'string' || typeof b.version !== 'string') throw new ApiError('shape', 'Build info malformed.');
    return b;
  }

  search(q) { return this.getJson(`/v1/search/${encodeURIComponent(q)}`); }
}

// ---------- view builders ----------

export function buildSeedCard(doc, seed, nowSec) {
  const [text, cls] = seedStatusView(seed.status);
  const title = [typeof seed.node_id === 'string' ? seed.node_id : 'unknown', typeof seed.region === 'string' && seed.region ? seed.region : null].filter(Boolean).join(' · ');
  const stat = (k, v, extraCls) => el(doc, 'div', { cls: 'seed-stat' }, [el(doc, 'span', { cls: 'muted small', text: k }), el(doc, 'span', { cls: `mono ${extraCls || ''}`.trim(), text: v })]);
  const seen = num(seed.last_seen_sec);
  const hash = el(doc, 'span', { cls: 'mono', text: shortHash(seed.best_hash) });
  if (typeof seed.best_hash === 'string') hash.setAttribute('title', seed.best_hash);
  return el(doc, 'article', { cls: `card seed seed-${cls}` }, [
    el(doc, 'header', { cls: 'row between' }, [
      el(doc, 'h3', { cls: 'seed-title', text: title }),
      el(doc, 'span', { cls: `pill ${cls}`, text }),
    ]),
    stat('Height', fmtInt(seed.height)),
    el(doc, 'div', { cls: 'seed-stat' }, [el(doc, 'span', { cls: 'muted small', text: 'Best hash' }), hash]),
    stat('Peers', fmtInt(seed.connections)),
    stat('Last seen', seen === null ? 'never' : fmtAgo(seen)),
  ]);
}

const KV_LABELS = {
  asert_difficulty: 'ASERT difficulty', txid: 'TxID', blockhash: 'Block hash', previous_hash: 'Previous hash',
  is_coinbase: 'Coinbase', tx_count: 'Transactions', size_bytes: 'Size', spacing_secs: 'Spacing',
};
const labelFor = (k) => KV_LABELS[k] ?? (k.charAt(0).toUpperCase() + k.slice(1).replace(/_/g, ' '));

function fmtGeneric(key, v) {
  if (v === null || v === undefined) return DASH;
  if (typeof v === 'boolean') return v ? 'yes' : 'no';
  if (typeof v === 'number') return key.endsWith('_zat') ? `${fmtInt(v)} zat` : (key === 'time' ? fmtTime(v) : fmtInt(v));
  if (typeof v === 'string') return v;
  let s; try { s = JSON.stringify(v); } catch { s = '[unrenderable]'; }
  return s.length > 500 ? `${s.slice(0, 500)}…` : s;
}

/**
 * Detail view for block / tx / address / shielded_address results. `nav(query)` loads another
 * search result (used for previous-hash and txid links).
 */
export function buildDetail(doc, data, { nav, nowSec }) {
  const root = el(doc, 'div', { cls: 'detail' });
  const kind = typeof data.kind === 'string' ? data.kind : 'unknown';
  const dl = el(doc, 'dl', { cls: 'kv' });
  const row = (label, value, { mono = false, link = null } = {}) => {
    let dd;
    if (link) {
      dd = el(doc, 'dd', { cls: 'mono break' }, [el(doc, 'button', { cls: 'link mono', text: value, attrs: { type: 'button', title: `Open ${link}` } })]);
      dd.children[0].addEventListener('click', () => nav(link));
    } else {
      dd = el(doc, 'dd', { cls: mono ? 'mono break' : '', text: value });
    }
    dl.append(el(doc, 'dt', { text: label }), dd);
  };

  if (kind === 'shielded_address') {
    root.append(el(doc, 'p', { cls: 'note', text: typeof data.note === 'string' ? data.note : 'Shielded addresses are private on-chain.' }));
    return root;
  }

  let heading;
  let txids = null;
  if (kind === 'block') {
    heading = `Block ${fmtInt(data.height)}`;
    row('Height', fmtInt(data.height));
    row('Hash', typeof data.hash === 'string' ? data.hash : DASH, { mono: true });
    const prev = data.previous_hash;
    if (typeof prev === 'string' && isHash(prev) && !isZeroHash(prev)) row('Previous hash', prev, { link: prev });
    else row('Previous hash', DASH);
    const t = num(data.time);
    row('Time', t === null ? DASH : `${fmtTime(t)} (${fmtAgo(nowSec - t)})`);
    row('Spacing', fmtSecs(data.spacing_secs));
    row('Transactions', fmtInt(data.tx_count));
    row('Size', fmtBytes(data.size_bytes));
    row('Bits', typeof data.bits === 'string' ? data.bits : fmtGeneric('bits', data.bits), { mono: true });
    const diff = num(data.asert_difficulty);
    row('ASERT difficulty', diff === null ? DASH : `${fmtInt(diff)} (${fmtCompact(diff)})`);
    row('Ironwood actions', fmtInt(data.ironwood_actions));
    if (data.version !== undefined) row('Header version', fmtInt(data.version));
    if (data.merkle_root !== undefined) row('Merkle root', isHash(data.merkle_root) ? data.merkle_root : DASH, { mono: true });
    if (data.nonce !== undefined) row('Nonce', isHash(data.nonce) ? data.nonce : DASH, { mono: true });
    txids = data.txids;
  } else if (kind === 'tx' || kind === 'address') {
    heading = kind === 'tx' ? 'Transaction' : 'Address';
    const skip = new Set(['kind', 'txids']);
    for (const [k, v] of Object.entries(data)) {
      if (skip.has(k)) continue;
      if ((k === 'blockhash') && isHash(v)) row(labelFor(k), v, { link: v });
      else row(labelFor(k), fmtGeneric(k, v), { mono: typeof v === 'string' });
    }
    txids = data.txids;
  } else {
    heading = 'Result';
    for (const [k, v] of Object.entries(data)) row(labelFor(k), fmtGeneric(k, v), { mono: typeof v === 'string' });
  }
  root.append(dl);

  if (Array.isArray(txids)) {
    const list = txids.filter(isHash);
    const total = num(data.tx_count);
    const caption = total !== null && total > list.length ? `Transactions (first ${list.length} of ${fmtInt(total)})` : `Transactions (${list.length})`;
    root.append(el(doc, 'h3', { cls: 'sub', text: caption }));
    if (list.length === 0) root.append(el(doc, 'p', { cls: 'muted small', text: 'No transactions listed.' }));
    else {
      const ul = el(doc, 'ul', { cls: 'txlist' });
      for (const id of list) {
        const b = el(doc, 'button', { cls: 'link mono', text: id, attrs: { type: 'button', title: 'Open transaction' } });
        b.addEventListener('click', () => nav(id));
        ul.append(el(doc, 'li', {}, [b]));
      }
      root.append(ul);
    }
  }
  root.heading = heading;
  return root;
}

// ---------- application ----------

export function createApp({ doc, win, fetchImpl, now = () => Date.now() / 1000 }) {
  const $ = (id) => {
    const e = doc.getElementById(id);
    if (!e) throw new Error(`missing element #${id}`);
    return e;
  };
  const r = {}; for (const id of REQUIRED_IDS) r[id] = $(id);
  const origin = (win && win.location && win.location.origin && win.location.origin !== 'null') ? win.location.origin : '';
  const api = new Api(origin, fetchImpl);
  const st = {
    overview: null, ovError: null, recent: null, recentError: null,
    countdown: REFRESH_SECS, inFlight: false, seq: 0, lastOk: null,
    blocksSig: null, spacingSig: '', diffSig: '', connectSig: '', ageCells: [], lastFocus: null, timer: null,
    view: 'overview', rewards: null, rewardsError: null, rewardSort: 'work', rewardAsc: false,
    pools: null, poolsError: null, build: null,
  };

  function setText(id, text) { r[id].textContent = text; }

  function renderHealth() {
    const pool = st.rewards?.pool;
    const activeWorkers = pool && pool.status === 'online' ? num(pool.active_workers) : null;
    const h = computeHealth(st.overview, st.ovError, now(), activeWorkers);
    r['health-pill'].textContent = h.label;
    r['health-pill'].setAttribute('class', `pill big ${h.state === 'synced' ? 'ok' : h.state === 'diverged' ? 'bad' : 'warn'}`);
    r['health-detail'].textContent = h.detail;
  }

  function renderKpis(ov) {
    setText('kpi-height', fmtInt(ov.height));
    setText('kpi-height-sub', typeof ov.best_block_hash === 'string' ? shortHash(ov.best_block_hash) : DASH);
    const ep = epochInfo(ov);
    setText('kpi-epoch', ep.epoch === null ? DASH : `Epoch ${fmtInt(ep.epoch)}`);
    setText('kpi-epoch-sub', ep.offset === null ? DASH
      : `${fmtInt(ep.offset)} / ${fmtInt(ep.total)} (${ep.frac === null ? DASH : (ep.frac * 100).toFixed(2) + '%'})${ep.toNext === null ? '' : ` · ${fmtInt(ep.toNext)} to next`}`);
    r['epoch-bar-fill'].style.width = `${((ep.frac ?? 0) * 100).toFixed(2)}%`;
    r['epoch-bar'].setAttribute('aria-valuenow', String(Math.round((ep.frac ?? 0) * 100)));
    const diff = num(ov.asert_difficulty);
    setText('kpi-diff', fmtCompact(diff));
    r['kpi-diff'].setAttribute('title', diff === null ? '' : fmtInt(diff));
    setText('kpi-diff-sub', typeof ov.bits === 'string' ? `bits ${ov.bits}` : DASH);
    setText('kpi-speed', fmtRate(ov.est_nonces_per_s));
    setText('kpi-speed-sub', 'estimated, difficulty ÷ 15 s');
    const avg = num(ov.avg_block_time_60);
    setText('kpi-avg', avg === null ? DASH : `${avg.toFixed(1)} s`);
    const target = num(ov.target_spacing_secs) ?? TARGET_SPACING;
    if (avg === null) setText('kpi-avg-sub', `target ${target} s · 60 blocks`);
    else {
      const dev = ((avg - target) / target) * 100;
      setText('kpi-avg-sub', `target ${target} s · ${dev >= 0 ? '+' : '−'}${Math.abs(dev).toFixed(1)}% (60 blk)`);
    }
    r['kpi-avg'].setAttribute('class', `kpi-value${avg !== null && Math.abs(avg - target) / target > 0.25 ? ' warn' : ''}`);
    setText('kpi-iron', fmtInt(ov.ironwood_tree_size));
    setText('kpi-iron-sub', typeof ov.ironwood_root_hex === 'string' ? `root ${shortHash(ov.ironwood_root_hex)}` : 'shielded notes');
    setText('net-badge', 'Nulrix Testnet-0');
    setText('stage-label', typeof ov.stage_label === 'string' ? ov.stage_label : '');
  }

  function renderSeeds(ov) {
    const seeds = Array.isArray(ov.seeds) ? ov.seeds.filter(isObj) : [];
    clear(r['seed-list']);
    if (seeds.length === 0) r['seed-list'].append(el(doc, 'p', { cls: 'muted', text: 'No seed heartbeats registered yet.' }));
    for (const s of seeds) r['seed-list'].append(buildSeedCard(doc, s, now()));
  }

  function renderCharts(rec) {
    const sp = rec.chart.map((p) => `${p?.height}:${p?.spacing_secs}`).join(',');
    if (sp !== st.spacingSig) {
      st.spacingSig = sp;
      clear(r['chart-spacing']);
      r['chart-spacing'].append(buildChart(doc, rec.chart, { key: 'spacing_secs', target: TARGET_SPACING, label: 'Block spacing, seconds', fmtY: (v) => `${Math.round(v)} s`, zeroBase: true }));
    }
    const df = rec.chart.map((p) => `${p?.height}:${p?.asert_difficulty}`).join(',');
    if (df !== st.diffSig) {
      st.diffSig = df;
      clear(r['chart-diff']);
      r['chart-diff'].append(buildChart(doc, rec.chart, { key: 'asert_difficulty', label: 'ASERT difficulty', fmtY: fmtCompact }));
    }
  }

  function updateAges() {
    for (const { cell, time } of st.ageCells) cell.textContent = fmtAgo(now() - time);
  }

  function renderBlocks(rec) {
    const blocks = rec.blocks.filter(isObj).sort((a, b) => (num(b.height) ?? 0) - (num(a.height) ?? 0));
    const sig = blocks.map((b) => b.hash).join(',');
    if (sig === st.blocksSig) { updateAges(); return; }
    st.blocksSig = sig;
    st.ageCells = [];
    clear(r['blocks-body']);
    r['blocks-status'].textContent = blocks.length === 0 ? 'No blocks yet.' : '';
    for (const b of blocks) {
      const tr = el(doc, 'tr', { cls: 'clickable', attrs: { tabindex: 0, role: 'button', 'aria-label': `Open block ${fmtInt(b.height)}` } });
      const age = el(doc, 'td', { cls: 'muted' });
      const t = num(b.time);
      if (t !== null) { age.textContent = fmtAgo(now() - t); st.ageCells.push({ cell: age, time: t }); age.setAttribute('title', fmtTime(t)); } else age.textContent = DASH;
      const hashCell = el(doc, 'td', { cls: 'mono hide-sm', text: shortHash(b.hash, 10, 8) });
      tr.append(
        el(doc, 'td', { cls: 'mono strong', text: fmtInt(b.height) }), age, hashCell,
        el(doc, 'td', { cls: 'num', text: fmtInt(b.tx_count) }),
        el(doc, 'td', { cls: 'num hide-sm', text: fmtSecs(b.spacing_secs) }),
        el(doc, 'td', { cls: 'num hide-sm', text: fmtBytes(b.size_bytes) }),
        el(doc, 'td', { cls: 'num', text: fmtInt(b.ironwood_actions) }),
      );
      const open = () => { if (typeof b.hash === 'string') showDetail(b.hash); };
      tr.addEventListener('click', open);
      tr.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); open(); } });
      r['blocks-body'].append(tr);
    }
  }

  function connectRows(ov) {
    const magic = typeof ov?.magic_hex === 'string' && /^[0-9a-fA-F]{8}$/.test(ov.magic_hex) ? ov.magic_hex.toLowerCase() : MAGIC_FALLBACK;
    const genesis = isHash(ov?.genesis_hash) ? ov.genesis_hash : null;
    return [
      ['Wallet v0.2 gateway URL', origin || '(open over http/https)', origin || null],
      ...P2P_SEEDS.map((s, i) => [`P2P seed ${i + 1}`, s, s]),
      ['Genesis hash', genesis || 'loading…', genesis],
      ['Network magic', `TNC\\x02 (${magic})`, magic],
    ];
  }

  async function copyText(text, btn) {
    const orig = btn.textContent;
    let ok = false;
    try {
      if (win.navigator && win.navigator.clipboard && win.navigator.clipboard.writeText) { await win.navigator.clipboard.writeText(text); ok = true; }
    } catch { ok = false; }
    if (!ok) {
      try {
        const ta = doc.createElement('textarea');
        ta.value = text; ta.setAttribute('readonly', ''); ta.setAttribute('class', 'offscreen');
        doc.body.append(ta); ta.select();
        ok = !!doc.execCommand('copy');
        ta.remove();
      } catch { ok = false; }
    }
    btn.textContent = ok ? 'Copied ✓' : 'Copy failed';
    win.setTimeout(() => { btn.textContent = orig; }, 1500);
    return ok;
  }

  function renderConnect(ov) {
    const rows = connectRows(ov);
    const sig = JSON.stringify(rows);
    if (sig === st.connectSig) return;
    st.connectSig = sig;
    clear(r['connect-list']);
    for (const [label, shown, copy] of rows) {
      const btn = el(doc, 'button', { cls: 'btn small', text: 'Copy', attrs: { type: 'button', 'aria-label': `Copy ${label}` } });
      if (copy) btn.addEventListener('click', () => copyText(copy, btn)); else btn.disabled = true;
      r['connect-list'].append(el(doc, 'div', { cls: 'connect-row' }, [
        el(doc, 'div', { cls: 'connect-main' }, [el(doc, 'span', { cls: 'muted small', text: label }), el(doc, 'span', { cls: 'mono break', text: shown })]),
        btn,
      ]));
    }
  }

  const exactWork = (v) => typeof v === 'string' && /^\d+$/.test(v) ? BigInt(v) : 0n;
  const zatDisplay = (v) => { try { return `${(Number(BigInt(v)) / 100_000_000).toLocaleString('en-US', { maximumFractionDigits: 8 })} NLRX`; } catch { return DASH; } };
  function renderRewardEntries(track, slotsId, entriesId, summaryId) {
    const root = st.rewards[track];
    setText(summaryId, `Budget ${fmtInt(root.budget_tnc)} NLRX`); clear($(slotsId)); clear($(entriesId));
    for (const slot of (Array.isArray(root.slots) ? root.slots : [])) $(slotsId).append(el(doc, 'p', { cls: 'slot-line', text: `${slot.label || slot.id || 'Slot'}: ${fmtInt(slot.used)}/${fmtInt(slot.capacity)} used · ${fmtInt(slot.remaining)} remaining${Number.isSafeInteger(slot.reward_tnc) ? ` · ${fmtInt(slot.reward_tnc)} NLRX each` : ''}` }));
    for (const item of (Array.isArray(root.entries) ? root.entries : [])) {
      const tr = el(doc, 'tr');
      tr.append(el(doc, 'td', { text: item.category || '' }), el(doc, 'td', { cls: 'break', text: [item.label, item.address].filter(Boolean).join(' · ') }), el(doc, 'td', { text: `${fmtCompact(item.reward_tnc)} NLRX` }));
      $(entriesId).append(tr);
    }
    if (track === 'track_c') $(summaryId).textContent += ` · Bug bounty remaining ${fmtInt(root.bug_bounty_remaining_tnc)} NLRX`;
  }

  function renderRewards(data = st.rewards) {
    if (!data) return;
    const p = data.pool || {}, a = data.track_a || {};
    const status = ['online', 'stale', 'offline'].includes(p.status) ? p.status : 'offline';
    setText('pool-status', status.toUpperCase()); setText('pool-age', `Snapshot age ${p.age_sec === null ? DASH : `${fmtInt(p.age_sec)} s`}${status === 'online' ? '' : ` · ${status} data`}`);
    setText('pool-workers', fmtInt(p.active_workers)); setText('pool-speed', fmtRate(p.est_nonces_per_s));
    setText('pool-diff', typeof p.share_diff === 'string' && /^\d+(\.\d+)?$/.test(p.share_diff) ? p.share_diff : DASH);
    setText('pool-blocks', fmtInt(p.blocks_mainchain)); setText('pool-host', typeof p.stratum_host === 'string' ? p.stratum_host : DEFAULT_STRATUM_HOST);
    setText('reward-total', `${fmtInt(data.program.total_tnc)} NLRX`); setText('reward-dev-share', `${num(data.program.dev_fund_year_one_percent) ?? DASH}%`);
    const host = typeof p.stratum_host === 'string' && /^[A-Za-z0-9.:[\]-]+$/.test(p.stratum_host) ? p.stratum_host : DEFAULT_STRATUM_HOST;
    setText('miner-command', `./tensorhash_miner --stratum ${host} --worker 'YOUR_TM_ADDRESS.rig1' --streams 4`);
    const rows = Array.isArray(a.rows) ? a.rows.filter(isObj) : [], total = exactWork(a.total_non_team_work);
    const query = String(r['rewards-filter'].value || '').trim().toLowerCase();
    const ranks = new Map(rows.map((row, i) => [row.address, i + 1]));
    const filtered = rows.filter((x) => String(x.address || '').toLowerCase().includes(query));
    const score = (x) => {
      if (st.rewardSort === 'address') return String(x.address || '');
      if (st.rewardSort === 'work') return exactWork(x.work);
      if (st.rewardSort === 'reward') return exactWork(x.est_tnc_zat);
      if (st.rewardSort === 'speed') return num(x.est_nonces_per_s_15m) ?? -1;
      if (st.rewardSort === 'rigs') return num(x.active_workers) ?? -1;
      const pct = total > 0n ? Number(exactWork(x.work)) / Number(total) : 0;
      return st.rewardSort === 'sqrt' ? Math.sqrt(pct) : pct;
    };
    filtered.sort((x, y) => { const v = st.rewardSort === 'address' ? score(x).localeCompare(score(y)) : (score(x) < score(y) ? -1 : score(x) > score(y) ? 1 : 0); return v * (st.rewardAsc ? 1 : -1); });
    clear(r['track-a-body']);
    filtered.forEach((x) => {
      const work = exactWork(x.work), pct = total > 0n ? Number(work) / Number(total) : 0;
      const reward = Number(exactWork(x.est_tnc_zat)) / 100_000_000;
      const cells = [fmtInt(ranks.get(x.address)), String(x.address || ''), work.toLocaleString('en-US'), `${(pct * 100).toFixed(4)}%`, Math.sqrt(Number(work)).toLocaleString('en-US', { maximumFractionDigits: 4 }), fmtRate(x.est_nonces_per_s_15m), fmtInt(x.active_workers), `${reward.toLocaleString('en-US', { maximumFractionDigits: 8 })} NLRX${reward >= (num(a.cap_tnc) ?? 1325) ? ' · CAP' : ''}`];
      const tr = el(doc, 'tr'); cells.forEach((value, index) => tr.append(el(doc, 'td', { cls: index === 1 ? 'mono break' : 'num', text: value }))); r['track-a-body'].append(tr);
    });
    r['track-a-empty'].hidden = filtered.length > 0;
    setText('track-a-summary', `${fmtInt(rows.length)} addresses · ${fmtInt(a.qualified_count)} qualified · ${zatDisplay(a.allocated_tnc_zat)} allocated of ${fmtInt(a.budget_tnc ?? 13250)} NLRX · ${zatDisplay(a.unallocated_tnc_zat)} unallocated`);
    const warnings = [];
    if ((num(a.qualified_count) ?? rows.length) < 10) warnings.push('Fewer than 10 testers currently qualify.');
    if (status !== 'online') warnings.push(`Pool snapshot is ${status}; estimates may be stale or unavailable.`);
    if ((num(a.qualified_count) ?? 0) > rows.length) warnings.push('Only the leading rows are shown; totals and the snapshot hash cover every qualifying address.');
    setText('track-a-warning', warnings.join(' ')); r['track-a-warning'].hidden = warnings.length === 0;
    setText('track-a-meta', `Window ${fmtTime(a.window_start_utc)} to ${fmtTime(a.window_end_utc)} · excluded ${fmtInt(a.excluded_addresses_count)} addresses, work ${typeof a.excluded_work === 'string' ? a.excluded_work : DASH} · snapshot ${typeof a.snapshot_sha256 === 'string' ? a.snapshot_sha256 : DASH}`);
    renderRewardEntries('track_b', 'track-b-slots', 'track-b-entries', 'track-b-summary'); renderRewardEntries('track_c', 'track-c-slots', 'track-c-entries', 'track-c-summary');
  }

  function renderBuild(data = st.build) {
    if (!data) {
      r['footer-build'].hidden = true;
      r['footer-build'].textContent = '';
      return;
    }
    r['footer-build'].textContent = formatBuildFooter(data);
    r['footer-build'].setAttribute('title', 'Click to view full gateway build attestation JSON');
    r['footer-build'].hidden = false;
  }

  async function loadBuild() {
    try {
      st.build = await api.build();
      renderBuild();
    } catch {
      renderBuild(null);
    }
  }

  function showBuildModal() {
    if (!st.build) return;
    openModal('Gateway Build Attestation');
    clear(r['modal-body']);
    const jsonText = JSON.stringify(st.build, null, 2);
    const copyBtn = el(doc, 'button', { cls: 'btn small', text: 'Copy JSON', attrs: { type: 'button' } });
    copyBtn.addEventListener('click', () => copyText(jsonText, copyBtn));
    r['modal-body'].append(
      el(doc, 'div', { cls: 'detail' }, [
        el(doc, 'div', { cls: 'row between' }, [
          el(doc, 'span', { cls: 'muted small', text: 'Verify binary_sha256 against the published release manifest.' }),
          copyBtn,
        ]),
        el(doc, 'pre', { cls: 'mono break note build-json', text: jsonText }),
      ]),
    );
  }

  function renderPools(data = st.pools) {
    if (!data) return;
    const rows = Array.isArray(data.pools) ? data.pools.filter(isObj) : [];
    const days = num(data.window_days) ?? 7;
    const blocks = num(data.window_blocks) ?? 40320;
    const parts = [`${fmtInt(days)}d window (${fmtInt(blocks)} blocks)`];
    if (num(data.tip_height) !== null) parts.push(`tip #${fmtInt(data.tip_height)}`);
    if (data.indexing) parts.push('indexing…');
    if (num(data.updated_at_utc) !== null) parts.push(`updated ${fmtTime(data.updated_at_utc)}`);
    setText('pools-summary', parts.join(' · '));

    clear(r['pools-body']);
    for (const p of rows) {
      const nameWrap = el(doc, 'div', { cls: 'pool-name' }, [
        el(doc, 'span', { cls: 'strong', text: typeof p.name === 'string' ? p.name : (p.id || DASH) }),
        p.official ? el(doc, 'span', { cls: 'pill ok', text: 'OFFICIAL' }) : null,
      ]);

      const stratumCell = el(doc, 'td');
      const endpoints = [
        ['TCP', typeof p.stratum_tcp === 'string' && p.stratum_tcp ? p.stratum_tcp : null],
        ['TLS', typeof p.stratum_tls === 'string' && p.stratum_tls ? p.stratum_tls : null],
      ].filter(([, ep]) => ep !== null);
      if (endpoints.length === 0) {
        stratumCell.textContent = DASH;
      } else {
        for (const [proto, ep] of endpoints) {
          const copyBtn = el(doc, 'button', {
            cls: 'btn small',
            text: 'Copy',
            attrs: { type: 'button', 'aria-label': `Copy ${proto} Stratum for ${p.name || p.id || 'pool'}` },
          });
          copyBtn.addEventListener('click', () => copyText(ep, copyBtn));
          stratumCell.append(el(doc, 'div', { cls: 'stratum-item' }, [
            el(doc, 'span', { cls: 'muted small', text: proto }),
            el(doc, 'span', { cls: 'mono break', text: ep }),
            copyBtn,
          ]));
        }
      }

      const fee = num(p.fee_pct);
      const feeText = fee === null ? DASH : `${trimFixed(fee, 2)}%`;

      const blocksTd = el(doc, 'td', { cls: 'num mono', text: fmtInt(p.blocks_7d) });

      const lastTd = el(doc, 'td', { cls: 'num mono' });
      const lastH = num(p.last_block_height);
      if (lastH !== null) {
        const hStr = String(Math.trunc(lastH));
        const btn = el(doc, 'button', {
          cls: 'link mono',
          text: `#${fmtInt(lastH)}`,
          attrs: { type: 'button', title: `Open block ${hStr}` },
        });
        btn.addEventListener('click', () => showDetail(hStr));
        lastTd.append(btn);
        const lt = num(p.last_block_time);
        if (lt !== null) lastTd.append(el(doc, 'div', { cls: 'muted small', text: fmtAgo(now() - lt) }));
      } else {
        lastTd.textContent = DASH;
      }

      const addrTd = el(doc, 'td', { cls: 'mono' });
      if (typeof p.coinbase_address === 'string' && p.coinbase_address) {
        const addrBtn = el(doc, 'button', {
          cls: 'link mono',
          text: shortHash(p.coinbase_address, 10, 8),
          attrs: { type: 'button', title: p.coinbase_address },
        });
        addrBtn.addEventListener('click', () => showDetail(p.coinbase_address));
        addrTd.append(addrBtn);
      } else {
        addrTd.textContent = DASH;
      }

      const active = p.status === 'active';
      const statusTd = el(doc, 'td', {}, [
        el(doc, 'span', { cls: `pill ${active ? 'ok' : 'warn'}`, text: active ? 'ACTIVE' : 'NO BLOCKS IN 7D' }),
      ]);

      const tr = el(doc, 'tr', {}, [
        el(doc, 'td', {}, [nameWrap]),
        stratumCell,
        el(doc, 'td', { cls: 'num mono', text: feeText }),
        blocksTd,
        lastTd,
        addrTd,
        statusTd,
      ]);
      r['pools-body'].append(tr);
    }

    r['pools-empty'].hidden = rows.length > 0;
    if (rows.length === 0) {
      r['pools-empty'].textContent = data.indexing
        ? 'Indexing on-chain pool blocks…'
        : 'No pools registered yet.';
    }
  }

  async function refreshPools() {
    try {
      st.pools = await api.pools();
      st.poolsError = null;
      renderPools();
    } catch (e) {
      st.poolsError = e;
      if (!st.pools) {
        r['pools-empty'].hidden = false;
        r['pools-empty'].textContent = `Pools unavailable: ${e && e.message ? e.message : 'request failed'}`;
      }
    }
  }

  function setView(view, updateUrl = true) {
    st.view = view === 'rewards' ? 'rewards' : view === 'pools' ? 'pools' : 'overview';
    r['overview-view'].hidden = st.view !== 'overview';
    r['pools-view'].hidden = st.view !== 'pools';
    r['rewards-view'].hidden = st.view !== 'rewards';
    r['tab-overview'].setAttribute('aria-current', '');
    r['tab-pools'].setAttribute('aria-current', '');
    r['tab-rewards'].setAttribute('aria-current', '');
    $(st.view === 'rewards' ? 'tab-rewards' : st.view === 'pools' ? 'tab-pools' : 'tab-overview').setAttribute('aria-current', 'page');
    if (updateUrl && win.history && win.history.pushState) {
      const target = st.view === 'rewards' ? '/#rewards' : st.view === 'pools' ? '/#pools' : '/';
      win.history.pushState({}, '', target);
    }
    if (st.view === 'rewards') refreshRewards();
    if (st.view === 'pools') refreshPools();
  }
  async function refreshRewards() {
    try { st.rewards = await api.rewards(); st.rewardsError = null; renderRewards(); renderHealth(); }
    catch (e) { st.rewardsError = e; if (!st.rewards) { setText('track-a-warning', `Rewards unavailable: ${e.message || 'request failed'}`); r['track-a-warning'].hidden = false; } }
  }

  async function loadPoolStatus() {
    try {
      st.rewards = await api.rewards();
      st.rewardsError = null;
      renderHealth();
    } catch {
      // Optional on overview; fail closed to standard STALE pill if pool snapshot is unavailable.
    }
  }

  function setBanner(msg) {
    r['error-banner'].hidden = !msg;
    r['error-banner'].textContent = msg || '';
  }

  async function refresh() {
    if (st.inFlight) return;
    st.inFlight = true;
    r['refresh-btn'].disabled = true;
    const jobs = [api.overview(), api.recent(20, 120)];
    if (st.view === 'rewards') jobs.push(refreshRewards());
    if (st.view === 'pools') jobs.push(refreshPools());
    const [ov, rec] = await Promise.allSettled(jobs);
    if (ov.status === 'fulfilled') { st.overview = ov.value; st.ovError = null; } else st.ovError = ov.reason;
    if (rec.status === 'fulfilled') { st.recent = rec.value; st.recentError = null; } else st.recentError = rec.reason;
    if (st.overview) { renderKpis(st.overview); renderSeeds(st.overview); }
    renderConnect(st.overview);
    if (st.recent) { renderCharts(st.recent); renderBlocks(st.recent); }
    else r['blocks-status'].textContent = st.recentError ? 'Could not load recent blocks.' : 'Loading…';
    const err = st.ovError || st.recentError;
    setBanner(err ? `Update failed: ${err.message || 'unknown error'} Showing last known data.` : '');
    if (!err) { st.lastOk = now(); r['footer-updated'].textContent = `Updated ${fmtTime(st.lastOk)}`; }
    renderHealth();
    st.countdown = REFRESH_SECS;
    r['refresh-countdown'].textContent = `${st.countdown} s`;
    r['refresh-btn'].disabled = false;
    st.inFlight = false;
  }

  function tick() {
    if (doc.hidden) return;
    st.countdown -= 1;
    if (st.countdown <= 0) { refresh(); return; }
    r['refresh-countdown'].textContent = `${st.countdown} s`;
    renderHealth();
    updateAges();
  }

  // ----- modal / search -----

  function openModal(title) {
    st.lastFocus = doc.activeElement || null;
    r['modal-title'].textContent = title;
    r.modal.hidden = false;
    doc.body.classList.toggle('modal-open', true);
    r['modal-close'].focus();
  }

  function closeModal() {
    st.seq += 1;
    r.modal.hidden = true;
    doc.body.classList.toggle('modal-open', false);
    if (st.lastFocus && typeof st.lastFocus.focus === 'function') st.lastFocus.focus();
  }

  async function showDetail(query) {
    const v = validateQuery(query);
    if (!v.ok) { r['search-error'].textContent = v.error; r['search-error'].hidden = false; return; }
    r['search-error'].hidden = true;
    const my = ++st.seq;
    openModal('Loading…');
    clear(r['modal-body']);
    r['modal-body'].append(el(doc, 'p', { cls: 'muted', text: 'Loading…' }));
    try {
      const data = await api.search(v.q);
      if (my !== st.seq) return;
      const view = buildDetail(doc, data, { nav: showDetail, nowSec: now() });
      r['modal-title'].textContent = view.heading || 'Result';
      clear(r['modal-body']);
      r['modal-body'].append(view);
    } catch (e) {
      if (my !== st.seq) return;
      r['modal-title'].textContent = 'Search';
      clear(r['modal-body']);
      const msg = e instanceof ApiError && e.status === 404 ? 'Not found.'
        : e instanceof ApiError && e.status === 429 ? 'Rate limited - try again in a moment.'
          : `Search failed: ${e && e.message ? e.message : 'unknown error'}`;
      r['modal-body'].append(el(doc, 'p', { cls: 'error', text: msg }));
    }
  }

  function start() {
    setView(viewFromLocation(win.location), false);
    r['tab-overview'].addEventListener('click', (e) => { e.preventDefault(); setView('overview'); });
    r['tab-pools'].addEventListener('click', (e) => { e.preventDefault(); setView('pools'); });
    r['tab-rewards'].addEventListener('click', (e) => { e.preventDefault(); setView('rewards'); });
    r['footer-build'].addEventListener('click', showBuildModal);
    if (win.addEventListener) {
      win.addEventListener('popstate', () => setView(viewFromLocation(win.location), false));
      win.addEventListener('hashchange', () => setView(viewFromLocation(win.location), false));
    }
    r['rewards-filter'].addEventListener('input', () => renderRewards());
    for (const key of ['rank', 'address', 'work', 'percent', 'sqrt', 'speed', 'rigs', 'reward']) {
      const b = doc.getElementById(`sort-${key}`); if (!b) continue;
      b.addEventListener('click', () => { st.rewardAsc = st.rewardSort === key ? !st.rewardAsc : key === 'address'; st.rewardSort = key; renderRewards(); });
    }
    r['miner-copy'].addEventListener('click', () => copyText(r['miner-command'].textContent, r['miner-copy']));
    r['search-form'].addEventListener('submit', (e) => {
      e.preventDefault();
      const v = validateQuery(r['search-input'].value);
      if (!v.ok) { r['search-error'].textContent = v.error; r['search-error'].hidden = false; return; }
      showDetail(v.q);
    });
    r['refresh-btn'].addEventListener('click', () => { refresh(); });
    r['modal-close'].addEventListener('click', closeModal);
    r['modal-backdrop'].addEventListener('click', closeModal);
    doc.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !r.modal.hidden) closeModal(); });
    doc.addEventListener('visibilitychange', () => { if (!doc.hidden) refresh(); });
    renderConnect(null);
    loadBuild();
    loadPoolStatus();
    refresh();
    st.timer = win.setInterval(tick, 1000);
  }

  return { start, refresh, refreshRewards, refreshPools, loadBuild, setView, tick, showDetail, showBuildModal, closeModal, copyText, state: st, api, refs: r };
}

if (typeof document !== 'undefined' && typeof window !== 'undefined' && !globalThis.__TC_DASH_TEST__) {
  createApp({ doc: document, win: window, fetchImpl: window.fetch.bind(window) }).start();
}
