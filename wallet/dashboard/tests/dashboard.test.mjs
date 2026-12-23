import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { makeDoc, FElement, findByText, allTags } from './fake-dom.mjs';

globalThis.__TC_DASH_TEST__ = true; // keep app.js from booting
const A = await import('../app.js');

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const HTML = readFileSync(join(root, 'index.html'), 'utf8');
const JS = readFileSync(join(root, 'app.js'), 'utf8');
const CSS = readFileSync(join(root, 'style.css'), 'utf8');

const H = (c) => c.repeat(64);
const NOW = 1_766_390_000;
const XSS = '<img src=x onerror=alert(1)>';

// ---------- fixtures ----------
const overview = (over = {}) => ({
  network: 'testnet0', stage_label: 'Testnet-0 / rc3', magic_hex: '544e4302', genesis_hash: 'bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20',
  height: 12345, best_block_hash: H('a'), tip_time: NOW - 9, epoch: 0, epoch_blocks: 16384, epoch_block_offset: 12345,
  blocks_to_next_epoch: 4039, target_spacing_secs: 15, avg_block_time_60: 14.8, bits: '1e00ffff', asert_difficulty: 25_500_000,
  est_nonces_per_s: 1_700_000, ironwood_tree_size: 321, ironwood_root_hex: H('c'),
  seeds: [
    { node_id: 'seed1-us', region: 'US - Virginia', height: 12344, best_hash: H('b'), connections: 4, last_seen_sec: 7, status: 'synced' },
    { node_id: 'seed2-eu', region: 'EU - Paris', height: 12345, best_hash: H('a'), connections: 6, last_seen_sec: 2, status: 'synced' },
  ],
  cached_at_utc: '2026-12-22T08:30:00Z', ...over,
});

const mkBlocks = (n, top = 12345) => Array.from({ length: n }, (_, i) => ({
  height: top - i, hash: (top - i).toString(16).padStart(64, '0'), time: NOW - 9 - i * 15, spacing_secs: 15, tx_count: 1 + (i % 3),
  ironwood_actions: i % 2, size_bytes: 2048 + i, bits: '1e00ffff', asert_difficulty: 25_000_000 + i,
}));
const chartPts = (n, top = 12345) => Array.from({ length: n }, (_, i) => ({ height: top - n + 1 + i, time: NOW - (n - i) * 15, spacing_secs: 10 + (i % 11), asert_difficulty: 25_000_000 + i * 1000 }));
const recent = (over = {}) => ({ blocks: mkBlocks(20), chart: chartPts(120), ...over });

const blockDetail = (over = {}) => ({
  kind: 'block', height: 12345, hash: H('a'), time: NOW - 9, spacing_secs: 14, tx_count: 3, bits: '1e00ffff', asert_difficulty: 25_500_000,
  txids: [H('1'), H('2'), H('3')], size_bytes: 3072, ironwood_actions: 5, previous_hash: H('9'), ...over,
});

function mockFetch(routes) {
  const log = [];
  const f = async (url, init = {}) => {
    const u = new URL(url, 'https://t.example');
    log.push({ path: u.pathname + u.search, init });
    for (const [re, fn] of routes) {
      if (re.test(u.pathname + u.search)) {
        const r = await fn(u);
        if (r instanceof Error) throw r;
        const status = r.status ?? 200;
        return { ok: status >= 200 && status < 300, status, json: async () => { if (r.raw !== undefined) throw new SyntaxError('bad json'); return r.body; } };
      }
    }
    return { ok: false, status: 404, json: async () => ({ error: 'not found' }) };
  };
  f.log = log;
  return f;
}

function boot(routes, { now = () => NOW } = {}) {
  const doc = makeDoc(HTML);
  const timers = [];
  const win = {
    location: { origin: 'https://testnet.example' },
    navigator: { clipboard: { writes: [], async writeText(t) { this.writes.push(t); } } },
    setTimeout: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
    setInterval: (fn, ms) => { timers.push({ fn, ms, interval: true }); return timers.length; },
  };
  const fetchImpl = mockFetch(routes);
  const app = A.createApp({ doc, win, fetchImpl, now });
  return { doc, win, fetchImpl, app, timers, r: app.refs };
}
const okRoutes = (extra = []) => [
  ...extra,
  [/\/v1\/network\/overview/, () => ({ body: overview() })],
  [/\/v1\/blocks\/recent/, () => ({ body: recent() })],
];
const tick = () => new Promise((r) => setImmediate(r));

// ---------- helpers ----------
test('num / fmtInt / fmtCompact tolerate null and strings', () => {
  assert.equal(A.num(5), 5); assert.equal(A.num('25500000'), 25500000); assert.equal(A.num(null), null);
  assert.equal(A.num(NaN), null); assert.equal(A.num('abc'), null); assert.equal(A.num(undefined), null);
  assert.equal(A.fmtInt(16384), '16,384'); assert.equal(A.fmtInt(null), '-');
  assert.equal(A.fmtCompact(25_500_000), '25.5M'); assert.equal(A.fmtCompact(17), '17');
  assert.equal(A.fmtCompact(16_777_472), '16.78M'); assert.equal(A.fmtCompact(null), '-');
  assert.match(A.fmtCompact(1e20), /e\+20$/);
});

test('fmtRate scales to M nonces/s and handles null', () => {
  assert.equal(A.fmtRate(1_700_000), '1.70 M nonces/s');
  assert.equal(A.fmtRate(2_500), '2.50 K nonces/s');
  assert.equal(A.fmtRate(3e9), '3.00 G nonces/s');
  assert.equal(A.fmtRate(null), '-');
  assert.equal(A.fmtRate(-1), '-');
});

test('time helpers: unix seconds -> UTC, durations, ago, bytes', () => {
  assert.equal(A.fmtTime(1766390000), '2025-12-22 07:53:20 UTC');
  assert.equal(A.fmtTime(null), '-'); assert.equal(A.fmtTime(1e20), '-');
  assert.equal(A.fmtDuration(59), '59 s'); assert.equal(A.fmtDuration(125), '2m 5s');
  assert.equal(A.fmtDuration(3700), '1h 1m'); assert.equal(A.fmtDuration(90000), '1d 1h');
  assert.equal(A.fmtAgo(-5), 'just now'); assert.equal(A.fmtAgo(30), '30 s ago');
  assert.equal(A.fmtBytes(512), '512 B'); assert.equal(A.fmtBytes(3072), '3.00 KiB'); assert.equal(A.fmtBytes(null), '-');
  assert.equal(A.fmtSecs(15), '15 s'); assert.equal(A.fmtSecs(null), '-');
});

test('shortHash', () => {
  assert.equal(A.shortHash(H('a')), 'aaaaaaaa…aaaaaa');
  assert.equal(A.shortHash('abc'), 'abc'); assert.equal(A.shortHash(null), '-'); assert.equal(A.shortHash(''), '-');
});

test('validateQuery accepts heights/hashes/addresses and rejects path tricks', () => {
  for (const ok of ['0', '12345', H('f'), 'tmABC123', 'utest1qqq']) assert.equal(A.validateQuery(ok).ok, true, ok);
  assert.equal(A.validateQuery('  42  ').q, '42');
  for (const bad of ['', '   ', '../x', 'a/b', 'a b', 'a?b=1', '%2e', 'x#y', 'a'.repeat(129), '<script>', null, undefined]) assert.equal(A.validateQuery(bad).ok, false, String(bad));
});

test('seed status: known statuses mapped, unknown fail closed, class whitelist', () => {
  assert.deepEqual(A.seedStatusView('synced'), ['SYNCED', 'ok']);
  assert.deepEqual(A.seedStatusView('lagging'), ['LAGGING', 'warn']);
  assert.deepEqual(A.seedStatusView('diverged'), ['DIVERGED', 'bad']);
  assert.deepEqual(A.seedStatusView('offline'), ['OFFLINE', 'bad']);
  assert.deepEqual(A.seedStatusView('"><script>'), ['UNKNOWN', 'warn']);
  assert.deepEqual(A.seedStatusView('constructor'), ['UNKNOWN', 'warn']);
  assert.deepEqual(A.seedStatusView(undefined), ['UNKNOWN', 'warn']);
});

test('computeHealth: SYNCED / LAGGING / DIVERGED / STALE / IDLE (0 active workers)', () => {
  assert.equal(A.computeHealth(overview(), null, NOW).label, 'SYNCED');
  assert.equal(A.computeHealth(overview({ tip_time: NOW - 301 }), null, NOW).label, 'STALE');
  assert.equal(A.computeHealth(overview({ tip_time: NOW - 301 }), null, NOW, 1).label, 'STALE');
  const idle = A.computeHealth(overview({ tip_time: NOW - 3600 }), null, NOW, 0);
  assert.equal(idle.state, 'idle');
  assert.equal(idle.label, 'IDLE');
  assert.match(idle.detail, /Idle \/ waiting for hash \(nodes synced, last block 1h 0m ago\)/);
  // Lagging or offline seed must not show IDLE even with 0 workers.
  assert.equal(A.computeHealth(overview({ tip_time: NOW - 3600, seeds: [{ status: 'lagging' }] }), null, NOW, 0).label, 'STALE');
  assert.equal(A.computeHealth(overview({ tip_time: null }), null, NOW).label, 'STALE');
  assert.equal(A.computeHealth(null, new Error('x'), NOW).label, 'STALE');
  assert.equal(A.computeHealth(overview(), new Error('x'), NOW).label, 'STALE');
  assert.equal(A.computeHealth(null, null, NOW).label, 'STALE');
  const div = overview({ seeds: [{ node_id: 's', status: 'diverged' }] });
  assert.equal(A.computeHealth(div, null, NOW).label, 'DIVERGED');
  assert.equal(A.computeHealth(overview({ seeds: [{ status: 'lagging' }, { status: 'offline' }] }), null, NOW).label, 'STALE');
  assert.equal(A.computeHealth(overview({ seeds: [{ status: 'lagging' }, { status: 'synced' }] }), null, NOW).label, 'LAGGING');
});

test('epochInfo: progress toward 16,384, clamps, tolerates nulls', () => {
  const e = A.epochInfo(overview({ epoch_block_offset: 8192 }));
  assert.equal(e.frac, 0.5); assert.equal(e.total, 16384);
  assert.equal(A.epochInfo({ epoch_block_offset: 99999 }).frac, 1);
  const n = A.epochInfo({});
  assert.equal(n.frac, null); assert.equal(n.total, 16384);
});

// ---------- charts ----------
test('chart: chronological left-to-right even if input is reversed, target line, dots', () => {
  const pts = chartPts(30).reverse();
  const svg = A.buildChart(makeDoc(''), pts, { key: 'spacing_secs', target: 15, label: 'spacing', zeroBase: true });
  assert.equal(svg.localName, 'svg');
  assert.equal(svg.namespaceURI, A.SVG_NS);
  const d = svg.find((e) => e.getAttribute('class') === 'series').getAttribute('d');
  const xs = [...d.matchAll(/[ML]([\d.]+) /g)].map((m) => Number(m[1]));
  assert.equal(xs.length, 30);
  assert.deepEqual(xs, [...xs].sort((a, b) => a - b));
  assert.ok(svg.find((e) => e.getAttribute('class') === 'target'));
  assert.match(svg.textContent, /15 s target/);
  assert.equal(svg.walk((e) => e.localName === 'circle').length, 30);
  assert.doesNotMatch(d, /NaN|Infinity/);
  const labels = svg.walk((e) => e.localName === 'text').map((t) => t.textContent);
  assert.ok(labels.includes('#12,316') && labels.includes('#12,345'));
});

test('chart: null values leave gaps, <2 points renders placeholder, caps at 120', () => {
  const pts = chartPts(10); pts[4].spacing_secs = null; pts[0].spacing_secs = null;
  const svg = A.buildChart(makeDoc(''), pts, { key: 'spacing_secs', target: 15, label: 'x' });
  const d = svg.find((e) => e.getAttribute('class') === 'series').getAttribute('d');
  assert.equal((d.match(/M/g) || []).length, 2);
  assert.equal(svg.walk((e) => e.localName === 'circle').length, 8);
  const empty = A.buildChart(makeDoc(''), [{ height: 1, spacing_secs: 5 }], { key: 'spacing_secs', label: 'x' });
  assert.equal(empty.localName, 'p');
  assert.equal(A.buildChart(makeDoc(''), null, { key: 'a', label: 'x' }).localName, 'p');
  const big = A.buildChart(makeDoc(''), chartPts(200), { key: 'asert_difficulty', label: 'x', max: 120 });
  assert.equal(big.walk((e) => e.localName === 'circle').length, 120);
});

test('chart: flat series does not divide by zero', () => {
  const pts = Array.from({ length: 5 }, (_, i) => ({ height: i, asert_difficulty: 17 }));
  const svg = A.buildChart(makeDoc(''), pts, { key: 'asert_difficulty', label: 'x' });
  assert.doesNotMatch(svg.find((e) => e.getAttribute('class') === 'series').getAttribute('d'), /NaN|Infinity/);
});

// ---------- API client ----------
test('Api: paths, safe fetch options, error mapping', async () => {
  const f = mockFetch([
    [/search\/missing/, () => ({ status: 404, body: { error: 'not found' } })],
    [/search\/limited/, () => ({ status: 429, body: {} })],
    [/search\/garbage/, () => ({ status: 200, raw: true })],
    [/search\/arr/, () => ({ body: [1] })],
    [/search\/net/, () => new Error('boom')],
    [/search\//, (u) => ({ body: { kind: 'block', path: u.pathname } })],
    [/overview/, () => ({ body: { nothing: 1 } })],
    [/recent/, () => ({ body: { blocks: {}, chart: [] } })],
  ]);
  const api = new A.Api('https://x.example/', f);
  const r = await api.search('42');
  assert.equal(r.kind, 'block');
  assert.equal(f.log[0].path, '/v1/search/42');
  assert.equal(f.log[0].init.credentials, 'omit'); assert.equal(f.log[0].init.redirect, 'error'); assert.equal(f.log[0].init.cache, 'no-store');
  await api.search('a/b?c'); assert.equal(f.log.at(-1).path, '/v1/search/a%2Fb%3Fc');
  await assert.rejects(api.search('missing'), (e) => e instanceof A.ApiError && e.status === 404 && e.message === 'not found');
  await assert.rejects(api.search('limited'), (e) => e.status === 429);
  await assert.rejects(api.search('garbage'), (e) => e.kind === 'shape' || e.kind === 'http');
  await assert.rejects(api.search('arr'), (e) => e.kind === 'shape');
  await assert.rejects(api.search('net'), (e) => e.kind === 'network');
  await assert.rejects(api.overview(), (e) => e.kind === 'shape');
  await assert.rejects(api.recent(), (e) => e.kind === 'shape');
  await api.recent(20, 120).catch(() => {});
  assert.equal(f.log.at(-1).path, '/v1/blocks/recent?limit=20&chart=120');
});

// ---------- views ----------
test('seed card renders spec fields and treats hostile strings as text', () => {
  const doc = makeDoc('');
  const card = A.buildSeedCard(doc, { node_id: XSS, region: '<b>EU</b>', height: 100, best_hash: H('d'), connections: 3, last_seen_sec: 12, status: '"><svg onload=1>' }, NOW);
  const t = card.textContent;
  assert.ok(t.includes(XSS)); assert.ok(t.includes('<b>EU</b>'));
  assert.ok(t.includes('UNKNOWN')); assert.ok(t.includes('dddddddd…dddddd')); assert.ok(t.includes('12 s ago')); assert.ok(t.includes('100'));
  assert.equal(card.walk((e) => e.localName === 'img' || e.localName === 'svg' || e.localName === 'b').length, 0);
  assert.match(card.getAttribute('class'), /seed-warn/);
  const never = A.buildSeedCard(doc, { node_id: 's', status: 'offline', last_seen_sec: null, height: null, best_hash: null, connections: null }, NOW);
  assert.ok(never.textContent.includes('never')); assert.ok(never.textContent.includes('OFFLINE'));
  assert.match(never.getAttribute('class'), /seed-bad/);
});

test('block detail renders every flat API field', () => {
  const navs = [];
  const v = A.buildDetail(makeDoc(''), blockDetail(), { nav: (q) => navs.push(q), nowSec: NOW });
  const t = v.textContent;
  assert.equal(v.heading, 'Block 12,345');
  for (const s of ['12,345', H('a'), H('9'), '2025-12-22 07:53:11 UTC', '14 s', '3', '3.00 KiB', '1e00ffff', '25,500,000', '25.5M', '5', H('1'), H('2'), H('3')]) assert.ok(t.includes(s), s);
  const buttons = allTags(v, 'button');
  assert.equal(buttons.length, 4);
  buttons[0].dispatch('click'); buttons[1].dispatch('click');
  assert.deepEqual(navs, [H('9'), H('1')]);
});

test('block detail: nulls become dashes; genesis previous hash has no link; hostile text stays text', () => {
  const nav = () => {};
  const v = A.buildDetail(makeDoc(''), blockDetail({ spacing_secs: null, ironwood_actions: null, previous_hash: H('0'), time: null, asert_difficulty: null, size_bytes: null, bits: null, tx_count: 1, txids: [H('1'), XSS, 7] }), { nav, nowSec: NOW });
  assert.equal(allTags(v, 'button').length, 1); // only valid txid
  assert.doesNotMatch(v.textContent, /NaN|undefined|null/);
  assert.ok(!v.textContent.includes(XSS));
  const w = A.buildDetail(makeDoc(''), blockDetail({ hash: XSS }), { nav, nowSec: NOW });
  assert.ok(w.textContent.includes(XSS));
  assert.equal(w.walk((e) => e.localName === 'img').length, 0);
  const m = A.buildDetail(makeDoc(''), blockDetail({ tx_count: 120, txids: Array.from({ length: 50 }, (_, i) => String(i).padStart(64, '0')) }), { nav, nowSec: NOW });
  assert.match(m.textContent, /first 50 of 120/);
});

test('tx / address / shielded detail', () => {
  const navs = [];
  const nav = (q) => navs.push(q);
  const tx = A.buildDetail(makeDoc(''), { kind: 'tx', txid: H('7'), version: 'V7', blockhash: H('8'), height: 5, confirmations: 3, is_coinbase: true, vin_total_zat: 0, vout_total_zat: 1500000000, ironwood_actions_count: 2 }, { nav, nowSec: NOW });
  assert.equal(tx.heading, 'Transaction');
  for (const s of ['V7', 'yes', '1,500,000,000 zat', H('7')]) assert.ok(tx.textContent.includes(s), s);
  allTags(tx, 'button')[0].dispatch('click'); assert.deepEqual(navs, [H('8')]);
  const ad = A.buildDetail(makeDoc(''), { kind: 'address', balance_zat: 5, spendable_zat: 4, immature_zat: 1, txids: [H('4')] }, { nav, nowSec: NOW });
  assert.equal(ad.heading, 'Address'); assert.ok(ad.textContent.includes('5 zat')); assert.equal(allTags(ad, 'button').length, 1);
  const sh = A.buildDetail(makeDoc(''), { kind: 'shielded_address', note: 'Shielded Ironwood addresses are private on-chain.' }, { nav, nowSec: NOW });
  assert.ok(sh.textContent.includes('private on-chain'));
  const unk = A.buildDetail(makeDoc(''), { kind: XSS, foo: { a: 1 } }, { nav, nowSec: NOW });
  assert.equal(unk.heading, 'Result'); assert.ok(unk.textContent.includes('{"a":1}'));
});

// ---------- application ----------
test('refresh populates KPIs, seeds, charts, blocks, connect panel', async () => {
  const { app, r, fetchImpl, doc } = boot(okRoutes());
  await app.refresh();
  assert.deepEqual(fetchImpl.log.map((l) => l.path).sort(), ['/v1/blocks/recent?limit=20&chart=120', '/v1/network/overview']);
  assert.equal(r['kpi-height'].textContent, '12,345');
  assert.equal(r['kpi-epoch'].textContent, 'Epoch 0');
  assert.match(r['kpi-epoch-sub'].textContent, /12,345 \/ 16,384 \(75\.35%\) · 4,039 to next/);
  assert.equal(r['epoch-bar-fill'].style.width, '75.35%');
  assert.equal(r['kpi-diff'].textContent, '25.5M');
  assert.equal(r['kpi-diff'].getAttribute('title'), '25,500,000');
  assert.equal(r['kpi-speed'].textContent, '1.70 M nonces/s');
  assert.equal(r['kpi-avg'].textContent, '14.8 s');
  assert.match(r['kpi-avg-sub'].textContent, /target 15 s · −1\.3%/);
  assert.equal(r['kpi-iron'].textContent, '321');
  assert.equal(r['health-pill'].textContent, 'SYNCED');
  assert.match(r['health-pill'].getAttribute('class'), /ok/);
  assert.equal(r['stage-label'].textContent, 'Testnet-0 / rc3');
  const cards = r['seed-list'].walk((e) => e.localName === 'article');
  assert.equal(cards.length, 2);
  assert.ok(cards[0].textContent.includes('seed1-us · US - Virginia'));
  assert.equal(r['blocks-body'].children.length, 20);
  assert.equal(r['blocks-body'].children[0].children[0].textContent, '12,345'); // newest first
  assert.ok(r['chart-spacing'].find((e) => e.localName === 'svg'));
  assert.ok(r['chart-diff'].find((e) => e.localName === 'svg'));
  assert.equal(r['error-banner'].hidden, true);
  assert.match(r['footer-updated'].textContent, /^Updated /);
  assert.equal(r['refresh-countdown'].textContent, '10 s');
  const rows = r['connect-list'].textContent;
  for (const s of ['https://testnet.example', 'dnsseed.testnet.nulrix.org:28233', 'seed1.testnet.nulrix.org:28233', 'seed2.testnet.nulrix.org:28233', 'bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20', 'TNC\\x02 (544e4302)']) assert.ok(rows.includes(s), s);
  assert.equal(r['net-badge'].textContent, 'Nulrix Testnet-0');
  assert.equal(doc.getElementById('modal').hidden, true);
});

test('null API averages / difficulty / seed fields do not break rendering', async () => {
  const ov = overview({ avg_block_time_60: null, asert_difficulty: null, est_nonces_per_s: null, ironwood_tree_size: null, epoch_block_offset: null, seeds: [] });
  const { app, r } = boot([[/overview/, () => ({ body: ov })], [/recent/, () => ({ body: recent({ blocks: [], chart: chartPts(5).map((p) => ({ ...p, spacing_secs: null, asert_difficulty: null })) }) })]]);
  await app.refresh();
  assert.equal(r['kpi-avg'].textContent, '-'); assert.match(r['kpi-avg-sub'].textContent, /target 15 s/);
  assert.equal(r['kpi-diff'].textContent, '-'); assert.equal(r['kpi-speed'].textContent, '-'); assert.equal(r['kpi-iron'].textContent, '-');
  assert.equal(r['kpi-epoch-sub'].textContent, '-'); assert.equal(r['epoch-bar-fill'].style.width, '0.00%');
  assert.match(r['seed-list'].textContent, /No seed heartbeats/);
  assert.equal(r['blocks-body'].children.length, 0); assert.equal(r['blocks-status'].textContent, 'No blocks yet.');
  assert.match(r['chart-spacing'].textContent, /Not enough data/);
  assert.doesNotMatch(document_text(r), /NaN|undefined/);
});
function document_text(r) { return ['kpi-height', 'kpi-epoch', 'kpi-diff', 'kpi-speed', 'kpi-avg', 'kpi-iron', 'kpi-avg-sub', 'kpi-epoch-sub', 'kpi-diff-sub'].map((k) => r[k].textContent).join('|'); }

test('diverged seed turns pill to DIVERGED; hostile seed strings stay text', async () => {
  const ov = overview({ seeds: [{ node_id: XSS, region: XSS, height: 1, best_hash: H('e'), connections: 1, last_seen_sec: 1, status: 'diverged' }] });
  const { app, r } = boot([[/overview/, () => ({ body: ov })], [/recent/, () => ({ body: recent() })]]);
  await app.refresh();
  assert.equal(r['health-pill'].textContent, 'DIVERGED');
  assert.match(r['health-pill'].getAttribute('class'), /bad/);
  assert.ok(r['seed-list'].textContent.includes(XSS));
  assert.equal(r['seed-list'].walk((e) => e.localName === 'img').length, 0);
});

test('fetch failure -> STALE + banner; recovery clears it; last data kept', async () => {
  let fail = false;
  const { app, r } = boot([[/overview/, () => (fail ? new Error('x') : { body: overview() })], [/recent/, () => (fail ? { status: 500, body: { error: 'boom' } } : { body: recent() })]]);
  await app.refresh();
  fail = true;
  await app.refresh();
  assert.equal(r['health-pill'].textContent, 'STALE');
  assert.equal(r['error-banner'].hidden, false);
  assert.match(r['error-banner'].textContent, /Update failed/);
  assert.equal(r['kpi-height'].textContent, '12,345');
  fail = false;
  await app.refresh();
  assert.equal(r['health-pill'].textContent, 'SYNCED'); assert.equal(r['error-banner'].hidden, true);
});

test('first load failure shows API unreachable and does not throw', async () => {
  const { app, r } = boot([[/./, () => new Error('down')]]);
  await app.refresh();
  assert.equal(r['health-pill'].textContent, 'STALE'); assert.match(r['health-detail'].textContent, /unreachable/);
  assert.equal(r['blocks-status'].textContent, 'Could not load recent blocks.');
});

test('10 s countdown triggers a refresh; hidden tab pauses; concurrent refresh coalesced', async () => {
  const { app, r, fetchImpl, doc } = boot(okRoutes());
  await app.refresh();
  const base = fetchImpl.log.length;
  for (let i = 0; i < 9; i++) app.tick();
  assert.equal(r['refresh-countdown'].textContent, '1 s'); assert.equal(fetchImpl.log.length, base);
  doc.hidden = true; app.tick(); assert.equal(r['refresh-countdown'].textContent, '1 s');
  doc.hidden = false; app.tick(); await tick(); await tick();
  assert.equal(fetchImpl.log.length, base + 2);
  assert.equal(r['refresh-countdown'].textContent, '10 s');
  const p1 = app.refresh(); const p2 = app.refresh(); await Promise.all([p1, p2]);
  assert.equal(fetchImpl.log.length, base + 4);
});

test('start() wires timers/events and loads data', async () => {
  const { app, r, timers, fetchImpl } = boot(okRoutes());
  app.start(); await tick(); await tick();
  assert.ok(timers.some((t) => t.interval && t.ms === 1000));
  assert.ok(fetchImpl.log.length >= 2);
  const base = fetchImpl.log.length;
  r['refresh-btn'].dispatch('click'); await tick(); await tick();
  assert.equal(fetchImpl.log.length, base + 2);
});

test('block row click opens detail by hash; Esc closes; focus restored', async () => {
  const { app, r, doc, fetchImpl } = boot(okRoutes([[/\/v1\/search\/0{60}[0-9a-f]{4}$/, () => ({ body: blockDetail({ height: 12345 }) })]]));
  app.start(); await tick(); await tick();
  const opener = r['blocks-body'].children[0];
  doc.activeElement = opener;
  opener.dispatch('click'); await tick(); await tick();
  assert.equal(r.modal.hidden, false);
  assert.equal(fetchImpl.log.at(-1).path, `/v1/search/${'0'.repeat(60)}${(12345).toString(16)}`);
  assert.equal(r['modal-title'].textContent, 'Block 12,345');
  assert.ok(r['modal-body'].textContent.includes(H('9')));
  assert.equal(r['modal-close'].focused, true);
  doc.fire('keydown', { key: 'Escape' });
  assert.equal(r.modal.hidden, true); assert.equal(opener.focused, true);
});

test('block row keyboard activation (Enter/Space) and a11y attributes', async () => {
  const { app, r, fetchImpl } = boot(okRoutes([[/search/, () => ({ body: blockDetail() })]]));
  await app.refresh();
  const row = r['blocks-body'].children[1];
  assert.equal(row.getAttribute('tabindex'), '0'); assert.equal(row.getAttribute('role'), 'button');
  const ev = row.dispatch('keydown', { key: ' ' }); assert.equal(ev.defaultPrevented, true);
  await tick(); await tick();
  assert.match(fetchImpl.log.at(-1).path, /^\/v1\/search\//);
  const before = fetchImpl.log.length;
  row.dispatch('keydown', { key: 'a' }); await tick();
  assert.equal(fetchImpl.log.length, before);
});

test('search form: validates, searches heights, shows 404 / rate limit / success states', async () => {
  const { app, r, fetchImpl } = boot(okRoutes([
    [/search\/777$/, () => ({ body: blockDetail({ height: 777 }) })],
    [/search\/404$/, () => ({ status: 404, body: { error: 'not found' } })],
    [/search\/429$/, () => ({ status: 429, body: {} })],
    [new RegExp(`search/utest1abc$`), () => ({ body: { kind: 'shielded_address', note: 'Private note.' } })],
  ]));
  await app.refresh();
  app.start(); await tick(); await tick();
  const submit = async (q) => { r['search-input'].value = q; const ev = r['search-form'].dispatch('submit'); await tick(); await tick(); return ev; };
  const base = () => fetchImpl.log.filter((l) => l.path.startsWith('/v1/search')).length;

  const ev = await submit('../etc'); assert.equal(ev.defaultPrevented, true);
  assert.equal(r['search-error'].hidden, false); assert.equal(base(), 0);
  await submit('   '); assert.equal(base(), 0);

  await submit(' 777 ');
  assert.equal(r['search-error'].hidden, true); assert.equal(r['modal-title'].textContent, 'Block 777'); assert.equal(r.modal.hidden, false);
  await submit('404'); assert.equal(r['modal-body'].textContent, 'Not found.');
  await submit('429'); assert.match(r['modal-body'].textContent, /Rate limited/);
  await submit('utest1abc'); assert.match(r['modal-body'].textContent, /Private note\./);
});

test('stale search responses are ignored (latest request wins)', async () => {
  const gates = {};
  const wait = (k) => new Promise((res) => { gates[k] = res; });
  const { app, r } = boot(okRoutes([
    [/search\/1$/, async () => { await wait('a'); return { body: blockDetail({ height: 1 }) }; }],
    [/search\/2$/, async () => { await wait('b'); return { body: blockDetail({ height: 2 }) }; }],
  ]));
  await app.refresh();
  const a = app.showDetail('1'); const b = app.showDetail('2');
  await tick();
  gates.b(); await b; gates.a(); await a;
  assert.equal(r['modal-title'].textContent, 'Block 2');
  // closing while a request is in flight must not reopen/overwrite
  app.closeModal();
  assert.equal(r.modal.hidden, true);
});

test('previous-hash link inside the drawer navigates to that block', async () => {
  const { app, r, fetchImpl } = boot(okRoutes([
    [new RegExp(`search/${H('a')}$`), () => ({ body: blockDetail() })],
    [new RegExp(`search/${H('9')}$`), () => ({ body: blockDetail({ height: 12344, hash: H('9'), previous_hash: H('8') }) })],
  ]));
  await app.refresh();
  await app.showDetail(H('a'));
  allTags(r['modal-body'], 'button')[0].dispatch('click'); await tick(); await tick();
  assert.equal(r['modal-title'].textContent, 'Block 12,344');
  assert.equal(fetchImpl.log.at(-1).path, `/v1/search/${H('9')}`);
});

test('copy buttons use clipboard and flash feedback; fallback when clipboard missing', async () => {
  const { app, r, win, timers } = boot(okRoutes());
  await app.refresh();
  const rowBtn = (label) => r['connect-list'].find((e) => e.localName === 'button' && e.getAttribute('aria-label') === `Copy ${label}`);
  const btn = rowBtn('P2P seed 1');
  btn.dispatch('click'); await tick();
  assert.deepEqual(win.navigator.clipboard.writes, ['dnsseed.testnet.nulrix.org:28233']);
  assert.equal(btn.textContent, 'Copied ✓');
  timers.filter((t) => !t.interval).at(-1).fn(); assert.equal(btn.textContent, 'Copy');
  rowBtn('Genesis hash').dispatch('click'); await tick();
  assert.equal(win.navigator.clipboard.writes.at(-1), overview().genesis_hash);
  rowBtn('Wallet v0.2 gateway URL').dispatch('click'); await tick();
  assert.equal(win.navigator.clipboard.writes.at(-1), 'https://testnet.example');
  rowBtn('Network magic').dispatch('click'); await tick();
  assert.equal(win.navigator.clipboard.writes.at(-1), '544e4302');
  win.navigator = {}; // no clipboard API -> execCommand fallback
  const b2 = rowBtn('P2P seed 2'); b2.dispatch('click'); await tick();
  assert.equal(b2.textContent, 'Copied ✓');
});

test('genesis copy disabled until overview arrives', async () => {
  const { app, r } = boot([[/./, () => new Error('down')]]);
  await app.refresh();
  const g = r['connect-list'].find((e) => e.localName === 'button' && e.getAttribute('aria-label') === 'Copy Genesis hash');
  assert.equal(g.disabled, true);
  assert.ok(r['connect-list'].textContent.includes('dnsseed.testnet.nulrix.org:28233'));
});

test('block table is only rebuilt when the tip changes; ages tick in place', async () => {
  let t = NOW;
  const { app, r } = boot(okRoutes(), { now: () => t });
  await app.refresh();
  const row0 = r['blocks-body'].children[0];
  assert.equal(row0.children[1].textContent, '9 s ago');
  t += 5; app.tick();
  assert.equal(r['blocks-body'].children[0], row0);
  assert.equal(row0.children[1].textContent, '14 s ago');
  await app.refresh();
  assert.equal(r['blocks-body'].children[0], row0); // same signature -> same nodes
});

// ---------- static safety ----------
test('app.js never uses HTML-string sinks, eval, or remote loading', () => {
  for (const bad of [/innerHTML/, /outerHTML/, /insertAdjacentHTML/, /document\.write/, /\beval\s*\(/, /new Function/, /\bimport\s*\(/, /^import /m, /XMLHttpRequest/, /sendBeacon/, /WebSocket/, /localStorage|sessionStorage/, /https?:\/\/(?!www\.w3\.org\/2000\/svg)/]) {
    assert.doesNotMatch(JS, bad, String(bad));
  }
  assert.match(JS, /textContent/);
});

test('index.html: no CDN/external assets, inline script/style or event handlers; loads only local files', () => {
  assert.doesNotMatch(HTML, /http:\/\//i);
  assert.doesNotMatch(HTML, /<(link|script|img)\b[^>]+(href|src)="https?:\/\//i);
  assert.doesNotMatch(HTML, /href="\/?docs\/POOL_INTEGRATION\.md"/);
  assert.ok(HTML.includes('href="https://github.com/Nulrix-network/nulrix/blob/main/docs/POOL_INTEGRATION.md"'));
  assert.doesNotMatch(HTML, /\son[a-z]+\s*=/i);
  assert.doesNotMatch(HTML, /\sstyle\s*=/i);
  assert.doesNotMatch(HTML, /<style/i);
  assert.doesNotMatch(HTML, /\u2014/);
  assert.doesNotMatch(JS, /\u2014/);
  const scripts = [...HTML.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)];
  assert.equal(scripts.length, 1);
  assert.match(scripts[0][1], /type="module"/); assert.match(scripts[0][1], /src="\/app\.js"/); assert.equal(scripts[0][2].trim(), '');
  assert.match(HTML, /<link rel="stylesheet" href="\/style\.css">/);
  assert.match(HTML, /name="viewport"/);
  assert.doesNotMatch(CSS, /@import|url\(\s*['"]?https?:/i);
});

test('every id app.js requires exists exactly once in index.html', () => {
  for (const id of A.REQUIRED_IDS) assert.equal((HTML.match(new RegExp(`\\sid="${id}"`, 'g')) || []).length, 1, id);
  const ids = [...HTML.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
  assert.equal(new Set(ids).size, ids.length);
});

test('index.html contains the four spec sections and KPI cards', () => {
  for (const s of ['Nulrix', 'Height', 'Epoch', 'ASERT difficulty', 'Est. network speed', 'Avg block time', 'Ironwood shielded notes', 'Seed nodes', 'Recent blocks', 'Connect', 'Block spacing', 'Testnet-0']) assert.ok(HTML.includes(s), s);
  assert.equal((HTML.match(/class="card kpi"/g) || []).length, 12);
  assert.match(CSS, /@media \(max-width: 640px\)/);
});

test('Rewards view fetches, sorts exact work, filters safely, and labels stale estimates', async () => {
  const payload = {
    program: { total_tnc: 25000, dev_fund_year_one_percent: 1.61 },
    pool: { status: 'stale', age_sec: 130, active_workers: 2, est_nonces_per_s: 6000, share_diff: '4194304', blocks_mainchain: 1, stratum_host: 'pool.example:3333' },
    track_a: { budget_tnc: 13250, cap_tnc: 1325, window_start_utc: NOW - 20, window_end_utc: NOW, total_non_team_work: '100000000000000000000', excluded_addresses_count: 1, excluded_work: '10', allocated_tnc_zat: '134500000000', unallocated_tnc_zat: '1190500000000', snapshot_sha256: H('a'), qualified_count: 2, rows: [
      { address: 'tmSmall', work: '99999999999999999999', active_workers: 1, est_nonces_per_s_15m: 1000, est_tnc_zat: '132500000000' },
      { address: 'tmOther', work: '1', active_workers: 0, est_nonces_per_s_15m: 1, est_tnc_zat: '2000000000' },
    ] },
    track_b: { budget_tnc: 7750, slots: [{ id: 'gpu', label: 'GPU models', used: 1, capacity: 15, remaining: 14, reward_tnc: 150 }, { id: 'pools', label: 'Third-party pools', used: 0, capacity: 3, remaining: 3, reward_tnc: 1000 }], entries: [] },
    track_c: { budget_tnc: 4000, bug_bounty_remaining_tnc: 3000, slots: [], entries: [] },
  };
  const { app, r, fetchImpl } = boot(okRoutes([[/\/v1\/rewards\/leaderboard/, () => ({ body: payload })]]));
  app.start(); app.setView('rewards', false); await tick(); await tick();
  assert.ok(fetchImpl.log.some((x) => x.path === '/v1/rewards/leaderboard'));
  assert.equal(r['pool-status'].textContent, 'STALE');
  assert.match(r['track-a-warning'].textContent, /Fewer than 10 testers/);
  assert.match(r['track-a-warning'].textContent, /stale/);
  assert.match(r['miner-command'].textContent, /--stratum pool.example:3333 --worker 'YOUR_TM_ADDRESS.rig1' --streams 4/);
  assert.match(r['track-a-body'].children[0].textContent, /99,999,999,999,999,999,999/);
  assert.match(r['track-a-body'].children[0].textContent, /1,325 NLRX · CAP/);
  assert.match(r['track-a-summary'].textContent, /of 13,250 NLRX/);
  r['rewards-filter'].value = 'tmOther'; r['rewards-filter'].dispatch('input');
  assert.equal(r['track-a-body'].children.length, 1);
  assert.match(r['track-a-body'].textContent, /tmOther/);
  assert.equal(r['track-a-body'].children[0].children[0].textContent, '2');
  assert.ok(r['track-b-slots'].textContent.includes('GPU models: 1/15 used · 14 remaining'));
  assert.match(r['track-b-slots'].textContent, /Third-party pools: 0\/3 used · 3 remaining · 1,000 NLRX each/);
  assert.ok(r['track-c-summary'].textContent.includes('Bug bounty remaining 3,000 NLRX'));
});

test('Pools tab: switching via #pools / /pools, rendering rows, copy buttons, modal links, and status badges', async () => {
  const poolsPayload = {
    window_days: 7,
    window_blocks: 40320,
    tip_height: 50000,
    indexing: false,
    updated_at_utc: NOW - 12,
    pools: [
      {
        id: 'official-pool1',
        name: 'Nulrix Official Pool',
        official: true,
        website: 'https://testnet.nulrix.org',
        stratum_tcp: 'pool.testnet.nulrix.org:3333',
        stratum_tls: 'pool.testnet.nulrix.org:3443',
        fee_pct: 0,
        coinbase_address: 'tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL',
        miner_url: null,
        blocks_7d: 42,
        payout_7d_zat: 63000000000,
        first_block_height: 49100,
        last_block_height: 49999,
        last_block_time: NOW - 25,
        status: 'active',
      },
      {
        id: 'idle-pool',
        name: XSS,
        official: false,
        website: null,
        stratum_tcp: 'idle.example:3333',
        stratum_tls: null,
        fee_pct: 1.5,
        coinbase_address: 'tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F',
        miner_url: null,
        blocks_7d: 0,
        payout_7d_zat: 0,
        first_block_height: null,
        last_block_height: null,
        last_block_time: null,
        status: 'no_recent_blocks',
      },
    ],
  };

  assert.equal(A.viewFromLocation({ pathname: '/pools', hash: '' }), 'pools');
  assert.equal(A.viewFromLocation({ pathname: '/', hash: '#pools' }), 'pools');
  assert.equal(A.viewFromLocation({ pathname: '/rewards', hash: '' }), 'rewards');
  assert.equal(A.viewFromLocation({ pathname: '/', hash: '#rewards' }), 'rewards');
  assert.equal(A.viewFromLocation({ pathname: '/', hash: '' }), 'overview');

  const { app, r, win, fetchImpl } = boot(okRoutes([
    [/\/v1\/pools$/, () => ({ body: poolsPayload })],
    [/\/v1\/search\/49999$/, () => ({ body: blockDetail({ height: 49999 }) })],
    [/\/v1\/search\/tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL$/, () => ({ body: { kind: 'address', balance_zat: 1000, txids: [] } })],
  ]));
  win.location.hash = '#pools';
  app.start(); await tick(); await tick();

  assert.equal(app.state.view, 'pools');
  assert.equal(r['pools-view'].hidden, false);
  assert.equal(r['overview-view'].hidden, true);
  assert.equal(r['rewards-view'].hidden, true);
  assert.equal(r['tab-pools'].getAttribute('aria-current'), 'page');
  assert.ok(fetchImpl.log.some((x) => x.path === '/v1/pools'));
  assert.match(r['pools-summary'].textContent, /7d window \(40,320 blocks\) · tip #50,000/);
  assert.equal(r['pools-empty'].hidden, true);
  assert.equal(r['pools-body'].children.length, 2);

  const row0 = r['pools-body'].children[0];
  assert.ok(row0.textContent.includes('Nulrix Official Pool'));
  assert.ok(row0.textContent.includes('OFFICIAL'));
  assert.ok(row0.textContent.includes('pool.testnet.nulrix.org:3333'));
  assert.ok(row0.textContent.includes('pool.testnet.nulrix.org:3443'));
  assert.ok(row0.textContent.includes('0%'));
  assert.ok(row0.textContent.includes('42'));
  assert.ok(row0.textContent.includes('ACTIVE'));

  // Copy TCP & TLS buttons
  const tcpBtn = row0.find((e) => e.localName === 'button' && e.getAttribute('aria-label') === 'Copy TCP Stratum for Nulrix Official Pool');
  const tlsBtn = row0.find((e) => e.localName === 'button' && e.getAttribute('aria-label') === 'Copy TLS Stratum for Nulrix Official Pool');
  tcpBtn.dispatch('click'); await tick();
  tlsBtn.dispatch('click'); await tick();
  assert.deepEqual(win.navigator.clipboard.writes.slice(-2), ['pool.testnet.nulrix.org:3333', 'pool.testnet.nulrix.org:3443']);

  // Clickable last block opens existing detail modal
  const blockBtn = row0.find((e) => e.localName === 'button' && e.textContent === '#49,999');
  blockBtn.dispatch('click'); await tick(); await tick();
  assert.equal(r.modal.hidden, false);
  assert.equal(r['modal-title'].textContent, 'Block 49,999');

  // Clickable coinbase address triggers address search in detail modal
  const addrBtn = row0.find((e) => e.localName === 'button' && e.getAttribute('title') === 'tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL');
  addrBtn.dispatch('click'); await tick(); await tick();
  assert.equal(r['modal-title'].textContent, 'Address');

  // Second row: idle status + hostile name rendered safely as text
  const row1 = r['pools-body'].children[1];
  assert.ok(row1.textContent.includes('NO BLOCKS IN 7D'));
  assert.ok(row1.textContent.includes(XSS));
  assert.equal(row1.walk((e) => e.localName === 'img').length, 0);
});

test('wallet trust model, audit notice, and payout schedule appear in Overview and Rewards', () => {
  const stripTags = (s) => s.replace(/<[^>]+>/g, '').replace(/\s+/g, ' ');
  const iOverview = HTML.indexOf('id="overview-view"');
  const iPools = HTML.indexOf('id="pools-view"');
  const iRewards = HTML.indexOf('id="rewards-view"');
  assert.ok(iOverview > 0 && iPools > iOverview && iRewards > iPools);
  const overviewText = stripTags(HTML.slice(iOverview, iPools));
  const poolsText = stripTags(HTML.slice(iPools, iRewards));
  const rewardsText = stripTags(HTML.slice(iRewards));
  const lines = [
    'Private keys remain in the wallet; Halo 2 proofs are generated locally in the browser and broadcast with the transaction.',
    'Created on your device: keys and 24-word seed stay inside local browser WASM/storage; Halo 2 proofs are generated locally in browser WASM.',
    'Signed where you review it: transfers and Testnet-0 claims are signed locally after you check recipient and fee.',
    'Relayed, not held: the gateway only serves compact chain data and broadcasts signed bytes.',
  ];
  for (const line of lines) {
    assert.ok(overviewText.includes(line), `overview missing: ${line}`);
    assert.ok(rewardsText.includes(line), `rewards missing: ${line}`);
  }
  assert.ok(overviewText.includes('No independent audit yet (internal developer self-audit only; external consensus audit planned before Mainnet M4).'));
  assert.ok(rewardsText.includes('Paid from the post-genesis Year 1 Protocol Dev Fund (2-of-3 multisig) in 4 equal monthly tranches of 25%, starting within 30 days after Mainnet genesis once Dev Fund outputs mature (no premine, no extra emission; no payouts if Mainnet does not launch; pre-reset snapshots carried over on emergency reset).'));
  assert.ok(poolsText.includes('docs/POOL_INTEGRATION.md'));
  assert.ok(poolsText.includes('1,000 NLRX × 3'));
});

test('Overview shows IDLE / waiting for hash when nodes are synced and pool reports 0 active workers', async () => {
  const idleRewards = {
    program: { total_tnc: 25000, dev_fund_year_one_percent: 1.61 },
    pool: { status: 'online', age_sec: 10, active_workers: 0, est_nonces_per_s: 0, share_diff: '8388608', blocks_mainchain: 0, stratum_host: 'pool.testnet.nulrix.org:3333' },
    track_a: { budget_tnc: 13250, cap_tnc: 1325, rows: [] },
    track_b: { budget_tnc: 7750, slots: [], entries: [] },
    track_c: { budget_tnc: 4000, bug_bounty_remaining_tnc: 4000, slots: [], entries: [] },
  };
  const { app, r } = boot([
    [/\/v1\/network\/overview/, () => ({ body: overview({ tip_time: NOW - 1800 }) })],
    [/\/v1\/blocks\/recent/, () => ({ body: recent() })],
    [/\/v1\/rewards\/leaderboard/, () => ({ body: idleRewards })],
  ]);
  app.start(); await tick(); await tick(); await tick();
  assert.equal(r['health-pill'].textContent, 'IDLE');
  assert.match(r['health-detail'].textContent, /Idle \/ waiting for hash \(nodes synced, last block 30m 0s ago\)/);
});

test('Footer renders /v1/build attestation and opens full JSON modal on click', async () => {
  const buildPayload = {
    service: 'tensorcash-wallet-api',
    version: '0.2.0',
    network: 'testnet0',
    git_commit: 'f04d3f29f514',
    build_target: 'x86_64-unknown-linux-gnu',
    build_profile: 'release',
    binary_sha256: '0123456789abcdef'.repeat(4),
  };
  assert.equal(A.formatBuildFooter(buildPayload), 'api v0.2.0 · f04d3f29f514 · sha256:0123456789ab');
  assert.equal(A.formatBuildFooter({ ...buildPayload, binary_sha256: null }), 'api v0.2.0 · f04d3f29f514 · sha256:none');

  const { app, r, fetchImpl } = boot(okRoutes([
    [/\/v1\/build$/, () => ({ body: buildPayload })],
  ]));
  app.start(); await tick(); await tick();
  assert.ok(fetchImpl.log.some((x) => x.path === '/v1/build'));
  assert.equal(r['footer-build'].hidden, false);
  assert.equal(r['footer-build'].textContent, 'api v0.2.0 · f04d3f29f514 · sha256:0123456789ab');

  r['footer-build'].dispatch('click');
  assert.equal(r.modal.hidden, false);
  assert.equal(r['modal-title'].textContent, 'Gateway Build Attestation');
  assert.ok(r['modal-body'].textContent.includes(buildPayload.binary_sha256));
  assert.ok(r['modal-body'].textContent.includes('"tensorcash-wallet-api"'));
});

test('dashboard dir contains only the expected deliverables (no node_modules / package.json)', () => {
  assert.deepEqual(readdirSync(root).sort(), ['app.js', 'index.html', 'style.css', 'tests']);
  assert.ok(new FElement('div'));
});
