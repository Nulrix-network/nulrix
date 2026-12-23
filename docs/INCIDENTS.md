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

### INC-2026-12-23-02: Pre-Announcement Wallet `v0.2.1` Ironwood UI Lockup & Gateway 120 RPM Cold-Scan Throttling

- **Date (UTC):** `2026-12-23 20:05` to `2026-12-23 20:35 UTC` (closed prior to public announcement)
- **Component:** `Nulrix Wallet` Chrome MV3 extension (`wallet/chrome-ext/popup.js`) and `seed2` wallet gateway (`tensorcash-wallet-api.service`)
- **Impact:** Caught during live UI end-to-end verification of the published `nulrix-wallet-chrome-v0.2.1.zip` artifact before public announcement:
  1. Clicking **`Prove & broadcast`** on the Ironwood review screen (`t -> z`, `z -> z`, or `z -> t`) silently ignored clicks because `st.busy` remained `true`; clicking **`Back`** also left the `Review` button disabled.
  2. Default `--rate-limit-rpm 120` on `seed2` caused fresh wallets performing a cold Ironwood scan over `~17,200` blocks (`~1,075` cached GET requests) to hit `HTTP 429 rate limit exceeded` every `~1,792` blocks.
- **Root Cause:**
  1. In `wallet/chrome-ext/popup.js`, the `Review` form submit handler set `st.busy = true` and returned early after `renderTab()` on the Ironwood branch (`if (st.mode !== 'transparent')`) before executing `st.busy = false`. Prior automated regtest tests invoked `chrome.runtime.sendMessage({type: 'ironwood-send'})` directly, bypassing the popup button click handlers.
  2. `tensorcash-wallet-api.service` on `seed2` omitted `--rate-limit-rpm`, falling back to the `120 rpm` default.
- **Fix & Verification:**
  1. Wrapped the Send `Review` submit handler in `try ... finally { st.busy = false; }`, reset `st.busy = false` before `renderTab()` and in `Back` / `New send` handlers, added a UI click regression test (`wallet/chrome-ext/tests/popup-ironwood-ui.test.mjs`, `58/58` extension tests pass), and packaged signed patch release **`wallet-v0.2.2`** (`nulrix-wallet-chrome-v0.2.2.zip`, `SHA-256: 741edf3b42def0d3a030f6f3941d2fe32626bf88d4b1e9e9b79d1be7563fa50a`).
  2. Raised `--rate-limit-rpm 1200` in `wallet/deploy/tensorcash-wallet-api.service` and on `seed2`.
  3. Verified end-to-end in Chromium against live `https://testnet.nulrix.org` using the unpacked `v0.2.2` ZIP via real UI clicks: cold scan `17,264` blocks in `362.8 s` (`0` HTTP `429`), live `t -> z` confirmed at block `17,265` (`ff7a69bf2080015006aa12f35309ae3a9866ec796e97c92fe8647c5bb0af6d5f`, `32.17 s` Halo 2 proof), and live `z -> z` confirmed at block `17,274` (`01576fef86049bcbfca7d545b62f64459074dc6f3020f98ba8999f3c3b648cb9`, `32.23 s` Halo 2 proof).

## Template for Future Incidents

```markdown
### INC-YYYY-MM-DD-NN: <Short descriptive title>

- **Date (UTC):** YYYY-MM-DD HH:MM to YYYY-MM-DD HH:MM UTC
- **Component:** <node / pool / gateway / dashboard / wallet / DNS>
- **Impact:** <user-visible effect, duration, affected heights or endpoints>
- **Root Cause:** <verified technical cause with evidence>
- **Fix & Verification Commit:** <commit SHA, test or post-fix check>
```
