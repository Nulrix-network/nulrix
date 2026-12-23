#!/usr/bin/env node
// Generates icons/icon{16,48,128}.png locally (no external assets). Usage: node tools/make-icons.mjs
import { deflateSync } from 'node:zlib';
import { writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const outDir = join(dirname(fileURLToPath(import.meta.url)), '..', 'icons');
mkdirSync(outDir, { recursive: true });

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const len = Buffer.alloc(4); len.writeUInt32BE(data.length);
  const td = Buffer.concat([Buffer.from(type, 'ascii'), data]);
  const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(td));
  return Buffer.concat([len, td, crc]);
}
function png(w, h, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
  const raw = Buffer.alloc((w * 4 + 1) * h);
  for (let y = 0; y < h; y++) {
    raw[y * (w * 4 + 1)] = 0;
    rgba.copy(raw, y * (w * 4 + 1) + 1, y * w * 4, (y + 1) * w * 4);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0)),
  ]);
}

const ACCENT = [0x3e, 0xe0, 0xc3];
const TOP = [0x1b, 0x2a, 0x38];
const BOT = [0x0d, 0x11, 0x17];

function roundedBoxDist(x, y, half, r) { // signed distance, centred at 0.5
  const qx = Math.abs(x - 0.5) - (half - r);
  const qy = Math.abs(y - 0.5) - (half - r);
  return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - r;
}

// Colour of the icon at normalised point (x,y); returns [r,g,b,a] with a in 0..1.
function shade(x, y, size) {
  const small = size <= 16;
  const bg = roundedBoxDist(x, y, 0.5, 0.2);
  if (bg > 0) return [0, 0, 0, 0];
  const t = y;
  let col = TOP.map((c, i) => c + (BOT[i] - c) * t);
  // mark: ring + "T"
  const ringR = small ? 0.33 : 0.31;
  const ringW = small ? 0.075 : 0.05;
  const d = Math.hypot(x - 0.5, y - 0.5);
  const onRing = Math.abs(d - ringR) <= ringW / 2;
  const barH = small ? 0.11 : 0.085;
  const stemW = small ? 0.11 : 0.085;
  const onBar = x >= 0.31 && x <= 0.69 && y >= 0.36 && y <= 0.36 + barH;
  const onStem = x >= 0.5 - stemW / 2 && x <= 0.5 + stemW / 2 && y >= 0.36 && y <= 0.67;
  // three tensor "nodes" on the ring
  let node = false;
  for (const a of [-Math.PI / 2 - 2.0944, -Math.PI / 2 + 2.0944, Math.PI / 2 + 0.0]) {
    const nx = 0.5 + ringR * Math.cos(a), ny = 0.5 + ringR * Math.sin(a);
    if (!small && Math.hypot(x - nx, y - ny) <= 0.05) node = true;
  }
  if (onRing || onBar || onStem || node) col = ACCENT;
  return [col[0], col[1], col[2], 1];
}

function render(size) {
  const ss = 4;
  const buf = Buffer.alloc(size * size * 4);
  for (let py = 0; py < size; py++) {
    for (let px = 0; px < size; px++) {
      let r = 0, g = 0, b = 0, a = 0;
      for (let sy = 0; sy < ss; sy++) {
        for (let sx = 0; sx < ss; sx++) {
          const [cr, cg, cb, ca] = shade((px + (sx + 0.5) / ss) / size, (py + (sy + 0.5) / ss) / size, size);
          r += cr * ca; g += cg * ca; b += cb * ca; a += ca;
        }
      }
      const o = (py * size + px) * 4;
      const n = ss * ss;
      if (a > 0) { buf[o] = Math.round(r / a); buf[o + 1] = Math.round(g / a); buf[o + 2] = Math.round(b / a); buf[o + 3] = Math.round((a / n) * 255); }
    }
  }
  return png(size, size, buf);
}

for (const s of [16, 48, 128]) {
  const file = join(outDir, `icon${s}.png`);
  writeFileSync(file, render(s));
  console.log('wrote', file);
}
