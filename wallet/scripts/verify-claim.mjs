import {closeSync, openSync, readFileSync, readSync} from 'node:fs';
import init, {verify_testnet_claim} from '../chrome-ext/wasm/tensorcash_wallet_core.js';

const MAX_RECEIPT_BYTES = 4096;

function receiptText(file) {
  const fd = file === '-' ? 0 : openSync(file, 'r');
  try {
    const buf = Buffer.alloc(MAX_RECEIPT_BYTES + 1);
    let n = 0;
    while (n < buf.length) {
      const count = readSync(fd, buf, n, buf.length - n, null);
      if (count === 0) break;
      n += count;
    }
    if (n > MAX_RECEIPT_BYTES) throw new Error('Claim JSON exceeds 4 KiB');
    return new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}).decode(buf.subarray(0, n));
  } finally {
    if (file !== '-') closeSync(fd);
  }
}

try {
  const args = process.argv.slice(2);
  if (args.length > 1) throw new Error('Usage: node scripts/verify-claim.mjs [receipt.json|-]');
  const receipt = receiptText(args[0] ?? '-');
  const wasm = readFileSync(new URL('../chrome-ext/wasm/tensorcash_wallet_core_bg.wasm', import.meta.url));
  await init({module_or_path: wasm});
  const verified = JSON.parse(verify_testnet_claim(receipt));
  if (verified.valid !== true) throw new Error('Claim signature is invalid');
  console.log(JSON.stringify(verified));
} catch (error) {
  const reason = typeof error === 'string' ? error : error?.message ?? 'Claim verification failed';
  console.log(JSON.stringify({valid: false, error: reason}));
  process.exitCode = 1;
}
