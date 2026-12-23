#!/usr/bin/env python3
"""Incremental Testnet-0 Track A publisher. No network I/O in export mode."""
from __future__ import annotations

import argparse
import fcntl
import hashlib
import hmac
import json
import math
import os
import re
import ssl
import sys
import tempfile
import time
import urllib.request
from decimal import Decimal, ROUND_FLOOR, localcontext
from functools import lru_cache
from pathlib import Path
from urllib.parse import urlsplit

POOL_ZAT = 13_250 * 100_000_000
CAP_ZAT = 1_325 * 100_000_000
MAX_BODY = 128 * 1024
MAX_LINE = 4096
RECENT = 900
B58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
PUSH_PATH = "/v1/internal/pool-snapshot"


def canonical_json(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("ascii")


def _base58_encode(raw):
    n, out = int.from_bytes(raw, "big"), ""
    while n:
        n, r = divmod(n, 58)
        out = B58[r] + out
    return "1" * (len(raw) - len(raw.lstrip(b"\0"))) + out


@lru_cache(maxsize=8192)
def canonical_address(addr):
    if not isinstance(addr, str) or len(addr) != 35 or not addr.startswith("tm"):
        return False
    try:
        n = 0
        for char in addr:
            n = n * 58 + B58.index(char)
        raw = n.to_bytes((n.bit_length() + 7) // 8, "big")
    except ValueError:
        return False
    return (len(raw) == 26 and raw[:2] == b"\x1d\x25" and _base58_encode(raw) == addr
            and hmac.compare_digest(hashlib.sha256(hashlib.sha256(raw[:-4]).digest()).digest()[:4], raw[-4:]))


def uint(value, bits=64):
    return type(value) is int and 0 <= value < 2**bits


def parse_event(line):
    row = json.loads(line)
    if not isinstance(row, dict) or row.get("type") not in ("anchor", "share", "block"):
        raise ValueError("unexpected ledger event")
    typ = row["type"]
    if typ == "anchor":
        return None
    ts, worker = row.get("ts"), row.get("worker")
    if not uint(ts) or not isinstance(worker, str) or len(worker) > 68:
        raise ValueError("invalid ledger timestamp or worker")
    addr, dot, rig = worker.partition(".")
    if not canonical_address(addr) or (dot and not re.fullmatch(r"[A-Za-z0-9_-]{1,32}", rig)):
        raise ValueError("noncanonical ledger worker")
    work = 0
    if typ == "share":
        raw = row.get("share_diff")
        if not isinstance(raw, str) or not re.fullmatch(r"[1-9][0-9]{0,38}", raw) or not uint(work := int(raw), 128):
            raise ValueError("invalid ledger share difficulty")
    return ts, addr, worker, typ, work


def _aggregate(accounts, event, now, start, end):
    ts, addr, worker, typ, work = event
    if not start <= ts <= end:
        return
    if ts > now:
        raise ValueError("ledger event is in the future; check clock before publishing")
    a = accounts.setdefault(addr, {"work": 0, "shares": 0, "blocks": 0, "last": 0, "buckets": {}, "rigs": {}})
    if typ == "block":
        a["blocks"] += 1
        return
    a["work"] += work
    a["shares"] += 1
    a["last"] = max(a["last"], ts)
    if ts > now - RECENT:
        second = str(ts)
        a["buckets"][second] = a["buckets"].get(second, 0) + work
        a["rigs"][worker] = max(a["rigs"].get(worker, ts), ts)


def read_incremental(ledger, state, now, start, end):
    """Read completed records only, using the same open descriptor for identity and bytes."""
    with ledger.open("rb") as f:
        st = os.fstat(f.fileno())
        now = int(time.time()) if now is None else now
        identity = [st.st_dev, st.st_ino]
        same = (state is not None and state.get("version") == 1 and state.get("identity") == identity
                and state.get("window") == [start, end] and uint(state.get("offset"))
                and state["offset"] <= st.st_size and state.get("observed_size", 0) <= st.st_size)
        if same and now < state["as_of"]:
            raise ValueError("clock moved backwards; cannot restore pruned telemetry")
        offset = state["offset"] if same else 0
        accounts = state["accounts"] if same else {}
        f.seek(offset)
        # Fix the end at fstat so an active writer cannot extend a single run indefinitely.
        while offset < st.st_size:
            line = f.readline(min(MAX_LINE + 1, st.st_size - offset))
            if len(line) > MAX_LINE:
                raise ValueError(f"oversized ledger record at offset {offset}")
            if not line.endswith(b"\n") and len(line) == MAX_LINE:
                raise ValueError(f"oversized ledger record at offset {offset}")
            if not line.endswith(b"\n"):
                break  # append raced this read; retry from the same byte next time
            try:
                event = parse_event(line)
                if event is not None:
                    _aggregate(accounts, event, now, start, end)
            except ValueError as e:
                raise ValueError(f"ledger offset {offset}: {e}") from e
            offset += len(line)
        if os.fstat(f.fileno()).st_size < st.st_size:
            raise ValueError("ledger shrank during scan; retry next tick")
    for a in accounts.values():
        a["buckets"] = {sec: w for sec, w in a["buckets"].items() if int(sec) > now - RECENT}
        a["rigs"] = {w: ts for w, ts in a["rigs"].items() if ts > now - RECENT}
    return {"version": 1, "identity": identity, "offset": offset, "observed_size": st.st_size,
            "window": [start, end], "as_of": now, "accounts": accounts}


def excluded_set(path):
    with path.open("rb") as f:
        raw = f.read(65_537)
    if len(raw) > 65_536:
        raise ValueError("oversized exclusions file")
    doc = json.loads(raw)
    if not isinstance(doc, list) or any(not isinstance(x, str) or not canonical_address(x) for x in doc):
        raise ValueError("exclusions must be an array of canonical tm addresses")
    return set(doc)


def allocate(works):
    """Capped sqrt weights in integer zat; ties for residual zat go by address."""
    with localcontext() as ctx:
        ctx.prec = 80
        active = {a: Decimal(works[a]).sqrt() for a in sorted(works)}
        fixed, remaining = {}, POOL_ZAT
        while active:
            total = sum(active.values())
            proposed = {a: remaining * w / total for a, w in active.items()}
            capped = [a for a, amount in proposed.items() if amount >= CAP_ZAT]
            if not capped:
                floors = {a: int(amount.to_integral_value(rounding=ROUND_FLOOR)) for a, amount in proposed.items()}
                left = remaining - sum(floors.values())
                order = sorted(active, key=lambda a: (floors[a] - proposed[a], a))
                if not 0 <= left <= len(order):
                    raise ValueError("allocation rounding invariant failed")
                for a in order[:left]:
                    floors[a] += 1
                fixed.update(floors)
                break
            for a in capped:
                fixed[a] = CAP_ZAT
                remaining -= CAP_ZAT
                del active[a]
        allocated = sum(fixed.values())
        if allocated != min(POOL_ZAT, len(works) * CAP_ZAT) or any(x > CAP_ZAT for x in fixed.values()):
            raise ValueError("allocation budget invariant failed")
        return fixed, allocated


def build_snapshot(accounts, stats, excluded, now, start, end):
    total = sum(a["work"] for addr, a in accounts.items() if addr not in excluded)
    excluded_work = sum(a["work"] for addr, a in accounts.items() if addr in excluded)
    if not uint(total, 128) or not uint(excluded_work, 128):
        raise ValueError("total work exceeds schema bounds")
    qualified = {addr: a["work"] for addr, a in accounts.items()
                 if addr not in excluded and a["work"] > 0 and a["work"] * 2000 >= total}
    alloc, allocated = allocate(qualified)
    canonical_rows = [{"address": addr, "work": str(qualified[addr]), "shares": accounts[addr]["shares"],
                       "est_tnc_zat": alloc[addr]} for addr in sorted(qualified)]
    rows = []
    for row in sorted(canonical_rows, key=lambda r: (-int(r["work"]), r["address"])):
        a = accounts[row["address"]]
        rows.append({**row, "blocks_found": a["blocks"], "active_workers": len(a["rigs"]),
                     "est_nonces_per_s_15m": sum(a["buckets"].values()) / RECENT, "last_share_ts": a["last"]})
    track = {"window_start_utc": start, "window_end_utc": end, "total_non_team_work": str(total),
             "excluded_addresses_count": len(excluded), "excluded_work": str(excluded_work),
             "allocated_tnc_zat": allocated, "unallocated_tnc_zat": POOL_ZAT - allocated,
             "snapshot_sha256": hashlib.sha256(canonical_json(canonical_rows)).hexdigest(),
             "qualified_count": len(qualified), "rows": rows[:500]}
    return {"ts_utc": now, "pool": stats, "track_a": track}, canonical_rows


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def opener():
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(),
                                       urllib.request.HTTPSHandler(context=ssl.create_default_context()))


def read_stats(url):
    u = urlsplit(url)
    if u.scheme != "http" or u.hostname != "127.0.0.1" or u.username is not None or u.path != "/stats" or u.query or u.fragment:
        raise ValueError("stats URL must use loopback HTTP /stats")
    with opener().open(url, timeout=3) as response:
        raw = response.read(65_537)
    if len(raw) > 65_536:
        raise ValueError("oversized stats response")
    data = json.loads(raw)
    rate = data["est_nonces_per_s"]
    if not (uint(data["active_workers"], 32) and uint(data["blocks_mainchain"]) and uint(data["share_diff"], 128)
            and data["share_diff"] > 0 and type(rate) in (int, float) and 0 <= rate <= 2**128 and math.isfinite(rate)):
        raise ValueError("invalid pool telemetry")
    return {"active_workers": data["active_workers"], "blocks_mainchain": data["blocks_mainchain"],
            "share_diff": str(data["share_diff"]), "est_nonces_per_s": rate}


def signed_body(payload, key):
    track = payload["track_a"]
    rows = track["rows"]
    # Select the longest prefix fitting the wire budget; totals/hash still cover all rows.
    payload = {**payload, "track_a": {**track, "rows": []}}
    body = canonical_json(payload)
    budget = MAX_BODY - len(body)
    for row in rows:
        budget -= len(canonical_json(row)) + bool(payload["track_a"]["rows"])
        if budget < 0:
            break
        payload["track_a"]["rows"].append(row)
    body = canonical_json(payload)
    if len(body) > MAX_BODY or (rows and not payload["track_a"]["rows"]):
        raise ValueError("snapshot exceeds wire budget")
    return body, hmac.digest(key, body, "sha256").hex()


def post(url, payload, key_file):
    u = urlsplit(url)
    if u.scheme != "https" or not u.hostname or u.username is not None or u.path != PUSH_PATH or u.query or u.fragment:
        raise ValueError("push URL must be HTTPS with exact pool snapshot path")
    with key_file.open("rb") as f:
        raw = f.read(129)
    if len(raw) > 128 or not re.fullmatch(rb"[0-9a-fA-F]{64}", raw.strip()):
        raise ValueError("expected 32-byte hex HMAC key")
    body, sig = signed_body(payload, bytes.fromhex(raw.strip().decode("ascii")))
    req = urllib.request.Request(url, data=body, method="POST",
                                 headers={"Content-Type": "application/json", "X-TC-Signature": sig})
    with opener().open(req, timeout=6) as response:
        if response.status != 200:
            raise ValueError(f"snapshot HTTP {response.status}")


def atomic_json(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=f".{path.name}.", delete=False) as f:
        tmp = Path(f.name)
        try:
            f.write(canonical_json(value) + b"\n")
            f.flush()
            os.fsync(f.fileno())
            os.replace(tmp, path)
        finally:
            tmp.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    root = Path("/var/lib/tensorcash-pool")
    parser.add_argument("--ledger", type=Path, default=root / "ledger.jsonl")
    parser.add_argument("--state", type=Path, default=root / "publisher_state.json")
    parser.add_argument("--excluded-file", type=Path, default=Path("/etc/tensorcash/excluded_addresses.json"))
    parser.add_argument("--hmac-file", type=Path, default=Path("/etc/tensorcash/pool-push.hmac"))
    parser.add_argument("--stats-url", default="http://127.0.0.1:13334/stats")
    parser.add_argument("--window-start-utc", type=int, required=True)
    parser.add_argument("--window-end-utc", type=int, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--dump-snapshot", type=Path)
    mode.add_argument("--push-url")
    args = parser.parse_args()
    start, end = args.window_start_utc, args.window_end_utc
    if not (uint(start) and uint(end) and start <= end):
        parser.error("expected an ordered window of UTC epoch seconds")
    excluded = excluded_set(args.excluded_file)  # Never silently include team work on config failure.
    if args.dump_snapshot is not None:
        if args.dump_snapshot.resolve() in (args.ledger.resolve(), args.state.resolve(), args.excluded_file.resolve(), args.hmac_file.resolve()):
            raise ValueError("snapshot output must not replace an input")
        if time.time() < end:
            raise ValueError("final snapshot requires a closed reward window")
        state = read_incremental(args.ledger, None, end, start, end)
        if state["offset"] != state["observed_size"]:
            raise ValueError("cannot export an incomplete ledger")
        payload, rows = build_snapshot(state["accounts"], None, excluded, end, start, end)
        atomic_json(args.dump_snapshot, {**payload["track_a"], "rows": rows})
    else:
        with args.state.with_suffix(".lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            state = json.loads(args.state.read_bytes()) if args.state.exists() else None
            stats = read_stats(args.stats_url)
            state = read_incremental(args.ledger, state, None, start, end)
            atomic_json(args.state, state)  # Persist progress even if the gateway is unreachable.
            payload, _ = build_snapshot(state["accounts"], stats, excluded, int(time.time()), start, end)
            post(args.push_url, payload, args.hmac_file)
    print("tensorcash-pool-publisher: OK")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, OverflowError) as exc:
        print(f"tensorcash-pool-publisher: {exc}", file=sys.stderr)
        sys.exit(1)
