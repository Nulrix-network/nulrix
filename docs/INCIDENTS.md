# Nulrix Operational Status & Incident Log (Testnet-0)

This file is the public engineering log of operational events, faults, restarts, and verified fixes on Nulrix Testnet-0.

- **Live network status & explorer:** `https://testnet.nulrix.org`
- **Security disclosures:** [`SECURITY.md`](../SECURITY.md) (`security@nulrix.org`)
- **Launch record & verified hardware:** [`LAUNCH.md`](../LAUNCH.md)

## Audit Disclosure

- The `TensorHash v1.1 -> v1.2` algorithm revision and the `M0.2` / `M0.3` validation reports are **internal developer self-audits**, not independent third-party security audits.
- Upstream Zcash Foundation Zebra audits do not cover our fork diff or TensorHash/Ironwood integration.
- An independent external review of the Zebra consensus diff and PoW implementation is scheduled prior to Mainnet (`M4`).

## Incident Log

### INC-2026-12-23-01: Pre-Launch 48h Multi-Node WAN Soak Test (`seed1`, `seed2`, `t1`)

- **Date (UTC):** `2026-12-21 17:28` to `2026-12-23 17:46 UTC` (`48h 17m`, closed)
- **Component:** Testnet-0 WAN soak cluster (`seed1`, `seed2`, `t1` nodes, `systemd` supervision, and Epoch `0 -> 1` rollover)
- **Impact:** `seed2` experienced two external VPS downtime intervals (`2026-12-21T22:02:40Z` to `2026-12-22T00:22:17Z`, `2h 19m 37s`; and `2026-12-22T02:47:23Z` to `2026-12-22T06:05:26Z`, `3h 18m 03s`). `t1` and `seed1` stayed up continuously (`0` restarts) and block production continued uninterrupted (`0` orphans, `0` forks, `0` rejected blocks across `16,805` blocks).
- **Root Cause (`seed2` reboot & recovery):** External VPS host/hypervisor hard resets on `seed2` (abrupt journal cutoffs mid-gossip at heights `6,327` and `7,444`; `0` OOM killer events, `0` kernel panics, `0` graceful `systemd` shutdown entries, `0 B` swap used, `zebrad` `VmHWM` `~2.2 GiB` on `8 GiB` RAM).
- **Systemd Auto-Recovery Time:** On both boots, `systemd` restarted `tensorcash-zebrad.service` in `7 s`. Boot 1 reached `100%` tip (`6,918`) in `3m 26s` (`5m 26s` to gossip-only mode); Boot 2 caught up `1,845` blocks (`6,441 -> 8,286`) to `100%` tip in `7m 25s`, with zero manual intervention and zero state corruption. `seed2` then ran `35h 40m` continuously through soak close.
- **Live Epoch `0 -> 1` Rollover (Block `16,384`):** Passed cleanly at `2026-12-23T16:01:53Z` (`hash e19708cdcf0fe4cf3594027b26836a65e8815ecb6f37ac7bb743a2cf7dcd6811`, `dt = 29 s` from `16,383`). Single-flight Epoch 1 DAG generation (`dag_gens: {"0": 1, "1": 1}` on all 3 nodes) completed in `4.4 s` (`t1`), `72.7 s` (`seed1`), and `82.1 s` (`seed2`). Peak `zebrad` `VmHWM` settled at `4.162 - 4.351 GiB` (`0 B` swap on `seed1`/`seed2`). Steady-state ASERT spacing remained on target (`15.050 s/blk` across `7,000..16,383`, `14.828 s/blk` across `16,384..16,808`).
- **Fix & Verification Commit:** No node consensus/memory fix required; full evidence recorded in [`docs/M3_2_SOAK_48H_REPORT.md`](M3_2_SOAK_48H_REPORT.md). Pool rollover `VmHWM` (`6.133 GiB` on RC3 binary) is addressed by `Option<Arc<EpochDataset>>` pre-eviction in `feat/public-pool-m32` / `feat/rebrand-nulrix-m32`.

## Template for Future Incidents

```markdown
### INC-YYYY-MM-DD-NN: <Short descriptive title>

- **Date (UTC):** YYYY-MM-DD HH:MM to YYYY-MM-DD HH:MM UTC
- **Component:** <node / pool / gateway / dashboard / wallet / DNS>
- **Impact:** <user-visible effect, duration, affected heights or endpoints>
- **Root Cause:** <verified technical cause with evidence>
- **Fix & Verification Commit:** <commit SHA, test or post-fix check>
```
