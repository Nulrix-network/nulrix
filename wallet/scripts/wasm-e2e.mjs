import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {createCore} from '../chrome-ext/core.js';
import init, {generate_mnemonic,validate_mnemonic,derive_account,validate_address,estimate_fee,build_signed_v7_tx,sign_testnet_claim,verify_testnet_claim} from '../chrome-ext/wasm/tensorcash_wallet_core.js';
await init({module_or_path:readFileSync(new URL('../chrome-ext/wasm/tensorcash_wallet_core_bg.wasm',import.meta.url))});
// Public deterministic fixtures for this isolated test only. Never fund on a live network.
const entropy=n=>new Uint8Array(32).fill(n);
const phrases=[13,27,47].map(n=>generate_mnemonic(entropy(n)));
assert(phrases.every(p=>validate_mnemonic(p)&&p.split(' ').length===24));
const [A,B,S]=phrases.map(p=>JSON.parse(derive_account(p,'regtest',0)));
for(const acct of [A,B,S]) {
  assert(acct.address.startsWith('tm')&&acct.tex_address.startsWith('textest1'));
  assert(validate_address(acct.address,'regtest')&&validate_address(acct.tex_address,'regtest'));
  assert(!validate_address(acct.address,'mainnet'));
}
const [, , mode, gateway, destType, amountRaw]=process.argv;
if(mode==='accounts') { console.log(JSON.stringify({A,B,S})); }
else if(mode==='send') {
  const amount=BigInt(amountRaw);
  const destination=destType==='tex'?B.tex_address:B.address;
  const r=await fetch(`${gateway}/v1/address/${A.address}/utxos`,{signal:AbortSignal.timeout(20000)});
  const body=await r.json(); assert(r.ok,JSON.stringify(body));
  assert(body.utxos.some(u=>u.is_coinbase&&!u.spendable)&&body.utxos.some(u=>u.spendable));
  const utxos=JSON.stringify(body.utxos); const tip=body.tip_height;
  const q=JSON.parse(estimate_fee(utxos,destination,amount,tip,'regtest'));
  const tx=JSON.parse(build_signed_v7_tx(phrases[0],'regtest',0,utxos,destination,amount,tip,entropy(destType==='tex'?61:59)));
  assert.equal(q.fee_zat,2000); assert.equal(tx.fee_zat,q.fee_zat); assert.equal(tx.change_zat,q.change_zat);
  assert.match(tx.raw_tx_hex,/^07000080[\da-f]+$/);
  const broadcast=await fetch(`${gateway}/v1/tx/broadcast`,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({raw_tx_hex:tx.raw_tx_hex}),signal:AbortSignal.timeout(20000)});
  const response=await broadcast.json(); assert(broadcast.ok,JSON.stringify(response)); assert.equal(response.txid,tx.txid_hex);
  console.log(JSON.stringify({txid:tx.txid_hex,fee_zat:tx.fee_zat,amount_zat:Number(amount),tip_height:tip,destination,estimate_immature_zat:q.immature_zat}));
} else if(mode==='smoke') {
  const pkh=JSON.parse(derive_account(phrases[0],'regtest',0)).address;
  const alphabet='123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz';
  let n=0n; for (const c of pkh) n=n*58n+BigInt(alphabet.indexOf(c));
  const pkhHex=n.toString(16).slice(-48,-8);
  const u={txid:'01'.repeat(32),vout:0,satoshis:100000,height:3,confirmations:100,script_hex:`76a914${pkhHex}88ac`,is_coinbase:true,spendable:true};
  const tx=JSON.parse(build_signed_v7_tx(phrases[0],'regtest',0,JSON.stringify([u]),B.tex_address,25000n,102,entropy(77)));
  assert.equal(tx.fee_zat,2000); assert.equal(tx.change_zat,73000); assert.match(tx.raw_tx_hex,/^07000080/);
  const payout = JSON.parse(derive_account(phrases[1], 'mainnet', 0));
  const sender = JSON.parse(derive_account(phrases[0], 'testnet0', 0));
  const snapshot = 'ab'.repeat(32);
  const adapter = createCore({sign_testnet_claim,verify_testnet_claim});
  for (const [address, kind] of [[payout.address,'p2pkh'],[payout.tex_address,'tex'],[payout.shielded_address,'shielded']]) {
    const claim = sign_testnet_claim(phrases[0], 0, address, snapshot);
    const verified = JSON.parse(verify_testnet_claim(claim));
    assert.deepEqual(adapter.signTestnetClaim(phrases[0], 0, address, snapshot), JSON.parse(claim));
    assert.deepEqual(adapter.verifyTestnetClaim(claim), verified);
    assert.deepEqual(verified, {valid:true,version:1,testnet_address:sender.address,mainnet_address:address,
      mainnet_address_kind:kind,snapshot_sha256:snapshot});
    assert.equal(claim, sign_testnet_claim(phrases[0], 0, address, snapshot));
    assert.throws(() => verify_testnet_claim(JSON.stringify({...JSON.parse(claim), snapshot_sha256:'00'.repeat(32)})));
  }
  assert.throws(() => sign_testnet_claim(phrases[0], 0, sender.address, snapshot));
  console.log(JSON.stringify({smoke:'PASS',txid:tx.txid_hex,fee_zat:tx.fee_zat,claims:'PASS (p2pkh, tex, shielded; tampering rejected)'}));
} else { throw new Error('Expected accounts, smoke, or send'); }
