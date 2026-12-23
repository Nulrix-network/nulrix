# M3.2 48-Hour Multi-Node WAN Soak Test Report (Testnet-0)

**Window:** `2026-12-21T17:28:35Z` to `2026-12-23T17:46:01Z` (`48h 17m 26s`, `194` periodic telemetry samples at 15-minute intervals)
**Topology:** 3 nodes across WAN (`t1` local miner node + `seed1` US VPS + `seed2` EU Paris VPS), local Stratum pool (`tensorcash_pool`), and 1x `Tesla V100-SXM2-32GB` GPU miner (`tensorhash_miner`, 4 streams, `Params::MAINNET` 2 GiB DAG).
**Binaries Tested:** Pinned `m3.1-testnet0-rc3` (`ad01ce88454872f4cc58c5fa4537376db18e1a34`) release artifacts.

## 1. Executive Summary

- **Result:** **PASS.** All three nodes completed >48 hours of continuous Testnet-0 operation, reached height **`16,805`** (`16,795` synchronized across all 3 nodes at the final simultaneous 17:43:36 UTC sample; `0` tip divergence), crossed the live **Epoch 0 -> Epoch 1** boundary at block `16,384` without forks or OOM, and recorded **`0` orphaned blocks** and **`0` rejected blocks**.
- **Genesis Block Hash (all 3 nodes):** `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20` (`2026-12-20T20:00:00Z`, `bits=1e00ffff`).
- **ASERT Steady-State Accuracy (`blocks 7,000..16,808`, `9,808` blocks):** mean spacing **`15.042 s/block`** vs `15.000 s` target (`+0.28%`).
- **2-Epoch Bounded Memory (`zebrad`):** peak `VmHWM` after Epoch 1 generation stayed at **`4.162 - 4.351 GiB`** across all 3 nodes, with **`0 B` swap** on both VPS seeds and `0 KiB` `VmSwap` on `t1`'s `zebrad` process.
- **External VPS Fault Tolerance (`seed2`):** `seed2` experienced two ungraceful external VPS host resets (no OOM, no kernel panic, `0 B` swap); on both boots `systemd` automatically restarted `tensorcash-zebrad.service` in `7 s` and resynced to `100%` tip in `3m 26s` (first boot) and `7m 25s` (second boot) with zero manual intervention and zero chain divergence.

## 2. ASERT Convergence & Steady-State Spacing

Because block `1` was mined at `2026-12-21T17:28:35Z` (~21.5 hours after the fixed genesis timestamp `2026-12-20T20:00:00Z`), integer `ASERT` (`aserti3-2d`, `T=15s`, `tau=1800s`) behaved as designed in two distinct phases:

### Phase 1: Initial ASERT Schedule Catch-Up (`blocks 1..~6,500`)

| Block Range | End Timestamp (UTC) | End `bits` | Mean Spacing | Notes |
|---|---|---|---:|---|
| `1..1,001` | `2026-12-21T17:31:26Z` | `200f0f0f` | `0.17 s/blk` | Difficulty floor while catching up 21.5h schedule deficit |
| `1,001..2,001` | `2026-12-21T17:38:05Z` | `200f0f0f` | `0.40 s/blk` | Transient WAN tip lag (up to `180` blocks at `17:43:36Z`) |
| `2,001..3,001` | `2026-12-21T17:49:11Z` | `20063e70` | `0.67 s/blk` | ASERT difficulty rising smoothly |
| `3,001..4,001` | `2026-12-21T18:04:15Z` | `1f070070` | `0.90 s/blk` | Tip lag narrowed to `64` blocks (`17:58:36Z`) -> `22` blocks (`18:13:36Z`) |
| `4,001..5,001` | `2026-12-21T18:23:50Z` | `1e08bad6` | `1.18 s/blk` | Rapid convergence toward `15s` equilibrium |
| `5,001..6,001` | `2026-12-21T20:43:43Z` | `1e00af67` | `8.39 s/blk` | Entered steady-state difficulty band (`0` tip divergence thereafter) |

### Phase 2: Steady-State `15s` Window (`blocks 7,000..16,808`)

| Window | Blocks | Elapsed | Mean Spacing | Median / P95 / Max |
|---|---:|---:|---:|---|
| Full steady (`7,000..16,808`) | `9,808` | `147,532 s` | **`15.042 s/blk`** | `14.65 - 15.36 s/blk` per 1,000-block bucket |
| Pre-epoch steady (`7,000..16,383`) | `9,383` | `141,216 s` | **`15.050 s/blk`** | Stable `bits` `1e009944 - 1e00bb22` |
| Immediate pre-epoch (`16,184..16,383`) | `199` | `3,161 s` | `15.884 s/blk` | median `10 s`, p95 `42 s`, max `81 s` |
| Post-epoch (`16,384..16,800`) | `416` | `6,153 s` | `14.791 s/blk` | median `11 s`, p95 `41 s`, max `72 s` |
| Post-epoch (`16,384..16,808`) | `424` | `6,287 s` | **`14.828 s/blk`** | No ASERT disturbance across epoch rollover |

## 3. Live Epoch 0 -> Epoch 1 Transition (Height `16,384`)

- **Block `16,383` (last Epoch 0 block):** `2026-12-23T16:01:24Z`, `bits=1e00b833`, hash `696bed969ff024b35b59c135746c80eed36975657dc7928c4dafd3e9789d2a20`.
- **Block `16,384` (first Epoch 1 block):** **`2026-12-23T16:01:53Z`** (`+29 s` from `16,383`), `bits=1e00b7c5`, hash **`e19708cdcf0fe4cf3594027b26836a65e8815ecb6f37ac7bb743a2cf7dcd6811`**.
- **Block `16,385`:** `2026-12-23T16:02:05Z` (`+12 s`), `bits=1e00b8c4`, hash `28af82744bb522a5dc867d827e12159372193341fff3a78cea3c940bff87be1c`.
- **Single-Flight Epoch 1 DAG Generation (`dag_gens: {"0": 1, "1": 1}` on all 3 nodes):**
  - `t1`: started `16:02:01.048Z`, accepted `16,384` at `16:02:05.480Z` (**`4.4 s`**).
  - `seed1`: started `16:02:05.854Z`, verified and committed `16,384` at `16:03:18.558Z` (**`72.7 s`**).
  - `seed2`: started `16:02:05.646Z`, verified and committed `16,384` at `16:03:27.783Z` (**`82.1 s`**).
- Zero duplicate DAG allocations, zero stalls, and zero chain splits occurred on rollover.

## 4. Memory, Swap, Orphans, and Hardware Telemetry

### Node Memory & Swap (`zebrad`, 2-Entry Epoch LRU Cache)

| Node | Role | Uptime / Restarts | Pre-16,384 Max RSS | Post-16,384 `VmRSS` | Post-16,384 Peak `VmHWM` | `zebrad` `VmSwap` / Host Swap | `dag_gens` |
|---|---|---|---:|---:|---:|---|---|
| `t1` | Local miner node | `48h 17m` / `0` | `2,399,036 KiB` | `4,498,892 KiB` (`4.290 GiB`) | `4,562,360 KiB` (`4.351 GiB`) | `0 KiB` (host swap `2.3 GiB` from other workloads) | `{"0": 1, "1": 1}` |
| `seed1` | US VPS (`8 GiB` RAM) | `48h 21m` / `0` | `2,223,596 KiB` | `4,322,624 KiB` (`4.122 GiB`) | `4,386,412 KiB` (`4.183 GiB`) | `0 KiB` / `0 B` (`4 GiB` swapfile untouched) | `{"0": 1, "1": 1}` |
| `seed2` | Paris VPS (`8 GiB` RAM) | `35h 40m` since boot / `2` host resets | `2,201,516 KiB` | `4,300,788 KiB` (`4.101 GiB`) | `4,364,460 KiB` (`4.162 GiB`) | `0 KiB` / `0 B` (`4 GiB` swapfile untouched) | `{"0": 1, "1": 1}` |

*Note on pool RAM:* the soak run executed the pinned `m3.1-testnet0-rc3` `tensorcash_pool` binary (prior to the `feat/public-pool-m32` pre-eviction patch). During rollover, `tensorcash_pool` peaked at `VmHWM 6,430,588 KiB` (`6.133 GiB`) before dropping back to `VmRSS 2,109,376 KiB` (`2.012 GiB`). This directly confirms the need for the `Option<Arc<EpochDataset>>` pre-eviction mechanism already merged in `feat/public-pool-m32` / `feat/rebrand-nulrix-m32`.

### Pool, Orphans, and V100 GPU Telemetry

- **Pool (`tensorcash_pool`, `173,846.3 s` uptime):** `16,805` blocks found/submitted/accepted by node RPC, **`0` orphaned blocks**, **`0` rejected blocks**, `144,989` accepted shares (`share_diff = 2,097,152`), `0` duplicate shares, `0` busy rejections, `avg_verify_ms = 10.120 ms`. (`20,293,162` stale share rejections were accumulated predominantly during the initial sub-second ASERT catch-up ramp.)
- **Reorgs / Invalid Blocks:** `0` rollbacks, `0` reorgs, `0` block verification failures across `t1`, `seed1`, and `seed2`.
- **Miner (`Tesla V100-SXM2-32GB`, 4 streams):** driver `580.196.07`, CUDA `13.0` (`nvidia-smi`), VRAM used `2,430 / 32,768 MiB`, sustained live throughput **`1.758 M nonces/s`** (`14.74 TMAC/s`; pool 48h estimate `1.691 M nonces/s`), NVML board power **`273.51 W`** 48h mean (`268.42 W` final snapshot, max `278.93 W` under `300 W` PL), GPU temperature `72.3 C` mean (max `73 C`, `100%` utilization).

## 5. `seed2` External Reboot Investigation (`INC-2026-12-23-01`)

Forensic inspection of `seed2` (`last -F reboot`, `journalctl --list-boots`, `journalctl -b -2`, `journalctl -b -1`, `journalctl -b 0`, kernel logs) confirmed **two external VPS host/hypervisor resets** rather than any software crash or memory exhaustion:

- **Kernel & Memory Evidence:** `0` OOM killer events in both prior boots (`-b -2` and `-b -1`), `0` kernel panics/oops, `0` `systemd-shutdownd` graceful shutdown entries, and `0 B` swap utilization (`VmHWM` prior to both cutoffs was `~2.2 GiB` on an `8 GiB` VPS). Both prior journals terminate abruptly mid-normal operation (gossiping blocks `6,327` and `7,444` alongside routine UFW block logs).
- **Outage 1:** abrupt cutoff `2026-12-21T22:02:40Z` -> VM boot `2026-12-22T00:22:17Z` (`2h 19m 37s` external downtime). `systemd` started `tensorcash-zebrad.service` at `00:22:24Z` (`+7 s`), generated Epoch 0 DAG at `00:22:36Z`, reached `100.000%` chain tip (`6,918`) at `00:25:50Z` (`3m 26s`), and completed gossip-mode sync (`6,925`) at `00:27:50Z` (`5m 26s`).
- **Outage 2:** abrupt cutoff `2026-12-22T02:47:23Z` -> VM boot `2026-12-22T06:05:26Z` (`3h 18m 03s` external downtime). `systemd` started `tensorcash-zebrad.service` at `06:05:33Z` (`+7 s`), generated Epoch 0 DAG at `06:05:44Z`, caught up `1,845` blocks from finalized tip `6,441` to `100.000%` chain tip (`8,286`) at `06:12:58Z` (**`7m 25s`** from `systemd` start to full tip sync).
- Following `2026-12-22T06:05:26Z`, `seed2` remained online continuously for `35h 40m` through the Epoch `0 -> 1` rollover with zero further interruptions.
