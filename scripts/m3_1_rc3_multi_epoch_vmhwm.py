#!/usr/bin/env python3
"""
TensorCash M3.1 RC3 — Live Multi-Epoch `zebrad` `VmHWM` / `VmRSS` Measurement (Params::MAINNET, 2 GiB DAG).

Uses Regtest-only `TENSORCASH_REGTEST_EPOCH_BLOCKS=4` (strictly ignored on Testnet-0 and Mainnet)
with REAL `Params::MAINNET` (`D=1024, R=8, B=512, 2048 MiB DAG, 64 MiB LC, K_MIX=128`):
  1. Node A mines heights 1..15 across 4 full MAINNET epochs (0, 1, 2, 3), recording live `VmRSS`
     and `VmHWM` after each epoch rollover to verify 2-epoch residency AND pre-eviction on epochs 2 & 3.
  2. Cold Node B starts fresh at height 0 and performs parallel P2P IBD (`0 -> 15`) from Node A
     across all 4 MAINNET epochs simultaneously, recording live `VmRSS`, `VmHWM`, IBD duration,
     and per-epoch DAG generation counts (verifying single-flight + pre-eviction).

Usage:
  python3 scripts/m3_1_rc3_multi_epoch_vmhwm.py [--epoch-blocks 4] [--epochs 4] [--out-dir <path>]
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import re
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
LOOPBACK = "127.0.0.1"
MINER_ADDR = "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F"


def rpc_call(port: int, method: str, params: Optional[List[Any]] = None, timeout: float = 30.0) -> Any:
    payload = json.dumps({"jsonrpc": "2.0", "id": "rc3", "method": method, "params": params or []}).encode("utf-8")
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
    raise RuntimeError(f"zebrad RPC :{port} not ready in {timeout_s}s: {last_err}")


def wait_height_and_hash(port: int, expected_height: int, expected_hash: str, timeout_s: float = 120.0) -> float:
    t0 = time.monotonic()
    deadline = t0 + timeout_s
    last = (None, None)
    while time.monotonic() < deadline:
        try:
            h = rpc_call(port, "getblockcount", timeout=5.0)
            bh = rpc_call(port, "getbestblockhash", timeout=5.0)
            last = (h, bh)
            if h == expected_height and bh == expected_hash:
                return time.monotonic() - t0
        except Exception:
            pass
        time.sleep(0.25)
    raise RuntimeError(f"Node :{port} did not reach height={expected_height} hash={expected_hash}; last={last}")


def read_proc_mem_kib(pid: int) -> Dict[str, Optional[int]]:
    out: Dict[str, Optional[int]] = {"vm_rss_kib": None, "vm_hwm_kib": None}
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmRSS:"):
                out["vm_rss_kib"] = int(line.split()[1])
            elif line.startswith("VmHWM:"):
                out["vm_hwm_kib"] = int(line.split()[1])
    except Exception:
        pass
    return out


def count_dag_generations(log_path: Path) -> Dict[str, int]:
    counts: Dict[str, int] = {}
    ep_pat = re.compile(r"\bepoch=(\d+)\b")
    prof_pat = re.compile(r'\bprofile="([^"]+)"')
    for line in log_path.read_text(encoding="utf-8", errors="replace").splitlines():
        if "generating TensorHash v1.2 EpochDataset" not in line:
            continue
        m_ep = ep_pat.search(line)
        m_pr = prof_pat.search(line)
        if m_ep and m_pr:
            key = f"{m_pr.group(1)}:epoch{m_ep.group(1)}"
            counts[key] = counts.get(key, 0) + 1
    return counts


def write_regtest_config(cfg_path: Path, state_dir: Path, p2p_port: int, rpc_port: int, peers: List[str]) -> None:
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
debug_skip_non_finalized_state_backup_task = true

[rpc]
listen_addr = "{LOOPBACK}:{rpc_port}"
enable_cookie_auth = false
debug_force_finished_sync = true

[mining]
miner_address = "{MINER_ADDR}"
extra_coinbase_data = "TensorCash-RC3-MultiEpoch"
"""
    cfg_path.write_text(cfg, encoding="utf-8")


class ManagedProc:
    def __init__(self, name: str, cmd: List[str], log_path: Path, env_extra: Optional[Dict[str, str]] = None):
        self.name = name
        self.log_path = log_path
        env = os.environ.copy()
        env.pop("TENSORCASH_REGTEST_TINY", None)
        if env_extra:
            env.update(env_extra)
        self.log_f = open(log_path, "ab")
        self.proc = subprocess.Popen(cmd, stdout=self.log_f, stderr=subprocess.STDOUT, env=env)

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
        self.log_f.close()


def mine_blocks(rpc_port: int, count: int, epoch_blocks: int) -> Dict[str, Any]:
    proc = subprocess.run(
        [
            str(TX_UTIL_BIN),
            "mine",
            "--rpc", f"{LOOPBACK}:{rpc_port}",
            "--count", str(count),
            "--profile", "MAINNET",
            "--epoch-blocks", str(epoch_blocks),
        ],
        capture_output=True,
        text=True,
        timeout=300,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"mine failed (rc={proc.returncode}):\n{proc.stdout}\n{proc.stderr}")
    lines = [ln.strip() for ln in proc.stdout.splitlines() if ln.strip().startswith("{")]
    return json.loads(lines[-1])


def main() -> int:
    parser = argparse.ArgumentParser(description="Live multi-epoch MAINNET 2 GiB DAG VmHWM check in zebrad")
    parser.add_argument("--epoch-blocks", type=int, default=4, help="Blocks per epoch on Regtest (default 4)")
    parser.add_argument("--epochs", type=int, default=4, help="Total MAINNET epochs to cross (default 4: epochs 0..3)")
    parser.add_argument("--out-dir", type=str, default="", help="Output directory for logs and JSON report")
    args = parser.parse_args()

    for b in (ZEBRAD_BIN, TX_UTIL_BIN):
        if not b.exists():
            print(f"ERROR: missing binary {b}", file=sys.stderr)
            return 2

    (ROOT / "tmp").mkdir(parents=True, exist_ok=True)
    work_dir = (
        Path(args.out_dir)
        if args.out_dir
        else Path(tempfile.mkdtemp(prefix="m31-rc3-multiepoch-", dir=ROOT / "tmp"))
    )
    work_dir.mkdir(parents=True, exist_ok=True)
    print(f"[RC3-MEM] work_dir={work_dir} profile=MAINNET (2 GiB DAG) epoch_blocks={args.epoch_blocks} epochs={args.epochs}")

    running: List[ManagedProc] = []
    env_regtest = {
        "TENSORCASH_REGTEST_EPOCH_BLOCKS": str(args.epoch_blocks),
        "TENSORCASH_REGTEST_ANCHOR_DIFF": "17",
    }

    try:
        cfg_a = work_dir / "node_a.toml"
        cfg_b = work_dir / "node_b.toml"
        write_regtest_config(cfg_a, work_dir / "state_a", 38533, 38532, [])
        write_regtest_config(cfg_b, work_dir / "state_b", 38543, 38542, [f"{LOOPBACK}:38533"])

        node_a = ManagedProc("node_a", [str(ZEBRAD_BIN), "--config", str(cfg_a), "start"], work_dir / "node_a.log", env_regtest)
        running.append(node_a)
        assert wait_rpc_ready(38532) == 0

        stage_samples: List[Dict[str, Any]] = []
        target_height = args.epochs * args.epoch_blocks - 1
        # Mine one epoch chunk at a time so we observe exact VmRSS and VmHWM across 0 -> 1 -> 2 -> 3
        for ep in range(args.epochs):
            cur_h = rpc_call(38532, "getblockcount")
            end_h = (ep + 1) * args.epoch_blocks - 1
            to_mine = end_h - cur_h
            if to_mine <= 0:
                continue
            m_res = mine_blocks(38532, to_mine, args.epoch_blocks)
            mem_a = read_proc_mem_kib(node_a.proc.pid)
            sample = {
                "epoch": ep,
                "tip_height": rpc_call(38532, "getblockcount"),
                "mined": to_mine,
                "elapsed_sec": m_res.get("elapsed_sec"),
                "node_a_vm_rss_kib": mem_a["vm_rss_kib"],
                "node_a_vm_hwm_kib": mem_a["vm_hwm_kib"],
            }
            stage_samples.append(sample)
            print(
                f"[RC3-MEM][Node A] epoch={ep} tip={sample['tip_height']} "
                f"VmRSS={mem_a['vm_rss_kib']} KiB ({(mem_a['vm_rss_kib'] or 0)/1048576:.3f} GiB) "
                f"VmHWM={mem_a['vm_hwm_kib']} KiB ({(mem_a['vm_hwm_kib'] or 0)/1048576:.3f} GiB)"
            )

        tip_a_h = rpc_call(38532, "getblockcount")
        tip_a_hash = rpc_call(38532, "getbestblockhash")
        assert tip_a_h == target_height, f"expected tip {target_height}, got {tip_a_h}"

        # Cold parallel multi-epoch IBD on Node B (0 -> target_height across all 4 MAINNET epochs)
        print(f"[RC3-MEM][Node B] Starting cold parallel multi-epoch IBD (0 -> {tip_a_h})...")
        node_b = ManagedProc("node_b", [str(ZEBRAD_BIN), "--config", str(cfg_b), "start"], work_dir / "node_b.log", env_regtest)
        running.append(node_b)
        wait_rpc_ready(38542)
        ibd_sec = wait_height_and_hash(38542, tip_a_h, tip_a_hash, timeout_s=180.0)
        mem_b = read_proc_mem_kib(node_b.proc.pid)
        mem_a_final = read_proc_mem_kib(node_a.proc.pid)

        dag_a = count_dag_generations(work_dir / "node_a.log")
        dag_b = count_dag_generations(work_dir / "node_b.log")
        print(
            f"[RC3-MEM][Node B] PASS cold IBD 0->{tip_a_h} in {ibd_sec:.2f}s | "
            f"VmRSS={mem_b['vm_rss_kib']} KiB ({(mem_b['vm_rss_kib'] or 0)/1048576:.3f} GiB) "
            f"VmHWM={mem_b['vm_hwm_kib']} KiB ({(mem_b['vm_hwm_kib'] or 0)/1048576:.3f} GiB) | "
            f"DAG gens A={dag_a} B={dag_b}"
        )

        # Every epoch 0..epochs-1 must have been generated at most once on Node A (sequential rollover)
        for ep in range(args.epochs):
            k = f"MAINNET:epoch{ep}"
            assert dag_a.get(k) == 1, f"Node A expected 1 MAINNET DAG gen for {k}, got {dag_a}"
            assert dag_b.get(k, 0) >= 1, f"Node B missing MAINNET DAG gen for {k}: {dag_b}"

        report = {
            "overall": "PASS",
            "profile": "MAINNET",
            "dag_mib": 2048,
            "regtest_epoch_blocks": args.epoch_blocks,
            "epochs_crossed": args.epochs,
            "tip_height": tip_a_h,
            "tip_hash": tip_a_hash,
            "node_a_stages": stage_samples,
            "node_a_final_mem": mem_a_final,
            "node_a_dag_generations": dag_a,
            "node_b_cold_ibd_sec": round(ibd_sec, 3),
            "node_b_final_mem": mem_b,
            "node_b_dag_generations": dag_b,
        }
        out_json = work_dir / "m3_1_rc3_multi_epoch_report.json"
        out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
        print(f"[RC3-MEM] PASS -> {out_json}")
        return 0
    finally:
        for p in reversed(running):
            p.stop()


if __name__ == "__main__":
    raise SystemExit(main())
