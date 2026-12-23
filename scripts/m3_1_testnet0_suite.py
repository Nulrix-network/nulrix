#!/usr/bin/env python3
"""
TensorCash Milestone M3.1 — Isolated Testnet-0 (`TNC\\x02`) Verification Suite:
  T1: Native 116-byte Testnet-0 genesis (`bits=1e00ffff`, ASERT anchor diff=16,777,216),
      NU8 (Ironwood + V7) at height 1, and stepped Protocol Dev Fund (7.5% / 92.5%) in live V7 coinbase.
  T2: Node-side RPC rejection (`sendrawtransaction`) of a wire-valid serialized Orchard transaction.
  T3: Cross-network P2P isolation: Regtest (`TNC\\xff`) node dialing Testnet-0 (`TNC\\x02`) is rejected (0 peers).
  T4 (optional `--with-v100-mine`): Live V100 GPU mining at real Testnet-0 anchor difficulty (16,777,216,
      2 GiB MAINNET DAG) via `tensorcash_pool --node-rpc`, verifying mined block 1 Dev Fund payout on disk
      and P2P sync to a second Testnet-0 peer node (`Node T2`).

Usage:
  python3 scripts/m3_1_testnet0_suite.py [--with-v100-mine] [--v100-duration 35] [--out-dir <path>]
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
from typing import Any, Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parent.parent
ZEBRAD_BIN = ROOT / "node" / "zebra" / "target" / "release" / "zebrad"
TX_UTIL_BIN = ROOT / "node" / "zebra" / "target" / "release" / "examples" / "tensorcash_regtest_tx"
POOL_BIN = ROOT / "crates" / "tensorhash" / "target" / "release" / "tensorcash_pool"
MINER_BIN = ROOT / "miner" / "cuda" / "tensorhash_miner"
LOOPBACK = "127.0.0.1"

DEV_FUND_ADDR = "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL"
MINER_ADDR = "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F"


def rpc_raw(
    port: int,
    method: str,
    params: Optional[List[Any]] = None,
    timeout: float = 15.0,
) -> Tuple[Any, Optional[Dict[str, Any]]]:
    payload = json.dumps({
        "jsonrpc": "2.0",
        "id": "m31",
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
    return data.get("result"), data.get("error")


def rpc_call(port: int, method: str, params: Optional[List[Any]] = None, timeout: float = 15.0) -> Any:
    res, err = rpc_raw(port, method, params=params, timeout=timeout)
    if err:
        raise RuntimeError(f"RPC {method} on :{port} failed: {err}")
    return res


def http_get_json(port: int, path: str = "/stats", timeout: float = 5.0) -> Dict[str, Any]:
    conn = http.client.HTTPConnection(LOOPBACK, port, timeout=timeout)
    try:
        conn.request("GET", path)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8")
        if resp.status != 200:
            raise RuntimeError(f"HTTP GET {path} on :{port} returned {resp.status}")
        return json.loads(raw)
    finally:
        conn.close()


def wait_rpc_ready(port: int, timeout_s: float = 30.0) -> int:
    deadline = time.monotonic() + timeout_s
    last_err = None
    while time.monotonic() < deadline:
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
    timeout_s: float = 60.0,
) -> str:
    deadline = time.monotonic() + timeout_s
    last = (None, None)
    while time.monotonic() < deadline:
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


def run_tx_util(args: List[str], timeout_s: float = 60.0) -> Dict[str, Any]:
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
    network: str,
    state_dir: Path,
    p2p_port: int,
    rpc_port: int,
    peers: List[str],
    extra_tag: str,
    force_synced: bool = False,
    miner_addr: Optional[str] = MINER_ADDR,
) -> None:
    peers_toml = ", ".join(f'"{p}"' for p in peers)
    mining_block = ""
    if miner_addr:
        mining_block = f"""
[mining]
miner_address = "{miner_addr}"
extra_coinbase_data = "{extra_tag}"
"""
    cfg = f"""[network]
network = "{network}"
listen_addr = "{LOOPBACK}:{p2p_port}"
cache_dir = false
initial_testnet_peers = [{peers_toml}]

[state]
cache_dir = "{state_dir}"
ephemeral = false
should_backup_non_finalized_state = true
debug_skip_non_finalized_state_backup_task = true

[rpc]
listen_addr = "{LOOPBACK}:{rpc_port}"
enable_cookie_auth = false
debug_force_finished_sync = {"true" if force_synced else "false"}
{mining_block}"""
    cfg_path.write_text(cfg, encoding="utf-8")


def read_vm_hwm_kib(pid: int) -> Optional[int]:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmHWM:"):
                return int(line.split()[1])
    except Exception:
        return None
    return None


class ManagedProc:
    def __init__(self, name: str, cmd: List[str], log_path: Path, env_extra: Optional[Dict[str, str]] = None):
        self.name = name
        self.log_path = log_path
        env = os.environ.copy()
        if env_extra:
            env.update(env_extra)
        self.log_f = open(log_path, "ab")
        self.proc = subprocess.Popen(
            cmd,
            stdout=self.log_f,
            stderr=subprocess.STDOUT,
            env=env,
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
    parser = argparse.ArgumentParser(description="TensorCash M3.1 Testnet-0 Verification Suite")
    parser.add_argument("--with-v100-mine", action="store_true", help="Run live V100 mining on Testnet-0 (diff 16,777,216)")
    parser.add_argument("--v100-duration", type=int, default=40, help="Seconds to mine on V100 when --with-v100-mine is set")
    parser.add_argument("--out-dir", type=str, default="", help="Output directory for logs and report")
    args = parser.parse_args()

    for b in (ZEBRAD_BIN, TX_UTIL_BIN):
        if not b.exists():
            print(f"ERROR: missing binary {b}", file=sys.stderr)
            return 2
    if args.with_v100_mine:
        for b in (POOL_BIN, MINER_BIN):
            if not b.exists():
                print(f"ERROR: missing binary {b}", file=sys.stderr)
                return 2

    (ROOT / "tmp").mkdir(parents=True, exist_ok=True)
    work_dir = (
        Path(args.out_dir)
        if args.out_dir
        else Path(tempfile.mkdtemp(prefix="m31-testnet0-", dir=ROOT / "tmp"))
    )
    work_dir.mkdir(parents=True, exist_ok=True)
    print(f"[M3.1] work_dir={work_dir}")

    report: Dict[str, Any] = {"work_dir": str(work_dir), "scenarios": {}}
    running: List[ManagedProc] = []

    try:
        # Ports: Testnet-0 T1 (28333/28332), Testnet-0 T2 (28343/28342), Regtest R1 (38433/38432), Pool (13433/13434)
        cfg_t1 = work_dir / "testnet_t1.toml"
        cfg_t2 = work_dir / "testnet_t2.toml"
        cfg_r1 = work_dir / "regtest_r1.toml"

        write_node_config(cfg_t1, "Testnet", work_dir / "state_t1", 28333, 28332, [], "Testnet0-T1", force_synced=True)
        write_node_config(
            cfg_t2,
            "Testnet",
            work_dir / "state_t2",
            28343,
            28342,
            [f"{LOOPBACK}:28333"],
            "Testnet0-T2",
            force_synced=False,
        )
        write_node_config(
            cfg_r1,
            "Regtest",
            work_dir / "state_r1",
            38433,
            38432,
            [f"{LOOPBACK}:28333"],
            "Regtest-Probe",
            force_synced=True,
        )

        # ------------------------------------------------------------------
        # T1: Testnet-0 Genesis, `116 B` Header, ASERT Anchor `16,777,216`,
        #     NU8/V7 & Live Stepped Dev Fund (`92.5%` / `7.5%`) in Coinbase Template
        # ------------------------------------------------------------------
        print("[M3.1][T1] Starting Testnet-0 bootstrap node T1...")
        node_t1 = ManagedProc("node_t1", [str(ZEBRAD_BIN), "--config", str(cfg_t1), "start"], work_dir / "node_t1.log")
        running.append(node_t1)
        h0 = wait_rpc_ready(28332)
        assert h0 == 0, f"expected fresh Testnet-0 tip height 0, got {h0}"

        bc_info = rpc_call(28332, "getblockchaininfo")
        gen_hash = rpc_call(28332, "getblockhash", [0])
        gen_hdr_hex = rpc_call(28332, "getblockheader", [gen_hash, False])
        gen_hdr_obj = rpc_call(28332, "getblockheader", [gen_hash, True])
        assert bc_info["chain"] == "test", f"unexpected chain: {bc_info['chain']}"
        assert gen_hash == "bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20", gen_hash
        assert gen_hdr_obj["time"] == 1797796800, gen_hdr_obj["time"]
        assert len(gen_hdr_hex) == 232, f"expected 116-byte (232 hex) genesis header, got {len(gen_hdr_hex)//2} bytes"
        assert gen_hdr_obj["version"] == 1, f"expected genesis version 1, got {gen_hdr_obj['version']}"
        assert gen_hdr_obj["bits"] == "1e00ffff", f"expected genesis bits 1e00ffff, got {gen_hdr_obj['bits']}"

        tpl = rpc_call(28332, "getblocktemplate")
        assert tpl["height"] == 1, f"expected template height 1, got {tpl['height']}"
        assert tpl["version"] == 1, f"expected template header version 1, got {tpl['version']}"
        assert tpl["bits"] == "1e00ffff", f"expected block 1 bits 1e00ffff (diff 16,777,216), got {tpl['bits']}"

        cb_info = run_tx_util(["inspect-coinbase", "--tx-hex", tpl["coinbasetxn"]["data"]])
        assert cb_info["version"] == 7, f"expected V7 coinbase on Testnet-0 height 1, got v{cb_info['version']}"
        assert cb_info["is_coinbase"] is True and cb_info["height"] == 1
        out_vals = sorted(o["value_zat"] for o in cb_info["outputs"])
        # Block 1 slow-start total = 1.0 TNC = 100,000,000 zat -> 7.5% Dev Fund (7,500,000) + 92.5% Miner (92,500,000)
        assert out_vals == [7_500_000, 92_500_000], f"unexpected Testnet-0 block 1 coinbase split: {cb_info['outputs']}"
        print(
            f"[M3.1][T1] PASS: Testnet-0 genesis={gen_hash[:16]}.. (116 B, bits=1e00ffff); "
            f"block 1 V7 coinbase outputs={out_vals} (7.5% Dev Fund + 92.5% Miner)"
        )
        report["scenarios"]["T1_testnet0_genesis_and_dev_fund_template"] = {
            "status": "PASS",
            "chain": bc_info["chain"],
            "genesis_hash": gen_hash,
            "genesis_header_bytes": len(gen_hdr_hex) // 2,
            "genesis_bits": gen_hdr_obj["bits"],
            "template_height": tpl["height"],
            "template_bits": tpl["bits"],
            "coinbase_version": cb_info["version"],
            "coinbase_outputs_zat": out_vals,
            "dev_fund_address": DEV_FUND_ADDR,
        }

        # ------------------------------------------------------------------
        # T2: Node-Side RPC Rejection of Wire-Valid Serialized Orchard Transaction
        # ------------------------------------------------------------------
        print("[M3.1][T2] Testing node-side RPC rejection of serialized V6 Orchard transaction...")
        raw_orchard = run_tx_util(["build-raw-orchard-tx"])
        assert raw_orchard["orchard_actions"] == 2
        res_orch, err_orch = rpc_raw(28332, "sendrawtransaction", [raw_orchard["hex"]])
        assert err_orch is not None and res_orch is None, (
            f"CRITICAL: zebrad accepted serialized Orchard tx via sendrawtransaction! res={res_orch}"
        )
        # LegacyCode::Verify is -25 in Zebra (Deserialization is -22); ensure it reached consensus verification
        err_code = err_orch.get("code")
        err_msg = str(err_orch.get("message", ""))
        assert err_code != -22, f"expected consensus verify error, got deserialization error: {err_orch}"
        assert "NegativeOrchardValueBalance" in err_msg or "orchard" in err_msg.lower(), (
            f"expected Orchard consensus rejection message, got: {err_orch}"
        )
        print(f"[M3.1][T2] PASS: zebrad RPC rejected serialized Orchard tx: code={err_code} msg='{err_msg}'")
        report["scenarios"]["T2_node_side_orchard_rpc_rejection"] = {
            "status": "PASS",
            "orchard_txid": raw_orchard["txid"],
            "orchard_actions": raw_orchard["orchard_actions"],
            "rpc_error_code": err_code,
            "rpc_error_message": err_msg,
        }

        # ------------------------------------------------------------------
        # T3: Cross-Network P2P Isolation (`TNC\\xff` Regtest vs `TNC\\x02` Testnet-0)
        # ------------------------------------------------------------------
        print("[M3.1][T3] Testing P2P magic isolation: Regtest (TNC\\xff) dialing Testnet-0 (TNC\\x02)...")
        node_r1 = ManagedProc(
            "node_r1",
            [str(ZEBRAD_BIN), "--config", str(cfg_r1), "start"],
            work_dir / "node_r1.log",
            env_extra={"TENSORCASH_REGTEST_TINY": "1"},
        )
        running.append(node_r1)
        wait_rpc_ready(38432)
        regtest_gen_hash = rpc_call(38432, "getblockhash", [0])
        assert regtest_gen_hash != gen_hash, "Regtest and Testnet-0 must have distinct genesis hashes"

        # Give P2P dialer time to attempt connection & fail handshake on magic mismatch
        time.sleep(5.0)
        info_t1 = rpc_call(28332, "getinfo")
        info_r1 = rpc_call(38432, "getinfo")
        assert info_t1["connections"] == 0, f"Testnet-0 accepted Regtest peer! connections={info_t1['connections']}"
        assert info_r1["connections"] == 0, f"Regtest connected to Testnet-0 peer! connections={info_r1['connections']}"
        node_r1.stop()
        running.remove(node_r1)
        print(
            f"[M3.1][T3] PASS: 0 cross-network connections (Testnet-0={gen_hash[:12]}.. vs Regtest={regtest_gen_hash[:12]}..)"
        )
        report["scenarios"]["T3_cross_network_p2p_isolation"] = {
            "status": "PASS",
            "testnet0_genesis": gen_hash,
            "regtest_genesis": regtest_gen_hash,
            "testnet0_connections": info_t1["connections"],
            "regtest_connections": info_r1["connections"],
        }

        # ------------------------------------------------------------------
        # T4 (Optional): Live V100 Mining on Testnet-0 (`diff=16,777,216`, `2 GiB DAG`)
        #               + Dev Fund Payout Verification + Second Testnet-0 Peer Sync
        # ------------------------------------------------------------------
        if args.with_v100_mine:
            print(f"[M3.1][T4] Starting Testnet-0 peer T2 + Stratum pool + V100 miner ({args.v100_duration}s)...")
            # Separate T3's negative handshake history from T4's positive one.
            # Both dial from loopback; keep the normal Zebra per-IP protection.
            node_t1.stop()
            running.remove(node_t1)
            node_t1 = ManagedProc("node_t1_t4", [str(ZEBRAD_BIN), "--config", str(cfg_t1), "start"], work_dir / "node_t1_t4.log")
            running.append(node_t1)
            assert wait_rpc_ready(28332) == 0
            assert rpc_call(28332, "getblockhash", [0]) == gen_hash
            node_t2 = ManagedProc("node_t2", [str(ZEBRAD_BIN), "--config", str(cfg_t2), "start"], work_dir / "node_t2.log")
            running.append(node_t2)
            wait_rpc_ready(28342)

            # Wait for TNC\x02 P2P handshake between T2 and T1 before mining so blocks propagate via gossip
            p2p_deadline = time.monotonic() + 25.0
            while time.monotonic() < p2p_deadline:
                try:
                    if rpc_call(28342, "getinfo", timeout=3.0).get("connections", 0) >= 1:
                        break
                except Exception:
                    pass
                time.sleep(0.3)

            else:
                raise RuntimeError("Node T2 did not complete a Testnet-0 P2P handshake with T1")

            journal_path = work_dir / "t4_pool_ledger.jsonl"
            pool = ManagedProc(
                "pool_t4",
                [
                    str(POOL_BIN),
                    "--bind", f"{LOOPBACK}:13433",
                    "--http", f"{LOOPBACK}:13434",
                    "--node-rpc", f"{LOOPBACK}:28332",
                    "--share-diff", "524288",
                    "--journal", str(journal_path),
                ],
                work_dir / "pool_t4.log",
            )
            running.append(pool)

            # Wait for pool HTTP telemetry readiness
            deadline = time.monotonic() + 30.0
            while time.monotonic() < deadline:
                try:
                    st0 = http_get_json(13434)
                    if st0.get("mode") == "zebra-rpc":
                        break
                except Exception:
                    pass
                time.sleep(0.3)

            miner_log = work_dir / "miner_v100.log"
            miner_env = os.environ.copy()
            miner_env["CUDA_VISIBLE_DEVICES"] = "0"
            with open(miner_log, "wb") as mf:
                m_proc = subprocess.run(
                    [
                        str(MINER_BIN),
                        "--stratum", f"{LOOPBACK}:13433",
                        "--worker", "tnc0.v100",
                        "--streams", "4",
                        "--duration", str(args.v100_duration),
                    ],
                    stdout=mf,
                    stderr=subprocess.STDOUT,
                    env=miner_env,
                    timeout=args.v100_duration + 60,
                )
            assert m_proc.returncode == 0, f"V100 miner exited with {m_proc.returncode}"

            # Give pool poller 1s to reconcile mainchain counters
            time.sleep(1.5)
            pool_stats = http_get_json(13434)
            tip_t1_h = rpc_call(28332, "getblockcount")
            tip_t1_hash = rpc_call(28332, "getbestblockhash")
            assert tip_t1_h >= 1, f"expected >= 1 Testnet-0 block mined at diff 16,777,216 in {args.v100_duration}s"
            block1_id = rpc_call(28332, "getblockhash", [1])
            # The pool journal uses wire byte order; Zebra RPC displays the reversed hash.
            block1_wire_id = bytes.fromhex(block1_id)[::-1].hex()
            with journal_path.open(encoding="utf-8") as journal:
                block1_pool = next((entry for entry in map(json.loads, journal)
                                    if entry.get("type") == "block" and entry.get("block_id") == block1_wire_id), None)
            assert block1_pool is not None and block1_pool["worker"] == "tnc0.v100", block1_pool

            # Verify Testnet-0 peer T2 synced over TNC\x02 P2P
            wait_height_and_hash(28342, tip_t1_h, tip_t1_hash, timeout_s=120.0)
            info_t2 = rpc_call(28342, "getinfo")
            assert info_t2["connections"] >= 1, "Node T2 should have active TNC\\x02 peer connection"

            # Inspect mined block 1 on peer T2: confirm 116 B header, V7 coinbase, 7.5% Dev Fund + 92.5% Miner
            blk1_t2 = rpc_call(28342, "getblock", ["1", 2])
            blk1_hdr_hex = rpc_call(28342, "getblockheader", [blk1_t2["hash"], False])
            cb1 = blk1_t2["tx"][0]
            assert blk1_t2["hash"] == block1_id and blk1_t2["bits"] == "1e00ffff", blk1_t2
            assert len(blk1_hdr_hex) == 232, f"mined block 1 header bytes = {len(blk1_hdr_hex)//2}"
            assert cb1["version"] == 7, f"mined block 1 coinbase version = {cb1['version']}"
            vouts_by_addr: Dict[str, int] = {}
            for vo in cb1["vout"]:
                addrs_list = vo.get("scriptPubKey", {}).get("addresses", [])
                if addrs_list:
                    vouts_by_addr[addrs_list[0]] = vouts_by_addr.get(addrs_list[0], 0) + int(vo["valueZat"])
            assert vouts_by_addr.get(DEV_FUND_ADDR) == 7_500_000, f"Dev Fund payout mismatch: {vouts_by_addr}"
            assert vouts_by_addr.get(MINER_ADDR) == 92_500_000, f"Miner payout mismatch: {vouts_by_addr}"

            t1_hwm = read_vm_hwm_kib(node_t1.proc.pid)
            t2_hwm = read_vm_hwm_kib(node_t2.proc.pid)
            print(
                f"[M3.1][T4] PASS: V100 mined {tip_t1_h} Testnet-0 blocks (block 1 bits=1e00ffff, pool diff={block1_pool['block_diff']}); "
                f"T2 synced over TNC\\x02 P2P; block 1 payouts={vouts_by_addr}; "
                f"T1 VmHWM={t1_hwm} KiB, T2 VmHWM={t2_hwm} KiB"
            )
            report["scenarios"]["T4_live_v100_testnet0_mining_and_p2p_sync"] = {
                "status": "PASS",
                "duration_sec": args.v100_duration,
                "tip_height": tip_t1_h,
                "tip_hash": tip_t1_hash,
                "t2_synced_height": rpc_call(28342, "getblockcount"),
                "t2_connections": info_t2["connections"],
                "block1_header_bytes": len(blk1_hdr_hex) // 2,
                "block1_bits": blk1_t2["bits"],
                "block1_id": block1_id,
                "block1_pool_difficulty": block1_pool["block_diff"],
                "block1_coinbase_version": cb1["version"],
                "block1_payouts_zat": vouts_by_addr,
                "pool_stats": pool_stats,
                "node_t1_vm_hwm_kib": t1_hwm,
                "node_t2_vm_hwm_kib": t2_hwm,
            }
        else:
            report["scenarios"]["T4_live_v100_testnet0_mining_and_p2p_sync"] = {
                "status": "SKIP",
                "reason": "--with-v100-mine not set",
            }

        report["overall"] = "PASS"
        out_json = work_dir / "m3_1_report.json"
        out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"[M3.1] ALL REQUESTED SCENARIOS PASSED -> {out_json}")
        return 0
    finally:
        for p in reversed(running):
            p.stop()


if __name__ == "__main__":
    raise SystemExit(main())
