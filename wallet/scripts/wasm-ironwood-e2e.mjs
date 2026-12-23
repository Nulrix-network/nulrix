import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import init, * as wasm from '../chrome-ext/wasm/tensorcash_wallet_core.js';
const bytes = readFileSync(new URL('../chrome-ext/wasm/tensorcash_wallet_core_bg.wasm', import.meta.url));
await init({module_or_path: bytes});
const gateway = process.argv[2];
const timing = {};
let browser;
const entropy = n => new Uint8Array(32).fill(n);
// Public, deterministic fixtures: do not use these accounts on a live network.
const accounts = Object.fromEntries(Object.entries({A:13, B:27, S:47}).map(([id,n]) => {
  const phrase=wasm.generate_mnemonic(entropy(n));
  const a=JSON.parse(wasm.derive_account(phrase,'regtest',0));
  assert.equal(wasm.address_kind(a.shielded_address,'regtest'),'shielded');
  assert(!wasm.validate_address(a.shielded_address,'mainnet'));
  return [id, {...a,phrase,state:''}];
}));
async function get(path, body) {
  assert.match(gateway, /^http:\/\/127\.0\.0\.1:18780$/);
  const r=await fetch(gateway+path, body ? {method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body),signal:AbortSignal.timeout(30_000)} : {signal:AbortSignal.timeout(30_000)});
  const data=await r.json(); assert(r.ok, `${path} HTTP ${r.status}: ${JSON.stringify(data)}`); return data;
}
function duration(key, fn) {
  const t=performance.now(); const result=fn(); timing[key]=+(performance.now()-t).toFixed(2); return result;
}
async function scan(a,height) {
  const from=a.state ? JSON.parse(a.state).synced_height+1 : 1;
  assert(from <= height);
  const batch=await get(`/v1/ironwood/blocks?from=${from}&limit=${height-from+1}`);
  assert.equal(batch.to,height);
  const r=JSON.parse(wasm.scan_ironwood_batch(a.state,a.fvk_hex,JSON.stringify(batch)));
  assert(!r.reorg_detected); assert.equal(r.synced_height,height);
  const s=await get(`/v1/ironwood/treestate/${height}`);
  assert.equal(r.synced_hash,s.hash); assert.equal(r.tree_root_hex,s.ironwood_root_hex); assert.equal(r.tree_size,s.ironwood_size);
  a.state=r.state_json;
  return r;
}
const commands = {
  accounts: () => Object.fromEntries(Object.entries(accounts).map(([k,a])=>[k, {t:a.address,z:a.shielded_address}])),
  async warmup() {
    if (process.env.TCW_PLAYWRIGHT_MODULE) {
      const {launchChromiumWallet}=await import('./chromium-ironwood-e2e.mjs');
      browser=await launchChromiumWallet();
      const t=performance.now();
      const r=await browser.warmup();
      timing.chromium_cold_warmup_ms=+(performance.now()-t).toFixed(2);
      if(Number.isFinite(r.warmup_ms)) timing.chromium_cold_proving_key_ms=r.warmup_ms;
    } else duration('proving_key_cold_ms',wasm.warmup_prover);
    return timing;
  },
  async sign(mode) {
    const {A,B}=accounts;
    const specs={shield:[A,A.shielded_address,50_000,102,'shield-v02-test',3000],private:[A,B.shielded_address,20_000,103,'private-ironwood-v7',2000],unshield:[B,B.address,10_000,104,'',3000]};
    const [a,destination,amount_zat,tip_height,memo,fee]=specs[mode];
    const utxos = mode==='shield' ? (await get(`/v1/address/${a.address}/utxos`)).utxos : [];
    const req={mode,network:'regtest',index:0,destination,amount_zat,tip_height,memo,utxos,state_json:a.state};
    const request=JSON.stringify(req);
    const q=JSON.parse(wasm.estimate_shielded_fee(request));
    assert.equal(q.fee_zat,fee);
    if(browser) {
      const tx=await browser.send({phrase:a.phrase,req,url:gateway,fvkHex:a.fvk_hex});
      assert.equal(tx.fee_zat,fee);
      return {...tx,block_height:tip_height+1,change_zat:q.change_zat,amount_zat};
    }
    const tx=JSON.parse(duration(mode+'_ms',()=>wasm.build_ironwood_transaction(a.phrase,request,entropy(tip_height+5))));
    assert.equal(tx.fee_zat,fee);assert.equal(tx.change_zat,q.change_zat);
    assert.match(tx.raw_tx_hex,/^07000080[\da-f]+$/);
    assert(tx.raw_tx_hex.length/2 <= 100*1024);
    const response=await get('/v1/tx/broadcast',{raw_tx_hex:tx.raw_tx_hex});
    assert.equal(response.txid,tx.txid_hex);
    return {txid:response.txid,block_height:tip_height+1,fee_zat:fee,change_zat:tx.change_zat,amount_zat,raw_bytes:tx.raw_tx_hex.length/2};
  },
  async verify(height,txid) {
    height=Number(height);
    const {A,B}=accounts;
    const a=await scan(A,height);
    const b=height>=104 ? await scan(B,height) : null;
    const spent=a.history.find(n=>n.value_zat===50_000 && n.memo==='shield-v02-test');
    assert(spent);
    const row={root:a.tree_root_hex,tree_size:a.tree_size,block_hash:a.synced_hash,a_shielded_zat:a.shielded_balance_zat};
    if(height===103) {
      assert.equal(spent.txid,txid); assert.equal(a.shielded_balance_zat,50_000); assert.equal(spent.spent_height,null);
      row.memo=spent.memo;
    } else {
      assert.equal(spent.spent_height,104); assert.equal(a.shielded_balance_zat,28_000);
      const change=a.unspent_notes.find(n=>n.value_zat===28_000 && n.scope==='Internal');assert(change);
      row.b_shielded_zat=b.shielded_balance_zat;
      row.a_internal_change_zat=change.value_zat;
      if(height===104) {
        assert.equal(spent.spent_txid,txid);assert.equal(change.txid,txid);assert.equal(b.shielded_balance_zat,20_000);
        const incoming=b.unspent_notes.find(n=>n.txid===txid);assert.equal(incoming.memo,'private-ironwood-v7');row.memo=incoming.memo;
      } else {
        const spentB=b.history.find(n=>n.value_zat===20_000);assert.equal(spentB.spent_height,105);assert.equal(spentB.spent_txid,txid);
        const c=b.unspent_notes.find(n=>n.txid===txid && n.scope==='Internal');assert.equal(c.value_zat,7000);assert.equal(b.shielded_balance_zat,7000);
        const t=await get(`/v1/address/${B.address}/balance`);assert.equal(t.spendable_zat,10_000);row.b_transparent_zat=t.spendable_zat;
      }
    }
    return row;
  },
  metrics:()=>({node:process.version,wasm_bytes:bytes.length,peak_process_rss_kib:process.resourceUsage().maxRSS,...timing}),
};
try {
for await (const line of createInterface({input:process.stdin})) {
  const [cmd,...argv]=JSON.parse(line);
  try { console.log(JSON.stringify({ok:true,value:await commands[cmd](...argv)})); }
  catch(e) { console.log(JSON.stringify({ok:false,error:String(e),stack:e?.stack})); break; }
}
} finally { if(browser) await browser.close(); }
