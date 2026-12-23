import test from 'node:test';
import assert from 'node:assert/strict';
import { encodeQR, buildFunctionPatterns, formatBitsFor, versionBitsFor, rsDivisor } from '../qr.js';

const bit = (x, i) => ((x >>> i) & 1) === 1;

// ---- independent-ish decoder used only to validate the encoder output ----
function gfMul(x, y) {
  let z = 0;
  for (let i = 7; i >= 0; i--) { z = (z << 1) ^ ((z >>> 7) * 0x11d); z ^= ((y >>> i) & 1) * x; }
  return z & 0xff;
}
function gfPow2(n) { let r = 1; for (let i = 0; i < n; i++) r = gfMul(r, 2); return r; }

function readFormat(m, size) {
  let a = 0;
  for (let i = 0; i <= 5; i++) if (m[i][8]) a |= 1 << i;
  if (m[7][8]) a |= 1 << 6;
  if (m[8][8]) a |= 1 << 7;
  if (m[8][7]) a |= 1 << 8;
  for (let i = 9; i < 15; i++) if (m[8][14 - i]) a |= 1 << i;
  let b = 0;
  for (let i = 0; i < 8; i++) if (m[8][size - 1 - i]) b |= 1 << i;
  for (let i = 8; i < 15; i++) if (m[size - 15 + i][8]) b |= 1 << i;
  return [a, b];
}

function decode(qr, ecl) {
  const { size, modules, version } = qr;
  const [f1, f2] = readFormat(modules, size);
  assert.equal(f1, f2, 'format copies differ');
  const mask = qr.mask;
  assert.equal(f1, formatBitsFor(ecl, mask));
  // un-mask
  const { isFunction } = buildFunctionPatterns(version, ecl);
  const grid = modules.map((r) => r.slice());
  const mf = [
    (x, y) => (x + y) % 2 === 0, (x, y) => y % 2 === 0, (x) => x % 3 === 0, (x, y) => (x + y) % 3 === 0,
    (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
    (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
    (x, y) => ((((x * y) % 2) + ((x * y) % 3)) % 2) === 0,
    (x, y) => ((((x + y) % 2) + ((x * y) % 3)) % 2) === 0,
  ][mask];
  for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) if (!isFunction[y][x] && mf(x, y)) grid[y][x] = !grid[y][x];
  // read zigzag
  const bits = [];
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j;
        const up = ((right + 1) & 2) === 0;
        const y = up ? size - 1 - vert : vert;
        if (!isFunction[y][x]) bits.push(grid[y][x] ? 1 : 0);
      }
    }
  }
  const cw = [];
  for (let i = 0; i + 8 <= bits.length; i += 8) { let v = 0; for (let k = 0; k < 8; k++) v = (v << 1) | bits[i + k]; cw.push(v); }
  return cw;
}

const TABLE = {
  L: { ecc: [0, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18], blk: [0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4] },
  M: { ecc: [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26], blk: [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5] },
};

function deinterleave(cw, ver, ecl) {
  const nb = TABLE[ecl].blk[ver];
  const el = TABLE[ecl].ecc[ver];
  const raw = cw.length;
  const nShort = nb - (raw % nb);
  const shortLen = Math.floor(raw / nb);
  const blocks = Array.from({ length: nb }, () => []);
  let p = 0;
  for (let i = 0; i <= shortLen; i++) {
    for (let j = 0; j < nb; j++) {
      if (i === shortLen - el && j < nShort) continue; // short blocks have no byte here
      blocks[j].push(cw[p++]);
    }
  }
  return { blocks, el };
}

function syndromesZero(block, el) {
  for (let r = 0; r < el; r++) {
    const a = gfPow2(r);
    let acc = 0;
    for (const c of block) acc = gfMul(acc, a) ^ c;
    if (acc !== 0) return false;
  }
  return true;
}

function roundTrip(text, ecl) {
  const qr = encodeQR(text, ecl);
  const cw = decode(qr, ecl);
  const { blocks, el } = deinterleave(cw.slice(0, Math.floor(cw.length)), qr.version, ecl);
  // Total codewords may have trailing remainder bits dropped by whole-byte read; ok.
  for (const b of blocks) assert.ok(syndromesZero(b, el), 'RS syndrome nonzero');
  const data = blocks.flatMap((b) => b.slice(0, b.length - el));
  // parse byte-mode stream
  const bits = data.flatMap((v) => Array.from({ length: 8 }, (_, i) => (v >> (7 - i)) & 1));
  const rd = (n) => { let v = 0; for (let i = 0; i < n; i++) v = (v << 1) | bits.shift(); return v; };
  assert.equal(rd(4), 4, 'mode must be byte');
  const len = rd(qr.version <= 9 ? 8 : 16);
  const out = [];
  for (let i = 0; i < len; i++) out.push(rd(8));
  return { text: new TextDecoder().decode(Uint8Array.from(out)), qr };
}

test('format info known values', () => {
  assert.equal(formatBitsFor('M', 0), 0x5412);
  assert.equal(formatBitsFor('L', 0), 0b111011111000100);
  assert.equal(formatBitsFor('M', 5), 0b100000011001110);
});

test('version info known value (v7)', () => {
  assert.equal(versionBitsFor(7), 0x07c94);
  assert.equal(versionBitsFor(10), 0x0a4d3);
});

test('reed-solomon divisor of degree 7 (known generator)', () => {
  // x^7 + a^87 x^6 + a^229 x^5 + a^146 x^4 + a^149 x^3 + a^238 x^2 + a^102 x + a^21 (highest term implicit)
  const exp = (n) => gfPow2(n);
  assert.deepEqual(rsDivisor(7), [exp(87), exp(229), exp(146), exp(149), exp(238), exp(102), exp(21)]);
});

test('encode/decode round trip across versions and ECC levels', () => {
  const samples = [
    'a',
    'tmBsTi2xWTjUdEXnuTceL7fecEQKeWaPDJd',
    't1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbs',
    'textest1qqm8h2l6z0eyk6dp5rfkn4wmk3mf9mqexz6f9k2w2tj4p8g6u9v6zq0q8c3ht0wvq',
    'x'.repeat(100),
    'y'.repeat(213), // v10-M capacity
  ];
  for (const ecl of ['L', 'M']) {
    for (const s of samples) {
      const { text, qr } = roundTrip(s, ecl);
      assert.equal(text, s);
      assert.equal(qr.size, qr.version * 4 + 17);
    }
  }
});

test('structure: finder patterns and timing present', () => {
  const qr = encodeQR('tmBsTi2xWTjUdEXnuTceL7fecEQKeWaPDJd');
  const { modules, size } = qr;
  for (const [ox, oy] of [[0, 0], [size - 7, 0], [0, size - 7]]) {
    for (let d = 0; d < 7; d++) {
      assert.ok(modules[oy][ox + d] && modules[oy + 6][ox + d] && modules[oy + d][ox] && modules[oy + d][ox + 6]);
    }
    assert.ok(modules[oy + 3][ox + 3]);
    assert.ok(!modules[oy + 1][ox + 1]);
  }
  for (let i = 8; i < size - 8; i++) assert.equal(modules[6][i], i % 2 === 0);
  assert.ok(modules[size - 8][8], 'dark module');
});

test('rejects oversize and unsupported ecl', () => {
  assert.throws(() => encodeQR('z'.repeat(300)), RangeError);
  assert.throws(() => encodeQR('abc', 'H'), RangeError);
});

test('capacity boundary picks next version', () => {
  assert.equal(encodeQR('a'.repeat(14), 'M').version, 1);
  assert.equal(encodeQR('a'.repeat(15), 'M').version, 2);
  assert.equal(encodeQR('a'.repeat(180), 'M').version, 9);
  assert.equal(encodeQR('a'.repeat(181), 'M').version, 10);
});
