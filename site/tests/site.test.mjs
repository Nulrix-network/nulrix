import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

globalThis.__NULRIX_SITE_TEST__ = true;
const {
  STATUS_ENDPOINT,
  classifyOverview,
  refreshLiveStatus,
} = await import('../status.js');

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SITE_DIR = path.resolve(__dirname, '..');
const REPO_ROOT = path.resolve(SITE_DIR, '..');

const DELIVERABLES = ['index.html', 'styles.css', 'status.js', 'favicon.svg', 'robots.txt'];

function readSiteFile(name) {
  return fs.readFileSync(path.join(SITE_DIR, name), 'utf8');
}

test('required static site files exist and are non-empty', () => {
  for (const name of DELIVERABLES) {
    const full = path.join(SITE_DIR, name);
    assert.ok(fs.existsSync(full), `missing ${name}`);
    const stat = fs.statSync(full);
    assert.ok(stat.size > 0, `empty file ${name}`);
  }
});

test('site files contain no forbidden terms, em-dashes, or internal paths', () => {
  const forbidden = [
    { label: 'TensorCash', re: /tensorcash/i },
    { label: 'tTNC', re: /\btTNC\b/i },
    { label: 'sxm2', re: /\bsxm2\b/i },
    { label: '/home/user', re: /\/home\/user/i },
    { label: 'em-dash (U+2014)', re: /\u2014/ },
  ];

  for (const name of DELIVERABLES) {
    const text = readSiteFile(name);
    for (const rule of forbidden) {
      assert.equal(rule.re.test(text), false, `${name} must not contain ${rule.label}`);
    }
  }
});

test('no insecure http:// URLs, external CDNs, inline scripts, or inline styles', () => {
  for (const name of ['index.html', 'styles.css', 'status.js', 'robots.txt']) {
    const text = readSiteFile(name);
    assert.equal(/http:\/\//i.test(text), false, `${name} must not contain http://`);
  }

  const svg = readSiteFile('favicon.svg');
  const svgWithoutXmlns = svg.replaceAll('xmlns="http://www.w3.org/2000/svg"', '');
  assert.equal(/http:\/\//i.test(svgWithoutXmlns), false, 'favicon.svg must not contain non-xmlns http://');

  const html = readSiteFile('index.html');
  assert.equal(/<style\b/i.test(html), false, 'index.html must not contain <style>');
  assert.equal(/\sstyle\s*=/i.test(html), false, 'index.html must not contain inline style attributes');
  assert.equal(/\son[a-z]+\s*=/i.test(html), false, 'index.html must not contain inline event handlers');

  const scriptTags = [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)];
  assert.equal(scriptTags.length, 1, 'expected exactly one local module script tag');
  assert.match(scriptTags[0][1], /\bsrc="\/status\.js"/);
  assert.equal(scriptTags[0][2].trim(), '', 'script tag must not have inline body');

  // Verify no external stylesheet, font, or CDN references.
  const externalAssets = /<(link|script|img)\b[^>]+(href|src)="https?:\/\//gi;
  assert.equal(externalAssets.test(html), false, 'HTML assets must be self-hosted');
  assert.equal(/@import\b|url\(\s*['"]?https?:/i.test(readSiteFile('styles.css')), false, 'CSS must not load external resources');

  const js = readSiteFile('status.js');
  for (const sink of ['innerHTML', 'outerHTML', 'insertAdjacentHTML', 'document.write', 'eval(', 'new Function']) {
    assert.equal(js.includes(sink), false, `status.js must not use ${sink}`);
  }
});

test('index.html contains required protocol figures, tracks, and verification metadata', () => {
  const html = readSiteFile('index.html');
  const requiredSubstrings = [
    'id="live-status"',
    'Testnet-0: Live (M3.2)',
    'Mine with your existing NVIDIA Tensor Core GPU (Volta, Turing, Ampere, Ada)',
    'href="#quickstart"',
    'Start mining',
    'Kernel Ceiling',
    'Live Stratum',
    'LAUNCH.md#3-tested-gpu-hardware-tables',
    '<video',
    '/media/nulrix-testnet0-demo.mp4',
    '/media/nulrix-testnet0-demo-poster.png',
    'releases/tag/wallet-v0.2.2',
    'ff7a69bf2080015006aa12f35309ae3a9866ec796e97c92fe8647c5bb0af6d5f',
    '01576fef86049bcbfca7d545b62f64459074dc6f3020f98ba8999f3c3b648cb9',
    'No independent audit yet (internal developer self-audit only; external consensus audit planned before Mainnet M4).',
    'Nulrix PoW v1.2',
    'Testnet-0 internal crate and CLI binaries keep the legacy',
    'Private keys remain in',
    'Halo 2 proofs are generated locally in the browser and broadcast with the transaction.',
    '0% Premine',
    '15s ASERT',
    '0% Miner Dev Fee',
    'Halo 2 in Browser',
    '3,914,783.99957665',
    '391,478,399,957,665',
    'up to 25,000 NLRX',
    'Year 1 Protocol Dev Fund',
    '7-day appeal window',
    '4 equal monthly tranches of',
    '30 days after Mainnet genesis',
    '13,250 NLRX',
    '7,750 NLRX',
    '4,000 NLRX',
    '3 x 1,000 NLRX',
    "--stratum pool.testnet.nulrix.org:3333 --worker 'YOUR_TM_ADDRESS.rig1' --device 0 --streams 4",
    'stratum+tcp://pool.testnet.nulrix.org:3333',
    'ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig &lt; SHA256SUMS',
    'SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8',
    'MIT OR Apache-2.0',
    'Based on Zcash Foundation Zebra v8.0.1',
  ];

  for (const token of requiredSubstrings) {
    assert.ok(html.includes(token), `index.html missing required text: ${token}`);
  }
  assert.equal(html.includes('YOUR_TESTNET_T_ADDR'), false, 'index.html must not contain unquoted <YOUR_TESTNET_T_ADDR>');
});

test('status.js classifies /v1/network/overview payloads accurately', () => {
  assert.equal(STATUS_ENDPOINT, '/v1/network/overview');

  const now = 1_766_500_000;
  const synced = classifyOverview({
    height: 12345,
    tip_time: now - 12,
    seeds: [
      { node_id: 'seed1', status: 'synced', connections: 4 },
      { node_id: 'seed2', status: 'synced', connections: 5 },
    ],
  }, now);
  assert.equal(synced.tone, 'ok');
  assert.equal(synced.label, 'Synced');
  assert.equal(synced.text, 'Testnet-0: Synced | Height #12,345 | Seeds 2/2 | Peers 9');

  const stale = classifyOverview({
    height: 12345,
    tip_time: now - 400,
    seeds: [{ node_id: 'seed1', status: 'synced', connections: 2 }],
  }, now);
  assert.equal(stale.tone, 'warn');
  assert.equal(stale.label, 'Stale');

  const diverged = classifyOverview({
    height: 12345,
    tip_time: now - 10,
    seeds: [
      { node_id: 'seed1', status: 'synced', connections: 2 },
      { node_id: 'seed2', status: 'diverged', connections: 2 },
    ],
  }, now);
  assert.equal(diverged.tone, 'bad');
  assert.equal(diverged.label, 'Diverged');

  assert.equal(classifyOverview(null, now), null);
  assert.equal(classifyOverview({ height: -1 }, now), null);
});

test('refreshLiveStatus updates DOM via textContent and keeps fallback on failure', async () => {
  const makeDoc = () => {
    const textNode = { textContent: 'Testnet-0: Live (M3.2)' };
    const dotNode = {
      cls: 'status-dot ok',
      setAttribute(name, val) {
        if (name === 'class') this.cls = val;
      },
    };
    return {
      textNode,
      dotNode,
      getElementById(id) {
        if (id === 'status-text') return textNode;
        if (id === 'status-dot') return dotNode;
        return null;
      },
    };
  };

  const docOk = makeDoc();
  let calledUrl = null;
  let calledMethod = null;
  const res = await refreshLiveStatus({
    doc: docOk,
    nowSec: () => 1_766_500_000,
    fetchImpl: async (url, init) => {
      calledUrl = url;
      calledMethod = init?.method;
      return {
        ok: true,
        async json() {
          return {
            height: 42000,
            tip_time: 1_766_499_990,
            seeds: [{ node_id: 'seed2', status: 'synced', connections: 6 }],
          };
        },
      };
    },
  });
  assert.equal(calledUrl, '/v1/network/overview');
  assert.equal(calledMethod, 'GET');
  assert.ok(res);
  assert.equal(docOk.textNode.textContent, 'Testnet-0: Synced | Height #42,000 | Seeds 1/1 | Peers 6');
  assert.equal(docOk.dotNode.cls, 'status-dot ok');

  const docFail = makeDoc();
  const resFail = await refreshLiveStatus({
    doc: docFail,
    fetchImpl: async () => {
      throw new Error('offline');
    },
  });
  assert.equal(resFail, null);
  assert.equal(docFail.textNode.textContent, 'Testnet-0: Live (M3.2)');
  assert.equal(docFail.dotNode.cls, 'status-dot ok');
});

test('Caddyfile.template serves site on nulrix.org and exposes only GET /v1/network/overview', () => {
  const caddy = fs.readFileSync(path.join(REPO_ROOT, 'wallet', 'deploy', 'Caddyfile.template'), 'utf8');
  assert.ok(caddy.includes('www.{$NULRIX_SITE_HOST:nulrix.org}'));
  assert.ok(caddy.includes('{$NULRIX_SITE_HOST:nulrix.org}'));
  assert.ok(caddy.includes('root * /var/www/nulrix-site'));
  assert.ok(caddy.includes('method GET'));
  assert.ok(caddy.includes('path /v1/network/overview'));
  assert.ok(caddy.includes('@blocked_api path /v1/*'));
  assert.ok(caddy.includes('testnet.nulrix.org'));
  assert.ok(caddy.includes('TENSORCASH_SEED1_IP'));
  assert.ok(caddy.includes('TENSORCASH_POOL1_IP'));
});
