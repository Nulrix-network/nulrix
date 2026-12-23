#!/usr/bin/env python3
"""Send a signed seed heartbeat using only the Python standard library."""

import time
import hashlib
import hmac
import json
import os
import ssl
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

RPC_URL = os.environ.get("TC_ZEBRAD_RPC_URL", "http://127.0.0.1:28232/")
HEARTBEAT_URL = os.environ.get(
    "TC_HEARTBEAT_URL",
    "https://testnet.nulrix.org/v1/internal/heartbeat",
)
KEY_FILE = os.environ.get("TC_HEARTBEAT_KEY_FILE", "/etc/tensorcash/heartbeat.hmac")
NODE_ID = os.environ.get("TC_NODE_ID", "seed1-us")
NODE_REGION = os.environ.get("TC_NODE_REGION", "US")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def opener(*handlers):
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect(), *handlers)


def rpc(method):
    body = json.dumps(
        {"jsonrpc": "2.0", "id": "tensorcash-heartbeat", "method": method, "params": []},
        separators=(",", ":"),
    ).encode("utf-8")
    request = urllib.request.Request(
        RPC_URL,
        data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with opener().open(request, timeout=4) as response:
        payload = json.loads(response.read(1024 * 1024))
    if payload.get("error"):
        raise RuntimeError("zebrad RPC returned an error for " + method)
    result = payload.get("result")
    if not isinstance(result, dict):
        raise RuntimeError("zebrad RPC returned an invalid result for " + method)
    return result


def read_key():
    with open(KEY_FILE, "rb") as key_file:
        raw = key_file.read(66)
    if len(raw) == 65 and raw.endswith(b"\n"):
        raw = raw[:-1]
    if len(raw) != 64 or any(c not in b"0123456789abcdefABCDEF" for c in raw):
        raise RuntimeError("heartbeat key must be exactly 64 hexadecimal characters")
    return bytes.fromhex(raw.decode("ascii"))


def main():
    if urlsplit(HEARTBEAT_URL).scheme != "https":
        raise RuntimeError("heartbeat endpoint must use HTTPS")
    rpc_parts = urlsplit(RPC_URL)
    if rpc_parts.scheme != "http" or rpc_parts.hostname not in ("127.0.0.1", "::1", "localhost"):
        raise RuntimeError("zebrad RPC must use HTTP on loopback")
    chain = rpc("getblockchaininfo")
    info = rpc("getinfo")
    height = chain.get("blocks")
    best_hash = chain.get("bestblockhash")
    connections = info.get("connections")
    if isinstance(height, bool) or not isinstance(height, int) or height < 0:
        raise RuntimeError("invalid block height from zebrad")
    if not isinstance(best_hash, str) or len(best_hash) != 64 or any(
        c not in "0123456789abcdefABCDEF" for c in best_hash
    ):
        raise RuntimeError("invalid best block hash from zebrad")
    if isinstance(connections, bool) or not isinstance(connections, int) or connections < 0:
        raise RuntimeError("invalid peer count from zebrad")

    timestamp = int(time.time())
    payload = {
        "node_id": NODE_ID,
        "region": NODE_REGION,
        "height": height,
        "best_hash": best_hash.lower(),
        "connections": connections,
        "ts_utc": timestamp,
    }
    body = json.dumps(payload, separators=(",", ":"), ensure_ascii=True).encode("ascii")
    signature = hmac.new(read_key(), body, hashlib.sha256).hexdigest()
    request = urllib.request.Request(
        HEARTBEAT_URL,
        data=body,
        headers={
            "Content-Type": "application/json",
            "X-TC-Signature": signature,
        },
        method="POST",
    )
    https = urllib.request.HTTPSHandler(context=ssl.create_default_context())
    with opener(https).open(request, timeout=6) as response:
        if response.status != 200:
            raise RuntimeError("heartbeat endpoint returned HTTP " + str(response.status))
        result = json.loads(response.read(4096))
    if result != {"ok": True}:
        raise RuntimeError("heartbeat endpoint returned an unexpected response")
    print("tensorcash-heartbeat: HTTP 200")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError, urllib.error.URLError) as exc:
        print("tensorcash-heartbeat: " + str(exc), file=sys.stderr)
        sys.exit(1)
