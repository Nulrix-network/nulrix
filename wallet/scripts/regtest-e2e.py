#!/usr/bin/env python3
"""Isolated localhost-only smoke/E2E, no GPU. Requires built extension and gateway."""
import argparse
import hashlib
import json
import os
import pathlib
import select
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
ZEBRAD_SHA256 = '3addbc9d992c3820277228109794f8b9437a14580a91f7a0778b1330160569a8'


def run(out_path, zebra, miner, gateway, ironwood=False):
    rpc_port, peer_port, gateway_port = (38732, 38733, 18780) if ironwood else (38632, 38633, 18680)
    loopback = '127.0.0.1'
    endpoint = f'{loopback}:{rpc_port}'
    api = f'http://{loopback}:{gateway_port}'
    assert len({rpc_port,peer_port,gateway_port}) == 3
    for port in (rpc_port,peer_port,gateway_port):
        with socket.socket() as probe:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind((loopback, port))
    sha = hashlib.sha256()
    with zebra.open('rb') as binary:
        for chunk in iter(lambda: binary.read(1024 * 1024), b''):
            sha.update(chunk)
    assert sha.hexdigest() == ZEBRAD_SHA256
    with tempfile.TemporaryDirectory(prefix='wallet-regtest-') as work_str:
        work = pathlib.Path(work_str)
        procs = []
        logs = {}
        def start(tag, *argv):
            log = work / f'{tag}.log'
            logs[tag] = log
            with log.open('wb') as out:
                p = subprocess.Popen([str(v) for v in argv], stdin=subprocess.DEVNULL, stdout=out, stderr=out, cwd=work,
                                     env={**os.environ,'CUDA_VISIBLE_DEVICES':'','TENSORCASH_REGTEST_TINY':'1','RAYON_NUM_THREADS':'2','TOKIO_WORKER_THREADS':'2'})
            procs.append(p)
            return p
        def finish(p):
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(15)
                except subprocess.TimeoutExpired:
                    p.kill()
                    p.wait(5)
        def local_json(url, body=None):
            req=urllib.request.Request(url,json.dumps(body).encode() if body is not None else None,
                                       {'Content-Type':'application/json'})
            try:
                with OPENER.open(req,timeout=10) as res:
                    return json.load(res)
            except urllib.error.HTTPError as ex:
                raise RuntimeError(f'HTTP {ex.code}: {ex.read(2048)!r}') from ex
        def rpc(name, params=None):
            result=local_json(f'http://{endpoint}/',{'jsonrpc':'2.0','id':1,'method':name,'params':params or []})
            if result.get('error'):
                raise RuntimeError(f'RPC {name}: {result["error"]}')
            return result['result']
        def until(predicate, timeout=45):
            deadline=time.monotonic()+timeout
            error=None
            while time.monotonic()<deadline:
                try:
                    if predicate():
                        return
                except (OSError,RuntimeError) as ex:
                    error=ex
                time.sleep(0.3)
            raise RuntimeError(f'bounded readiness timed out: {error}')
        def node(tag, miner_addr, expect_height):
            conf=work/'zebrad.toml'
            conf.write_text(f'''[network]
network = "Regtest"
listen_addr = "{loopback}:{peer_port}"
cache_dir = false
initial_testnet_peers = []
[state]
cache_dir = "{work}/state"
ephemeral = false
should_backup_non_finalized_state = true
debug_skip_non_finalized_state_backup_task = true
[rpc]
listen_addr = "{endpoint}"
enable_cookie_auth = false
debug_force_finished_sync = true
[mining]
miner_address = "{miner_addr}"
extra_coinbase_data = "wallet-regtest-e2e"
''')
            process=start(tag,zebra,'--config',conf,'start')
            def ready():
                if process.poll() is not None:
                    raise RuntimeError(f'{tag} stopped')
                return rpc('getblockcount')==expect_height
            until(ready)
            return process
        def mine(count):
            p=start(f'mining-{len(procs)}',miner,'mine','--rpc',endpoint,'--count',str(count),'--profile','TINY')
            assert p.wait(timeout=120)==0, 'CPU Regtest mining helper failed'
        def bal(addr):
            return local_json(f'{api}/v1/address/{addr}/balance')
        result={}
        try:
            script=HERE/'wasm-e2e.mjs'
            if ironwood:
                iwlog=work/'wasm.log'
                logs['wasm']=iwlog
                with iwlog.open('wb') as stderr:
                    wasm=subprocess.Popen(['node',str(HERE/'wasm-ironwood-e2e.mjs'),api],
                        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=stderr,text=True,cwd=work)
                procs.append(wasm)
                def iw(*args):
                    wasm.stdin.write(json.dumps(args)+'\n'); wasm.stdin.flush()
                    if not select.select([wasm.stdout],[],[],300)[0]:
                        raise RuntimeError(f'WASM {args[0]} timed out')
                    line=wasm.stdout.readline()
                    assert line, f'WASM exited unexpectedly: {wasm.poll()}'
                    response=json.loads(line)
                    if not response['ok']:
                        raise RuntimeError(response)
                    return response['value']
                ac=iw('accounts')
                a,b,s=[ac[k]['t'] for k in ['A','B','S']]
            else:
                ac=json.loads(subprocess.check_output(['node',str(script),'accounts'],text=True,timeout=15))
                a,b,s=[ac[k]['address'] for k in ['A','B','S']]
            n=node('node-funding',a,0)
            g=start('gateway',gateway,'--bind',f'{loopback}:{gateway_port}','--node-rpc',endpoint,'--network','regtest','--cors-origin','*','--rate-limit-rpm','120')
            until(lambda:g.poll() is None and local_json(f'{api}/v1/health')['network']=='regtest')
            mine(102)
            assert rpc('getblockcount')==102
            first=bal(a)
            assert first['tip_height']==102 and first['spendable_zat']>0 and first['immature_zat']>0
            assert first['balance_zat']==first['spendable_zat']+first['immature_zat']
            utxos=local_json(f'{api}/v1/address/{a}/utxos')['utxos']
            assert any(u['confirmations']==99 and u['is_coinbase'] and not u['spendable'] for u in utxos)
            assert any(u['confirmations']==100 and u['is_coinbase'] and u['spendable'] for u in utxos)
            assert sum(u['satoshis'] for u in utxos if u['spendable'])==first['spendable_zat']
            result['funded']=first
            finish(n)
            node('node-confirmation',s,102)  # Change only the temp Regtest coinbase recipient.
            result['transfers']=[]
            if ironwood:
                iw('warmup')
                for mode,height in [('shield',103),('private',104),('unshield',105)]:
                    tx=iw('sign',mode)
                    assert tx['block_height']==height
                    def in_template():
                        tpl=rpc('getblocktemplate',[{'capabilities':[]}])
                        return tx['txid'] in {t.get('txid',t.get('hash')) for t in tpl.get('transactions',[])}
                    until(in_template)
                    mine(1)
                    until(lambda:rpc('getblockcount')==height)
                    raw=rpc('getrawtransaction',[tx['txid'],1])
                    assert raw['version']==7 and raw['confirmations']>=1,raw
                    tx.update(mode=mode,**iw('verify',height,tx['txid']))
                    result['transfers'].append(tx)
                    print(f'Ironwood {mode}: confirmed at {height}',file=__import__('sys').stderr,flush=True)
                result['wasm']=iw('metrics')
                wasm.stdin.close()
                assert wasm.wait(15)==0
            else:
                for mode, amount in [('p2pkh',25000),('tex',37000)]:
                    before_a,before_b=bal(a),bal(b)
                    tx=json.loads(subprocess.check_output(['node',str(script),'send',api,mode,str(amount)],text=True,timeout=45))
                    assert tx['estimate_immature_zat']==before_a['immature_zat']
                    def in_template():
                        tpl=rpc('getblocktemplate',[{'capabilities':[]}])
                        return tx['txid'] in {t.get('txid',t.get('hash')) for t in tpl.get('transactions',[])}
                    until(in_template)
                    mine(1)
                    until(lambda:rpc('getblockcount')==tx['tip_height']+1)
                    raw=rpc('getrawtransaction',[tx['txid'],1]); assert raw['version']==7 and raw['confirmations']>=1, raw
                    after_a,after_b=bal(a),bal(b)
                    assert before_a['balance_zat']-after_a['balance_zat']==amount+tx['fee_zat']
                    assert after_b['spendable_zat']-before_b['spendable_zat']==amount
                    tx.update(kind=mode,block_height=after_b['tip_height'],a_before=before_a['balance_zat'],a_after=after_a['balance_zat'],b_before=before_b['balance_zat'],b_after=after_b['balance_zat'])
                    result['transfers'].append(tx)
                history=local_json(f'{api}/v1/address/{b}/txs?limit=25')
                assert all(t['txid'] in json.dumps(history) for t in result['transfers'])
                result['history']=history
        finally:
            for p in reversed(procs):
                finish(p)
            for tag,path in logs.items():
                with path.open('rb') as f:
                    f.seek(max(0,path.stat().st_size-16_384))
                    (out_path/f'{tag}.log').write_bytes(f.read())
        for port in (rpc_port,peer_port,gateway_port):
            with socket.socket() as probe:
                assert probe.connect_ex((loopback,port))!=0, f'port {port} not released'
        result['ports_released']=[rpc_port,peer_port,gateway_port]
        print(json.dumps(result,indent=2))

if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('--ironwood',action='store_true')
    p.add_argument('--out',type=pathlib.Path,required=True)
    p.add_argument('--zebra',type=pathlib.Path,default=ROOT/'dist/tensorcash-testnet0-linux-x86_64/bin/zebrad')
    p.add_argument('--miner',type=pathlib.Path,default=ROOT/'node/zebra/target/release/examples/tensorcash_regtest_tx')
    p.add_argument('--gateway',type=pathlib.Path,default=ROOT/'wallet/target/release/tensorcash-wallet-api')
    a=p.parse_args(); a.out.mkdir(parents=True,exist_ok=True)
    run(a.out.resolve(),a.zebra.resolve(strict=True),a.miner.resolve(strict=True),a.gateway.resolve(strict=True),a.ironwood)
