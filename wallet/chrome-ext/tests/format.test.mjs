import test from 'node:test';
import assert from 'node:assert/strict';
import { formatZat, parseAmount, normalizeMnemonic, wordCount, shortId, toBigInt } from '../format.js';
import { normalizeGatewayUrl, sanitizeSettings, defaultSettings, tickerFor } from '../networks.js';

test('formatZat', () => {
  assert.equal(formatZat(0n), '0.00');
  assert.equal(formatZat(100_000_000n), '1.00');
  assert.equal(formatZat(123_456_789n), '1.23456789');
  assert.equal(formatZat(1000n, 5), '0.00001');
  assert.equal(formatZat(2_100_000_000_000_000n), '21,000,000.00');
  assert.equal(formatZat(5n, 0), '0.00000005');
  assert.equal(formatZat(100_000_000n, 0), '1');
});

test('parseAmount strict', () => {
  assert.equal(parseAmount('1'), 100_000_000n);
  assert.equal(parseAmount('0.00000001'), 1n);
  assert.equal(parseAmount(' 12.5 '), 1_250_000_000n);
  assert.equal(parseAmount('1,000.5'), 100_050_000_000n);
  assert.equal(parseAmount('.5'), null);
  assert.equal(parseAmount('1.123456789'), null);
  assert.equal(parseAmount('-1'), null);
  assert.equal(parseAmount('1e3'), null);
  assert.equal(parseAmount(''), null);
  assert.equal(parseAmount('abc'), null);
  assert.equal(parseAmount('0'), 0n);
  assert.equal(parseAmount('1.'), 100_000_000n);
});

test('format↔parse round trip', () => {
  for (const z of [1n, 999n, 100_000_000n, 123_456_789_012n]) assert.equal(parseAmount(formatZat(z, 0).replace(/,/g, '')), z);
});

test('toBigInt guards', () => {
  assert.equal(toBigInt(5), 5n);
  assert.equal(toBigInt('7'), 7n);
  assert.throws(() => toBigInt(-1));
  assert.throws(() => toBigInt(1.5));
  assert.throws(() => toBigInt(2 ** 60));
});

test('mnemonic normalisation', () => {
  assert.equal(normalizeMnemonic('  Abandon  ABILITY\n able '), 'abandon ability able');
  assert.equal(wordCount(normalizeMnemonic('a b c')), 3);
  assert.equal(wordCount(''), 0);
});

test('shortId', () => {
  assert.equal(shortId('a'.repeat(64), 4, 4), 'aaaa…aaaa');
  assert.equal(shortId('abc'), 'abc');
});

test('gateway URL validation', () => {
  assert.deepEqual(normalizeGatewayUrl('http://127.0.0.1:18080/'), { ok: true, url: 'http://127.0.0.1:18080' });
  assert.deepEqual(normalizeGatewayUrl('http://localhost:1/x/'), { ok: true, url: 'http://localhost:1/x' });
  assert.deepEqual(normalizeGatewayUrl('https://wallet.example.org'), { ok: true, url: 'https://wallet.example.org' });
  for (const bad of ['', 'ftp://x', 'http://example.com', 'http://192.168.1.2:80', 'https://u:p@x.org', 'https://x.org/?a=1', 'https://x.org/#f', 'nonsense', 'javascript:alert(1)']) {
    assert.equal(normalizeGatewayUrl(bad).ok, false, bad);
  }
});

test('settings sanitising and tickers', () => {
  assert.deepEqual(sanitizeSettings(null), defaultSettings());
  const s = sanitizeSettings({ network: 'regtest', urls: { regtest: 'http://127.0.0.1:1234/', custom: 'http://evil.example' } });
  assert.equal(s.network, 'regtest');
  assert.equal(s.urls.regtest, 'http://127.0.0.1:1234');
  assert.equal(s.urls.custom, '');
  assert.equal(sanitizeSettings({ network: 'bogus' }).network, 'testnet0');
  assert.equal(tickerFor('testnet0'), 'tNLRX');
  assert.equal(tickerFor('regtest'), 'tNLRX');
  assert.equal(tickerFor('mainnet'), 'NLRX');
});
