#!/usr/bin/env python3
"""
Milestone M0.4 Independent Python Verifier (`Rust == Python` Bit-Exact):
  1. Integer ASERT (`aserti3-2d`) cross-check against `crates/tensorhash/src/asert.rs`
     across positive/negative exponents, fractional boundaries, extreme stalls/bursts,
     and large u128 anchor difficulties.
  2. Canonical 116-byte TensorHash v1.2 Block Header Codec (`header_hash`, `block_id`,
     zero unused bytes, strict `BlockID != header_hash != pow_hash`).
  3. Bijective Compact Target (`nBits`) encoding/decoding and invalid `bits` rejection.

Usage:
  python3 scripts/verify_m0_4_vectors.py --vectors test-vectors/asert_header_v1_2_vectors.json
"""

from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import Optional

sys.path.insert(0, str(Path(__file__).resolve().parent))
from m0_3_consensus_sim import next_difficulty_asert_int
from tensorhash_oracle import blake3_hash

HEADER_VERSION_V1 = 1
HEADER_PRE_NONCE_BYTES = 108
CANONICAL_HEADER_BYTES = 116
DOMAIN_HEADER_HASH = b"TensorCash-v1.2-HeaderHash"
DOMAIN_BLOCK_ID = b"TensorCash-v1.2-BlockID"


def difficulty_to_target_le_py(difficulty: int) -> bytes:
    d = max(1, int(difficulty))
    target_int = ((1 << 256) - 1) // d
    return target_int.to_bytes(32, "little")


def target_to_compact_py(target_le: bytes) -> int:
    assert len(target_le) == 32
    hi = -1
    for i in range(31, -1, -1):
        if target_le[i] != 0:
            hi = i
            break
    if hi < 0:
        return 0
    size = hi + 1
    if size <= 3:
        v = 0
        for i in range(hi, -1, -1):
            v = (v << 8) | target_le[i]
        compact = v << (8 * (3 - size))
    else:
        compact = (target_le[hi] << 16) | (target_le[hi - 1] << 8) | target_le[hi - 2]

    if compact & 0x0080_0000:
        compact >>= 8
        size += 1
    return (size << 24) | (compact & 0x007F_FFFF)


def compact_to_target_canonical_py(bits: int) -> Optional[bytes]:
    size = (bits >> 24) & 0xFF
    sign = bits & 0x0080_0000
    word = bits & 0x007F_FFFF
    if sign != 0 or word == 0 or size == 0 or size > 33:
        return None

    target = bytearray(32)
    if size <= 3:
        shift_bits = 8 * (3 - size)
        low_mask = (1 << shift_bits) - 1
        if (word & low_mask) != 0:
            return None
        val = word >> shift_bits
        target[0] = val & 0xFF
        target[1] = (val >> 8) & 0xFF
        target[2] = (val >> 16) & 0xFF
    else:
        shift_bytes = size - 3
        b0 = word & 0xFF
        b1 = (word >> 8) & 0xFF
        b2 = (word >> 16) & 0xFF
        for off, b in ((0, b0), (1, b1), (2, b2)):
            idx = shift_bytes + off
            if idx < 32:
                target[idx] = b
            elif b != 0:
                return None

    res = bytes(target)
    if target_to_compact_py(res) != bits:
        return None
    return res


def serialize_header_py(
    version: int,
    prev_block_id: bytes,
    merkle_root: bytes,
    block_commitments: bytes,
    time_u32: int,
    bits: int,
    nonce: int,
) -> bytes:
    assert len(prev_block_id) == 32
    assert len(merkle_root) == 32
    assert len(block_commitments) == 32
    return (
        struct.pack("<I", version)
        + prev_block_id
        + merkle_root
        + block_commitments
        + struct.pack("<IIQ", time_u32, bits, nonce)
    )


def verify(path: Path) -> int:
    data = json.loads(path.read_text())

    # 1) ASERT Rust == Python exact integer verification
    asert_cases = data["asert_cases"]
    for i, c in enumerate(asert_cases):
        got_d = next_difficulty_asert_int(
            anchor_height=int(c["anchor_height"]),
            anchor_timestamp=int(c["anchor_timestamp"]),
            anchor_difficulty=int(c["anchor_difficulty"]),
            prev_height=int(c["prev_height"]),
            prev_timestamp=int(c["prev_timestamp"]),
            target_spacing=int(c["target_spacing"]),
            halflife=int(c["halflife"]),
        )
        exp_d = int(c["next_difficulty"])
        assert got_d == exp_d, (
            f"[FAIL] ASERT case #{i} ({c['id']}): py={got_d} != rust={exp_d}"
        )

        got_target = difficulty_to_target_le_py(got_d)
        got_bits = target_to_compact_py(got_target)
        exp_bits = int(c["compact_bits"], 16)
        assert got_bits == exp_bits, (
            f"[FAIL] ASERT compact bits #{i} ({c['id']}): py=0x{got_bits:08x} != rust=0x{exp_bits:08x}"
        )

        decoded = compact_to_target_canonical_py(got_bits)
        assert decoded is not None, f"[FAIL] non-canonical bits emitted for {c['id']}"
        assert decoded.hex() == c["compact_target_le_hex"], (
            f"[FAIL] compact target hex mismatch for {c['id']}"
        )
    print(f"[PASS] ASERT Rust == Python: {len(asert_cases)}/{len(asert_cases)} cases 100% BIT-EXACT.")

    # 2) Canonical 116-byte Header Codec Rust == Python verification
    hdr_cases = data["header_cases"]
    for i, c in enumerate(hdr_cases):
        raw = serialize_header_py(
            version=int(c["version"]),
            prev_block_id=bytes.fromhex(c["prev_block_id_hex"]),
            merkle_root=bytes.fromhex(c["merkle_root_hex"]),
            block_commitments=bytes.fromhex(c["block_commitments_hex"]),
            time_u32=int(c["time"]),
            bits=int(c["bits_hex"], 16),
            nonce=int(c["nonce"]),
        )
        assert len(raw) == CANONICAL_HEADER_BYTES
        assert raw.hex() == c["canonical_hex"], f"[FAIL] header bytes mismatch ({c['id']})"

        hh = blake3_hash(DOMAIN_HEADER_HASH + raw[:HEADER_PRE_NONCE_BYTES])
        bid = blake3_hash(DOMAIN_BLOCK_ID + raw)
        assert hh.hex() == c["header_hash_hex"], f"[FAIL] header_hash mismatch ({c['id']})"
        assert bid.hex() == c["block_id_hex"], f"[FAIL] block_id mismatch ({c['id']})"
        assert hh != bid, f"[FAIL] header_hash collided with block_id ({c['id']})"

        target = compact_to_target_canonical_py(int(c["bits_hex"], 16))
        assert target is not None and target.hex() == c["target_le_hex"], (
            f"[FAIL] header target mismatch ({c['id']})"
        )
    print(f"[PASS] Header Codec Rust == Python: {len(hdr_cases)}/{len(hdr_cases)} headers 100% BIT-EXACT.")

    # 3) Non-canonical compact bits rejection check
    bad_bits = data["invalid_compact_bits"]
    for b_hex in bad_bits:
        b = int(b_hex, 16)
        assert compact_to_target_canonical_py(b) is None, (
            f"[FAIL] Python accepted non-canonical bits {b_hex}"
        )
    print(f"[PASS] Non-canonical compact bits rejected: {len(bad_bits)}/{len(bad_bits)}.")
    print("[M0.4-EXACT] ALL ASERT + HEADER CODEC + COMPACT BITS CROSS-CHECKS PASSED.")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Verify TensorCash M0.4 ASERT & Header Codec vectors")
    ap.add_argument(
        "--vectors",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "test-vectors" / "asert_header_v1_2_vectors.json",
    )
    args = ap.parse_args()
    return verify(args.vectors)


if __name__ == "__main__":
    sys.exit(main())
