// Optional development-only Playwright runner; no extension/runtime dependency.
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import {mkdtemp,rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {resolve,join} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

export async function launchChromiumWallet() {
  const dependency=process.env.TCW_PLAYWRIGHT_MODULE;
  assert(dependency,'Set TCW_PLAYWRIGHT_MODULE to a local playwright-core module entry');
  const {chromium}=await import(pathToFileURL(resolve(dependency)).href);
  const root=fileURLToPath(new URL('../chrome-ext',import.meta.url));
  const profile=await mkdtemp(join(tmpdir(),'tcw-chromium-e2e-'));
  let context;
  try {
    context=await chromium.launchPersistentContext(profile,{
      channel:'chromium',headless:true,timeout:12000,
      ...(process.env.TCW_CHROMIUM_BINARY ? {executablePath: process.env.TCW_CHROMIUM_BINARY}:{}),
      args:[`--disable-extensions-except=${root}`,`--load-extension=${root}`,'--disable-gpu','--no-zygote'],
    });
    const svc=context.serviceWorkers()[0] ?? await context.waitForEvent('serviceworker',{timeout:20_000});
    const id=new URL(svc.url()).host;
    assert(id);
    const open=async()=>{
      const page=await context.newPage();
      await page.goto(`chrome-extension://${id}/popup.html`);
      return page;
    };
    async function waitJob(page,id,statuses,ms) {
      return page.evaluate(({id,statuses,ms})=>new Promise((resolve,reject)=>{
        const key=`tcw_job_${id}`;
        const cleanup=()=>{clearTimeout(timer); chrome.storage.onChanged.removeListener(listener);};
        const accept=job=>{ if(statuses.includes(job?.status)){cleanup();resolve(job);} };
        const listener=(changes,area)=>{if(area==='local' && changes[key]) accept(changes[key].newValue);};
        const timer=setTimeout(()=>{cleanup();reject(new Error(`Timed out waiting for ${statuses.join('/')} for ${id}`));},ms);
        chrome.storage.onChanged.addListener(listener);
        chrome.storage.local.get(key).then(items=>accept(items[key]),e=>{cleanup();reject(e);});
      }),{id,statuses,ms});
    }
    return {
      async warmup() {
        const page=await open();
        try {
          const r=await page.evaluate(()=>chrome.runtime.sendMessage({type:'warmup'}));
          assert(r?.ok,JSON.stringify(r));
          return r;
        } finally { await page.close(); }
      },
      async send({phrase,req,url,fvkHex}) {
        const jobId=randomUUID();
        const input={type:'ironwood-send',id:jobId,url,mode:req.mode,network:req.network,phrase,request:req,fvkHex};
        const popup=await open(), monitor=await open();
        const started=performance.now();
        try {
          // The result must not rely on this page or this message's response port.
          await popup.evaluate(message=>{void chrome.runtime.sendMessage(message).catch(()=>{});},input);
          const before=await waitJob(monitor,jobId,['proving','failed'],12_000);
          assert.equal(before.status,'proving',JSON.stringify(before));
          await popup.close();
          const after=await waitJob(monitor,jobId,['sent','failed','unconfirmed'],110_000);
          assert.equal(after.status,'sent',JSON.stringify(after));
          assert.match(after.txid,/^[a-f0-9]{64}$/);
          const snapshot=await monitor.evaluate(()=>chrome.storage.local.get(null));
          const text=JSON.stringify(snapshot);
          assert(!text.includes(phrase));
          assert(!text.includes(fvkHex));
          if(req.memo) assert(!text.includes(req.memo));
          return {txid:after.txid,fee_zat:Number(after.fee_zat),popup_closed_while_proving:true,chromium_job_ms:+(performance.now()-started).toFixed(2),...Number.isFinite(after.prove_ms)?{chromium_prove_ms:after.prove_ms}:{}};
        } finally { await popup.close(); await monitor.close(); }
      },
      async close() {try {await context.close();} finally {await rm(profile,{recursive:true,force:true});}},
    };
  } catch (e) { if(context) await context.close(); await rm(profile,{recursive:true,force:true}); throw e; }
}
