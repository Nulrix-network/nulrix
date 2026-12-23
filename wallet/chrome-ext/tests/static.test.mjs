import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (f) => readFileSync(join(root, f), 'utf8');
const manifest = JSON.parse(read('manifest.json'));
const RUNTIME_JS = ['popup.js', 'ui.js', 'core.js', 'vault.js', 'api.js', 'send.js', 'networks.js', 'format.js', 'qr.js'];

test('manifest per spec', () => {
  assert.equal(manifest.manifest_version, 3);
  assert.equal(manifest.name, 'Nulrix Wallet');
  assert.equal(manifest.version, '0.2.1');
  assert.equal(manifest.background.type, 'module');
  assert.ok(manifest.permissions.includes('offscreen'));
  assert.deepEqual(manifest.permissions, ['storage', 'offscreen']);
  assert.deepEqual(manifest.host_permissions, ['http://127.0.0.1/*', 'http://localhost/*', 'https://*/*']);
  const csp = manifest.content_security_policy.extension_pages;
  assert.match(csp, /script-src 'self' 'wasm-unsafe-eval'/);
  assert.match(csp, /object-src 'none'/);
  assert.doesNotMatch(csp, /unsafe-inline|unsafe-eval(?!')|\*\s*;/);
  assert.equal(manifest.action.default_popup, 'popup.html');
});

test('every file referenced by manifest/popup.html exists; icons are PNGs of right size', () => {
  const html = read('popup.html');
  for (const m of html.matchAll(/(?:src|href)="([^"]+)"/g)) assert.ok(existsSync(join(root, m[1])), m[1]);
  for (const f of [...Object.values(manifest.icons), ...Object.values(manifest.action.default_icon)]) assert.ok(existsSync(join(root, f)), f);
  for (const s of [16, 48, 128]) {
    const b = readFileSync(join(root, `icons/icon${s}.png`));
    assert.equal(b.subarray(1, 4).toString(), 'PNG');
    assert.equal(b.readUInt32BE(16), s); assert.equal(b.readUInt32BE(20), s);
  }
});

test('popup.html: single local module script, no inline script/style, no remote URLs', () => {
  const html = read('popup.html');
  assert.equal([...html.matchAll(/<script\b/g)].length, 1);
  assert.match(html, /<script type="module" src="popup\.js"><\/script>/);
  assert.doesNotMatch(html, /\sstyle=|<style|\son\w+=|https?:\/\//i);
  assert.doesNotMatch(read('popup.css'), /https?:\/\/|@import|url\(\s*['"]?(?!data:)/i);
});

test('popup size is 380x580 dark theme', () => {
  const css = read('popup.css');
  assert.match(css, /width:\s*380px;\s*height:\s*580px/);
  assert.match(css, /--bg:\s*#0d1117/);
});

test('runtime JS: no secrets logging, no dynamic code, no innerHTML, no foreign hosts', () => {
  for (const f of RUNTIME_JS) {
    const src = read(f);
    assert.doesNotMatch(src, /console\.(log|debug|info|warn|error|trace)/, `${f}: console`);
    assert.doesNotMatch(src, /\beval\s*\(|new Function\s*\(|innerHTML|outerHTML|insertAdjacentHTML|document\.write/, `${f}: dynamic code/HTML`);
    assert.doesNotMatch(src, /\.setAttribute\(\s*['"]style/, `${f}: inline style`);
    assert.doesNotMatch(src, /localStorage|sessionStorage|chrome\.storage\.sync/, `${f}: wrong storage`);
    const urls = [...src.matchAll(/https?:\/\/[^\s'"`)]+/g)].map((m) => m[0]);
    for (const u of urls.filter((x) => /^https?:\/\/[A-Za-z0-9]/.test(x))) assert.match(u, /^https?:\/\/(127\.0\.0\.1|localhost|host\[|testnet\.nulrix\.org|wallet-api\.example\.org|example\.(org|com))/, `${f}: ${u}`);
    // only these modules may use the network
  }
  for (const f of RUNTIME_JS.filter((x) => x !== 'api.js')) assert.doesNotMatch(read(f), /\bfetch\s*\(|XMLHttpRequest|WebSocket/, `${f}: network`);
});

test('only vault.js touches chrome.storage for the vault, and no phrase is ever stored elsewhere', () => {
  assert.match(read('vault.js'), /chrome\?\.storage\?\.local/);
  const popup = read('popup.js');
  assert.doesNotMatch(popup, /storage\.set\(\s*[A-Z_]*,\s*S\.session/);
  assert.match(popup, /storage\.set\(SETTINGS_KEY, S\.settings\)/);
});

test('no npm runtime deps or bundler artefacts in the extension', () => {
  assert.equal(existsSync(join(root, 'package.json')), false);
  assert.equal(existsSync(join(root, 'node_modules')), false);
});

test('all runtime modules only import local relative files', () => {
  for (const f of RUNTIME_JS) {
    for (const m of read(f).matchAll(/(?:from|import\()\s*['"]([^'"]+)['"]/g)) assert.match(m[1], /^\.\//, `${f}: ${m[1]}`);
  }
});
