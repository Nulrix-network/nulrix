# Public Testnet-0 pool1 — templates only

Deploy only after the existing soak is closed, on a dedicated VPS. Suggested:
4 vCPU, 16 GB RAM, 60 GB NVMe, 4 GB swap (8 GB RAM plus 4 GB swap is
the minimum planning target with epoch dataset pre-eviction). Public ingress: SSH 22 (operator
only), node P2P 28233, plain Stratum 3333 and TLS Stratum 3443. Default-deny other
inbound traffic. RPC 28232, Stratum backend 13333 and `/stats` 13334 are loopback
only. Use a dedicated disposable Testnet-0 coinbase address on `pool1`, with no
spending keys there. No SSH or shared ledger between the pool and the seeds.

- `tensorcash-pool.service`: backend with strict Testnet-0 worker names and a
  dedicated state directory. Configure pool1's own Testnet-0 node with local RPC
  and wait for sync. Do not point the service at a soak node or existing ledger.
- `haproxy.cfg.template`: shared per-source limits for both listeners. Replace the
  PEM path with the chain **and private key** in one HAProxy PEM. Protect the file,
  configure renewal separately and validate with `haproxy -c -f <staged-config>`.
- `99-tensorcash-pool-sysctl.conf`: backlog and SYN protections for pool1 only.
- `tensorcash-pool-publisher.service`, `.timer`, `pool-publisher.env.example`:
  install the Python script and set both inclusive UTC epoch-second bounds and
  the exact HTTPS URL in `/etc/tensorcash/pool-publisher.env`. Install a real
  `/etc/tensorcash/excluded_addresses.json` from the example and audit the team
  list before enabling the timer. A missing/invalid list stops publishing.
- `rewards-manual.json.example`: on `seed2`, curated `gpu`, `nodes`, `pools`,
  `wallet_e2e` and `bug_bounty` categories. Regular entries have `address` (a
  canonical `tm…` address) and `label`; bug bounty entries also have `reward_tnc`
  (integer 200–1500, aggregate cap 3000). Replace atomically. Invalid/oversized
  files show empty slots. Track B has three pool slots at 1,000 TNC each.
  Do not include private details in labels.

Use a dedicated random 32-byte key encoded as 64 hex characters in
`/etc/tensorcash/pool-push.hmac` on both hosts (root-managed, readable by each
service group, e.g. 0640). Never reuse the heartbeat key. On `seed2` set
`TENSORCASH_POOL1_IP` to the exact fixed source IP in Caddy's service environment,
validate the staged `../Caddyfile.template`, and add these optional gateway flags:

```
--pool-hmac-file /etc/tensorcash/pool-push.hmac
--rewards-manual-file /etc/tensorcash/rewards-manual.json
--pool-stratum-host pool1.example.invalid:3333
```

POST uses HMAC-SHA256 of the exact JSON bytes, strict HTTPS and no redirects;
public GET shows freshness and will cache its view for up to five seconds.
The live Track A estimate allocates up to 13,250 TNC, capped at 1,325 TNC per
address. The live payload only includes up to 500 leading rows and may include fewer if
required by the 128 KiB bound; the hash and allocation cover all qualifying rows.
`publisher_state.json` stores aggregates and recent telemetry, not full history;
rotation/replacement/truncation rebuilds from the current journal. Do not rotate
away historical rows during the reward window without preserving and combining
the closed ledger segments for the offline audit. A partial last record is
retried on the next tick and is a hard error for final export.

## Offline Track A export

After the reward window closes, run against a complete local copy of the ledger
and the audited exclusion list. No live stats, HMAC key or network is needed:

```sh
python3 tensorcash-pool-publisher.py --ledger LEDGER_COPY --excluded-file EXCLUSIONS_COPY \
  --window-start-utc START_EPOCH --window-end-utc END_EPOCH \
  --dump-snapshot testnet0_rewards_snapshot.json
```

The full exported `rows` table is sorted by address. `snapshot_sha256` is the
SHA-256 of ASCII/UTF-8 compact JSON of that table, with keys sorted and no
trailing newline. Rewards are integer zatoshi; remaining rounding units go by
fractional remainder, then lexicographic address. This export records the Track A
calculation; final manual-track reconciliation, signing and payout are separate.
