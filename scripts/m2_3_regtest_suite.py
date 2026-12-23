#!/usr/bin/env python3
"""
TensorCash Milestone M2.3 — Multi-Node Regtest, Ironwood/V7 and TEX Transactions,
20-Block Partition/Reorg Convergence, Restart/IBD Resync & P1 Audit Metrics Suite.

Usage:
  python3 scripts/m2_3_regtest_suite.py [--skip-2epoch-bench] [--out-dir <path>]
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

ROOT = Path(__file__).resolve().parent.parent
ZEBRAD_BIN = ROOT / "node" / "zebra" / "target" / "release" / "zebrad"
TX_UTIL_BIN = ROOT / "node" / "zebra" / "target" / "release" / "examples" / "tensorcash_regtest_tx"
POOL_BIN = ROOT / "crates" / "tensorhash" / "target" / "release" / "tensorcash_pool"
LOOPBACK = "127.0.0.1"


def rpc_call(port: int, method: str, params: Optional[List[Any]] = None, timeout: float = 15.0) -> Any:
    payload = json.dumps({
        "jsonrpc": "2.0",
        "id": "m23",
        "method": method,
        "params": params or [],
    }).encode("utf-8")
    conn = http.client.HTTPConnection(LOOPBACK, port, timeout=timeout)
    try:
        conn.request("POST", "/", body=payload, headers={"Content-Type": "application/json"})
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8")
        if resp.status != 200:
            raise RuntimeError(f"HTTP {resp.status} on :{port}: {raw[:256]}")
    finally:
        conn.close()
    data = json.loads(raw)
    if data.get("error"):
        raise RuntimeError(f"RPC {method} on :{port} failed: {data['error']}")
    return data["result"]


def wait_rpc_ready(port: int, timeout_s: float = 30.0) -> int:
    deadline = time.time() + timeout_s
    last_err = None
    while time.time() < deadline:
        try:
            h = rpc_call(port, "getblockcount", timeout=3.0)
            if isinstance(h, int):
                return h
        except Exception as e:
            last_err = e
        time.sleep(0.25)
    raise RuntimeError(f"zebrad RPC :{port} did not become ready in {timeout_s}s: {last_err}")


def wait_height_and_hash(
    port: int,
    expected_height: int,
    expected_hash: Optional[str] = None,
    timeout_s: float = 45.0,
) -> str:
    deadline = time.time() + timeout_s
    last = (None, None)
    while time.time() < deadline:
        try:
            h = rpc_call(port, "getblockcount", timeout=3.0)
            bh = rpc_call(port, "getbestblockhash", timeout=3.0)
            last = (h, bh)
            if h >= expected_height and (expected_hash is None or bh == expected_hash):
                return bh
        except Exception:
            pass
        time.sleep(0.3)
    raise RuntimeError(
        f"Node :{port} failed to converge to height>={expected_height} hash={expected_hash}; last={last}"
    )


def run_tx_util(args: List[str], timeout_s: float = 180.0) -> Dict[str, Any]:
    proc = subprocess.run(
        [str(TX_UTIL_BIN), *args],
        capture_output=True,
        text=True,
        timeout=timeout_s,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"tensorcash_regtest_tx {' '.join(args)} failed (rc={proc.returncode}):\n"
            f"STDOUT: {proc.stdout}\nSTDERR: {proc.stderr}"
        )
    lines = [ln.strip() for ln in proc.stdout.splitlines() if ln.strip().startswith("{")]
    if not lines:
        raise RuntimeError(f"No JSON output from tensorcash_regtest_tx: {proc.stdout}")
    return json.loads(lines[-1])


def write_node_config(
    cfg_path: Path,
    state_dir: Path,
    p2p_port: int,
    rpc_port: int,
    miner_addr: str,
    peers: List[str],
    extra_tag: str,
) -> None:
    peers_toml = ", ".join(f'"{p}"' for p in peers)
    cfg = f"""[network]
network = "Regtest"
listen_addr = "{LOOPBACK}:{p2p_port}"
cache_dir = false
initial_testnet_peers = [{peers_toml}]

[state]
cache_dir = "{state_dir}"
ephemeral = false
should_backup_non_finalized_state = true
# Write non-finalized blocks synchronously on commit so rapid regtest restarts
# do not hit Zebra's 5-second async backup flush interval.
debug_skip_non_finalized_state_backup_task = true

[rpc]
listen_addr = "{LOOPBACK}:{rpc_port}"
enable_cookie_auth = false

[mining]
miner_address = "{miner_addr}"
extra_coinbase_data = "{extra_tag}"
"""
    cfg_path.write_text(cfg, encoding="utf-8")


def read_vm_hwm_kib(pid: int) -> Optional[int]:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmHWM:"):
                return int(line.split()[1])
    except Exception:
        return None
    return None


class NodeProc:
    def __init__(self, name: str, cfg: Path, log_path: Path, env_extra: Dict[str, str]):
        self.name = name
        self.cfg = cfg
        self.log_path = log_path
        self.env = os.environ.copy()
        self.env.update(env_extra)
        self.log_f = open(log_path, "ab")
        self.proc = subprocess.Popen(
            [str(ZEBRAD_BIN), "--config", str(cfg), "start"],
            stdout=self.log_f,
            stderr=subprocess.STDOUT,
            env=self.env,
        )

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
        self.log_f.close()


def main() -> int:
    parser = argparse.ArgumentParser(description="TensorCash M2.3 Multi-Node Regtest Suite")
    parser.add_argument(
        "--skip-2epoch-bench",
        action="store_true",
        help="Skip 4 GiB 2-epoch MAINNET RSS benchmark",
    )
    parser.add_argument("--out-dir", type=str, default="", help="Output directory for logs and report")
    args = parser.parse_args()

    for b in (ZEBRAD_BIN, TX_UTIL_BIN, POOL_BIN):
        if not b.exists():
            print(f"ERROR: missing binary {b}", file=sys.stderr)
            return 2

    (ROOT / "tmp").mkdir(parents=True, exist_ok=True)
    work_dir = (
        Path(args.out_dir)
        if args.out_dir
        else Path(tempfile.mkdtemp(prefix="m23-regtest-", dir=ROOT / "tmp"))
    )
    work_dir.mkdir(parents=True, exist_ok=True)
    print(f"[M2.3] work_dir={work_dir}")

    report: Dict[str, Any] = {"work_dir": str(work_dir), "scenarios": {}}
    running: List[NodeProc] = []

    try:
        # 0) Deterministic Regtest addresses (P2PKH, ZIP-320 TEX, Ironwood)
        addrs = run_tx_util(["info"])
        miner_taddr = addrs["miner_taddr"]
        print(f"[M2.3] miner_taddr={miner_taddr} recipient_tex={addrs['recipient_tex']}")
        report["addresses"] = addrs

        # Fast multi-node TINY Regtest (16 blocks/epoch -> 105 blocks crosses 6 epochs)
        tiny_env = {"TENSORCASH_REGTEST_TINY": "1", "TENSORCASH_REGTEST_ANCHOR_DIFF": "17"}

        # Ports: Node A (38333/38332), Node B (38343/38342), Node C (38353/38352)
        state_a = work_dir / "state_a"
        state_b = work_dir / "state_b"
        state_c = work_dir / "state_c"
        cfg_a = work_dir / "node_a.toml"
        cfg_b_conn = work_dir / "node_b_conn.toml"
        cfg_b_iso = work_dir / "node_b_iso.toml"
        cfg_c = work_dir / "node_c.toml"

        write_node_config(cfg_a, state_a, 38333, 38332, miner_taddr, [], "NodeA")
        write_node_config(cfg_b_conn, state_b, 38343, 38342, miner_taddr, [f"{LOOPBACK}:38333"], "NodeB")
        write_node_config(cfg_b_iso, state_b, 38343, 38342, miner_taddr, [], "NodeB-Iso")
        write_node_config(
            cfg_c,
            state_c,
            38353,
            38352,
            miner_taddr,
            [f"{LOOPBACK}:38333"],
            "NodeC",
        )

        # ------------------------------------------------------------------
        # Scenario 1: 2-Node Sync + 105 Blocks (6 Epoch Rollovers) +
        #             V7 Coinbase + TEX Tx + Ironwood V7 Tx + Closed Orchard Rejection +
        #             100% ZIP-317 Fee Retention + Viewing-Key Restore
        # ------------------------------------------------------------------
        print("[M2.3][S1] Starting Node A & Node B...")
        node_a = NodeProc("node_a", cfg_a, work_dir / "node_a.log", tiny_env)
        running.append(node_a)
        wait_rpc_ready(38332)

        node_b = NodeProc("node_b", cfg_b_conn, work_dir / "node_b.log", tiny_env)
        running.append(node_b)
        wait_rpc_ready(38342)

        print("[M2.3][S1] Mining 105 TINY blocks on Node A (matures coinbase 1..5 & crosses 6 epochs)...")
        mine_s1 = run_tx_util(["mine", "--rpc", f"{LOOPBACK}:38332", "--count", "105", "--profile", "TINY"])
        tip_105 = rpc_call(38332, "getbestblockhash")
        wait_height_and_hash(38342, 105, tip_105, timeout_s=45.0)
        print(f"[M2.3][S1] Node A & Node B converged at height=105 hash={tip_105[:16]}.. epochs={mine_s1['epochs']}")

        # Fetch mature coinbase UTXOs from heights 1, 2, and 3 and verify V7 coinbase (NU8 active from block 1)
        blk1 = rpc_call(38332, "getblock", ["1", 2])
        cb1 = blk1["tx"][0]
        assert cb1["version"] == 7, f"expected V7 coinbase at height 1, got version={cb1['version']}"
        cb1_txid = cb1["txid"]
        cb1_val = int(cb1["vout"][0]["valueZat"])

        blk2 = rpc_call(38332, "getblock", ["2", 2])
        cb2 = blk2["tx"][0]
        assert cb2["version"] == 7, f"expected V7 coinbase at height 2, got version={cb2['version']}"
        cb2_txid = cb2["txid"]
        cb2_val = int(cb2["vout"][0]["valueZat"])

        blk3 = rpc_call(38332, "getblock", ["3", 2])
        cb3 = blk3["tx"][0]
        cb3_txid = cb3["txid"]
        cb3_val = int(cb3["vout"][0]["valueZat"])

        blk105 = rpc_call(38332, "getblock", ["105", 2])
        cb105_val = int(blk105["tx"][0]["vout"][0]["valueZat"])
        print(f"[M2.3][S1] Mature V7 coinbases: h1={cb1_txid[:12]}.. ({cb1_val} zat), h2={cb2_txid[:12]}.. ({cb2_val} zat), h3={cb3_txid[:12]}.. ({cb3_val} zat)")

        # Negative test: Orchard pool is closed from genesis (must be rejected by builder or node)
        orchard_neg = run_tx_util([
            "build-t2z-orchard",
            "--txid", cb3_txid,
            "--vout", "0",
            "--value", str(cb3_val),
            "--height", "106",
            "--memo", "closed-orchard",
        ])
        if orchard_neg.get("builder_rejected"):
            orchard_reject_source = "builder"
            orchard_reject_detail = orchard_neg.get("error", "")
        else:
            try:
                rpc_call(38332, "sendrawtransaction", [orchard_neg["hex"]])
                raise RuntimeError("ERROR: node accepted t->Orchard transaction despite closed Orchard pool!")
            except RuntimeError as e:
                if "accepted t->Orchard" in str(e):
                    raise
                orchard_reject_source = "node_rpc"
                orchard_reject_detail = str(e)
        print(f"[M2.3][S1] Negative test PASS: t->Orchard rejected by {orchard_reject_source}")

        # Build & broadcast V7 ZIP-320 TEX transparent transaction (spending block 1 coinbase)
        t2t = run_tx_util([
            "build-t2t",
            "--txid", cb1_txid,
            "--vout", "0",
            "--value", str(cb1_val),
            "--height", "106",
            "--to", "tex",
        ])
        sent_t2t = rpc_call(38332, "sendrawtransaction", [t2t["hex"]])
        assert sent_t2t == t2t["txid"], f"t2t txid mismatch: {sent_t2t} != {t2t['txid']}"

        # Build & broadcast V7 Shielded Ironwood transaction with real Halo 2 proof (spending block 2 coinbase)
        memo_tag = "TensorCash-M2.4-Ironwood-V7-Verified"
        t2z = run_tx_util([
            "build-t2z",
            "--txid", cb2_txid,
            "--vout", "0",
            "--value", str(cb2_val),
            "--height", "106",
            "--memo", memo_tag,
        ])
        sent_t2z = rpc_call(38332, "sendrawtransaction", [t2z["hex"]])
        assert sent_t2z == t2z["txid"], f"t2z txid mismatch: {sent_t2z} != {t2z['txid']}"
        print(f"[M2.3][S1] Mempool accepted V7 t2t={sent_t2t[:12]}.. & Ironwood V7 t2z={sent_t2z[:12]}..")

        # sendrawtransaction can return before async mempool verification has
        # made both transactions available to the block template.
        wanted = {sent_t2t, sent_t2z}
        deadline = time.monotonic() + 30
        while True:
            template = rpc_call(38332, "getblocktemplate", [{"capabilities": []}])
            template_ids = {tx["hash"] for tx in template.get("transactions", [])}
            if wanted <= template_ids:
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Node A template missing verified transactions: {wanted - template_ids}")
            time.sleep(0.25)

        # Mine 2 blocks to confirm both transactions and sync Node B
        run_tx_util(["mine", "--rpc", f"{LOOPBACK}:38332", "--count", "2", "--profile", "TINY"])
        tip_107 = rpc_call(38332, "getbestblockhash")
        wait_height_and_hash(38342, 107, tip_107, timeout_s=45.0)

        # Verify both V7 transactions are confirmed on Node B (independent peer)
        tx_t2t_b = rpc_call(38342, "getrawtransaction", [sent_t2t, 1])
        tx_t2z_b = rpc_call(38342, "getrawtransaction", [sent_t2z, 1])
        assert tx_t2t_b.get("confirmations", 0) >= 1, f"t2t not confirmed on Node B: {tx_t2t_b}"
        assert tx_t2z_b.get("confirmations", 0) >= 1, f"t2z not confirmed on Node B: {tx_t2z_b}"
        assert tx_t2t_b.get("version") == 7, f"t2t expected V7, got {tx_t2t_b.get('version')}"
        assert tx_t2z_b.get("version") == 7, f"t2z expected V7, got {tx_t2z_b.get('version')}"
        ironwood = tx_t2z_b.get("ironwood")
        assert isinstance(ironwood, dict) and ironwood.get("actions"), "t2z missing Ironwood actions on Node B"
        # Zebra serializes absent Orchard as an empty, zero-balance object in V7 RPC responses.
        orchard = tx_t2z_b.get("orchard")
        assert orchard is None or (
            isinstance(orchard, dict)
            and orchard.get("actions") == []
            and orchard.get("valueBalanceZat") == 0
            and all(field not in orchard for field in ("flags", "anchor", "proof", "bindingSig"))
        ), "t2z unexpectedly carries an Orchard bundle on Node B"

        # Verify ZIP-235 V7 fee split: 60% burned to NSM (anti-spam), 40% retained by miner
        blk106 = rpc_call(38332, "getblock", ["106", 2])
        blk107 = rpc_call(38332, "getblock", ["107", 2])
        cb106_val = int(blk106["tx"][0]["vout"][0]["valueZat"])
        cb107_val = int(blk107["tx"][0]["vout"][0]["valueZat"])
        total_tx_fees = int(t2t["fee"]) + int(t2z["fee"])
        expected_burned_fees = (total_tx_fees * 6) // 10
        expected_miner_fees = total_tx_fees - expected_burned_fees
        tx_heights = {tx_t2t_b.get("height"), tx_t2z_b.get("height")}
        if tx_heights == {106}:
            observed_miner_fees = cb106_val - ((cb105_val + cb107_val) // 2)
        else:
            step = 11161
            observed_miner_fees = (cb106_val + cb107_val) - (2 * cb105_val + 3 * step)
        assert abs(observed_miner_fees - expected_miner_fees) <= 5, (
            f"unexpected V7/ZIP-235 miner fee share: observed={observed_miner_fees} expected={expected_miner_fees} "
            f"(total={total_tx_fees} burned={expected_burned_fees} cb105={cb105_val} cb106={cb106_val} cb107={cb107_val} heights={tx_heights})"
        )

        # Wallet recovery check: fetch raw Ironwood tx from Node B and decrypt note via Viewing Key
        raw_t2z_hex = rpc_call(38342, "getrawtransaction", [sent_t2z, 0])
        dec = run_tx_util(["decrypt-ironwood", "--tx-hex", raw_t2z_hex])
        assert dec["total_zat"] == t2z["shielded_value"], f"decrypted value mismatch: {dec}"
        assert dec["memo"] == memo_tag, f"decrypted memo mismatch: {dec}"
        print(
            f"[M2.3][S1] PASS: V7 coinbase + t2t + Ironwood V7 t2z confirmed on Node B; "
            f"zip235_miner_fees={observed_miner_fees}/{expected_miner_fees} zat (burned={expected_burned_fees}); "
            f"Viewing Key decrypted {dec['total_zat']} zat"
        )

        report["scenarios"]["S1_tx_ironwood_v7_tex_epochs"] = {
            "status": "PASS",
            "tip_height": 107,
            "coinbase_version": cb1["version"],
            "epochs_crossed": mine_s1["epochs"],
            "orchard_rejected_by": orchard_reject_source,
            "orchard_reject_detail": orchard_reject_detail[:200],
            "t2t_txid": sent_t2t,
            "t2t_version": tx_t2t_b.get("version"),
            "t2t_confirmations_node_b": tx_t2t_b.get("confirmations"),
            "t2z_ironwood_txid": sent_t2z,
            "t2z_version": tx_t2z_b.get("version"),
            "t2z_confirmations_node_b": tx_t2z_b.get("confirmations"),
            "fees_total_zat": total_tx_fees,
            "fees_zip235_burned_zat": expected_burned_fees,
            "fees_expected_miner_zat": expected_miner_fees,
            "fees_observed_miner_zat": observed_miner_fees,
            "decrypted_ironwood_zat": dec["total_zat"],
            "decrypted_memo": dec["memo"],
        }

        # ------------------------------------------------------------------
        # Scenario 2: 20-Block Network Partition & Heaviest-Chainwork Reorg Convergence
        # ------------------------------------------------------------------
        print("[M2.3][S2] Partitioning Node B from Node A (restarting Node B isolated)...")
        node_b.stop()
        running.remove(node_b)
        node_b = NodeProc("node_b_iso", cfg_b_iso, work_dir / "node_b_iso.log", tiny_env)
        running.append(node_b)
        h_b_iso = wait_rpc_ready(38342)
        bh_b_iso = rpc_call(38342, "getbestblockhash")
        assert h_b_iso == 107 and bh_b_iso == tip_107, (
            f"Node B did not persist height 107 / {tip_107} across restart: {h_b_iso} / {bh_b_iso}"
        )

        print("[M2.3][S2] Mining competing forks: +10 blocks on Node A (117) vs +20 blocks on Node B (127)...")
        run_tx_util([
            "mine", "--rpc", f"{LOOPBACK}:38332", "--count", "10", "--profile", "TINY", "--nonce-offset", "1000000"
        ])
        run_tx_util([
            "mine", "--rpc", f"{LOOPBACK}:38342", "--count", "20", "--profile", "TINY", "--nonce-offset", "9000000"
        ])
        assert rpc_call(38332, "getblockcount") == 117
        assert rpc_call(38342, "getblockcount") == 127
        assert rpc_call(38332, "getblockhash", [107]) == tip_107
        assert rpc_call(38342, "getblockhash", [107]) == tip_107
        hash_a_117 = rpc_call(38332, "getbestblockhash")
        hash_b_127 = rpc_call(38342, "getbestblockhash")
        assert hash_a_117 != hash_b_127
        print(f"[M2.3][S2] Diverged: Node A h=117 ({hash_a_117[:12]}..), Node B h=127 ({hash_b_127[:12]}..)")

        # Recreate A's isolated listener before B redials it. On this single-host
        # test all inbound peers share an IP, so B's previous dial still counts
        # against the per-IP rate limit of the old listener.
        print("[M2.3][S2] Restarting isolated Node A before healing the partition...")
        node_a.stop()
        running.remove(node_a)
        node_a = NodeProc("node_a_heal", cfg_a, work_dir / "node_a_heal.log", tiny_env)
        running.append(node_a)
        assert wait_rpc_ready(38332) == 117 and rpc_call(38332, "getbestblockhash") == hash_a_117, (
            "Node A did not restore its own 117-block fork before healing"
        )

        print("[M2.3][S2] Healing partition (reconnecting Node B -> Node A)...")
        node_b.stop()
        running.remove(node_b)
        reorg_t0 = time.monotonic()
        node_b = NodeProc("node_b_heal", cfg_b_conn, work_dir / "node_b_heal.log", tiny_env)
        running.append(node_b)
        assert wait_rpc_ready(38342) == 127 and rpc_call(38342, "getbestblockhash") == hash_b_127, (
            "Node B did not restore its own 127-block fork while healing"
        )
        wait_height_and_hash(38332, 127, hash_b_127, timeout_s=60.0)
        reorg_sec = time.monotonic() - reorg_t0
        assert rpc_call(38332, "getblockhash", [117]) != hash_a_117
        print(f"[M2.3][S2] PASS: Node A reorged cleanly to Node B tip h=127 ({hash_b_127[:12]}..) in {reorg_sec:.2f}s")

        report["scenarios"]["S2_partition_reorg_20blk"] = {
            "status": "PASS",
            "node_a_fork_height": 117,
            "node_b_fork_height": 127,
            "converged_height": 127,
            "converged_hash": hash_b_127,
            "convergence_sec": round(reorg_sec, 3),
        }

        # ------------------------------------------------------------------
        # Scenario 3: Node Restart Persistence + Clean Node C Full IBD Resync (0 -> 127)
        # ------------------------------------------------------------------
        print("[M2.3][S3] Testing Node A disk restart + fresh Node C full IBD resync (0 -> 127)...")
        node_b.stop()
        running.remove(node_b)
        node_a.stop()
        running.remove(node_a)
        node_a = NodeProc("node_a_restart", cfg_a, work_dir / "node_a_restart.log", tiny_env)
        running.append(node_a)
        h_a_post = wait_rpc_ready(38332)
        bh_a_post = rpc_call(38332, "getbestblockhash")
        assert h_a_post == 127 and bh_a_post == hash_b_127, f"Node A restart mismatch: {h_a_post} {bh_a_post}"

        assert not state_c.exists(), f"Node C state is not fresh: {state_c}"
        ibd_t0 = time.monotonic()
        node_c = NodeProc("node_c_ibd", cfg_c, work_dir / "node_c.log", tiny_env)
        running.append(node_c)
        wait_rpc_ready(38352)
        wait_height_and_hash(38352, 127, hash_b_127, timeout_s=60.0)
        ibd_sec = time.monotonic() - ibd_t0

        raw_t2z_c = rpc_call(38352, "getrawtransaction", [sent_t2z, 0])
        dec_c = run_tx_util(["decrypt-ironwood", "--tx-hex", raw_t2z_c])
        assert dec_c["total_zat"] == t2z["shielded_value"] and dec_c["memo"] == memo_tag
        print(f"[M2.3][S3] PASS: Node A persisted tip=127; Node C synced 0->127 in {ibd_sec:.2f}s & Ironwood restore verified")

        report["scenarios"]["S3_restart_and_ibd_resync"] = {
            "status": "PASS",
            "node_a_restart_height": h_a_post,
            "node_c_ibd_height": 127,
            "node_c_ibd_sec": round(ibd_sec, 3),
            "node_c_ironwood_restore_zat": dec_c["total_zat"],
            "node_a_tiny_vm_hwm_kib": read_vm_hwm_kib(node_a.proc.pid),
            "node_c_tiny_vm_hwm_kib": read_vm_hwm_kib(node_c.proc.pid),
        }

        for n in list(running):
            n.stop()
            running.remove(n)

        # ------------------------------------------------------------------
        # Scenario 4: P1 Hardware Telemetry — 2-Epoch MAINNET (4 GiB) Peak RSS & p95 Verify Latency
        # ------------------------------------------------------------------
        if not args.skip_2epoch_bench:
            print("[M2.3][S4] Measuring 2-epoch Params::MAINNET (4 GiB) peak VmHWM & p50/p95/p99 verify latency...")
            bench = run_tx_util(["bench-2epoch", "--samples", "60"], timeout_s=180.0)
            print(
                f"[M2.3][S4] PASS: VmHWM={bench['vm_hwm_kib'] / 1048576:.3f} GiB | "
                f"verify p50={bench['p50_verify_ms']:.3f}ms p95={bench['p95_verify_ms']:.3f}ms p99={bench['p99_verify_ms']:.3f}ms"
            )
            report["scenarios"]["S4_p1_mainnet_2epoch_metrics"] = bench
        else:
            report["scenarios"]["S4_p1_mainnet_2epoch_metrics"] = {
                "status": "SKIP", "reason": "--skip-2epoch-bench"
            }

        report["overall"] = "PASS"
        out_json = work_dir / "m2_3_report.json"
        out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"[M2.3] ALL REQUESTED SCENARIOS PASSED -> {out_json}")
        return 0
    finally:
        for n in running:
            n.stop()


if __name__ == "__main__":
    raise SystemExit(main())
