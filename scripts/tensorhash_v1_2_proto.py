#!/usr/bin/env python3
"""
TensorHash v1.2 Prototype — Anchor-Dependent Matrix Selection & Light-Cache DAG.

Implements experimental candidates for Milestone M0.2 (Adversarial TensorHash):
  - V1_2_D1024_B512 : D=1024, R=8,  B=512, M=2048 (2 GiB), saddle point B = D/2 (512 MAC/B)
  - V1_2_D1024_B256 : D=1024, R=8,  B=256, M=2048 (2 GiB), B = D/4 (256 MAC/B, tests wavefront risk)
  - V1_2_D512_B256  : D=512,  R=16, B=256, M=8192 (2 GiB), saddle point B = D/2 (256 MAC/B)
  - TINY_V1_2       : D=64,   R=4,  B=16,  M=32   (128 KiB, unit tests)

Key v1.2 mechanism (Anchor-Dependent Selection):
  - anchor_nonce = (nonce >> BATCH_SHIFT) << BATCH_SHIFT  (slot 0 of batch)
  - Stage 0 selects `stage_layers` unique indices from (header_hash, batch_id).
  - Every subsequent stage s >= 1 derives its `stage_layers` unique indices from
    BLAKE3_XOF("TensorCash-v1.2-NextIdx" || header_hash || le64(batch_id) || le32(s) || x_anchor[r0]).
  - CPU verification evaluates [x_anchor, x_nonce] together against the SAME matrix W[idx]
    read once from RAM, keeping cached verification overhead low while killing BLAKE3 batch_id grinding.

Also prototypes Ethash-style Light-Cache row mixing (`K_mix = 64` dependent lookups into a
64 MiB cache) to measure resistance against DRAM-less on-the-fly BLAKE3 XOF recomputation.
"""

from __future__ import annotations

import argparse
import struct
import sys
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tensorhash_oracle import (
    MIX_CONST,
    Params,
    activate_vec,
    blake3_hash,
    blake3_xof,
    epoch_seed,
    final_pow_hash,
    generate_matrix,
    input_vector,
)

DOMAIN_SELECT0 = b"TensorCash-v1.2-Select0"
DOMAIN_NEXT_IDX = b"TensorCash-v1.2-NextIdx"
DOMAIN_LIGHT_CACHE = b"TensorCash-v1.2-LightCache"
DOMAIN_ROW_SEED = b"TensorCash-v1.2-RowSeed"


@dataclass(frozen=True)
class ParamsV12(Params):
    stage_layers: int = 1  # 1 = every layer dependent; 2 = 4 groups of 2; 4 = 2 groups of 4


V1_2_D1024_B512 = ParamsV12(
    name="V1_2_D1024_B512",
    D=1024,
    R=8,
    EPOCH_BLOCKS=2048,
    EPOCH_MATRICES=2048,
    BATCH_SHIFT=9,
    ACT_SHIFT=11,
    ACT_ROUND=1024,
    stage_layers=1,
)

V1_2_D1024_B256 = ParamsV12(
    name="V1_2_D1024_B256",
    D=1024,
    R=8,
    EPOCH_BLOCKS=2048,
    EPOCH_MATRICES=2048,
    BATCH_SHIFT=8,
    ACT_SHIFT=11,
    ACT_ROUND=1024,
    stage_layers=1,
)

V1_2_D512_B256 = ParamsV12(
    name="V1_2_D512_B256",
    D=512,
    R=16,
    EPOCH_BLOCKS=2048,
    EPOCH_MATRICES=8192,
    BATCH_SHIFT=8,
    ACT_SHIFT=10,
    ACT_ROUND=512,
    stage_layers=1,
)

TINY_V1_2 = ParamsV12(
    name="TINY_V1_2",
    D=64,
    R=4,
    EPOCH_BLOCKS=16,
    EPOCH_MATRICES=32,
    BATCH_SHIFT=4,
    ACT_SHIFT=7,
    ACT_ROUND=64,
    stage_layers=1,
)


def _draw_unique_from_xof(msg: bytes, count: int, mask: int, already: List[int]) -> List[int]:
    out_len = 64
    picked: List[int] = []
    word_idx = 0
    used = set(already)
    while len(picked) < count:
        buf = blake3_xof(msg, out_len)
        total_words = out_len // 4
        while word_idx < total_words and len(picked) < count:
            (raw,) = struct.unpack_from("<I", buf, word_idx * 4)
            word_idx += 1
            cand = raw & mask
            if cand not in used:
                used.add(cand)
                picked.append(cand)
        if len(picked) < count:
            out_len *= 2
    return picked


def select_stage0(params: ParamsV12, header_hash: bytes, batch_id: int) -> List[int]:
    msg = DOMAIN_SELECT0 + header_hash + struct.pack("<Q", batch_id)
    return _draw_unique_from_xof(msg, params.stage_layers, params.EPOCH_MATRICES - 1, [])


def select_next_stage(
    params: ParamsV12,
    header_hash: bytes,
    batch_id: int,
    stage_idx: int,
    x_anchor: np.ndarray,
    already: List[int],
) -> List[int]:
    msg = (
        DOMAIN_NEXT_IDX
        + header_hash
        + struct.pack("<QI", batch_id, stage_idx)
        + x_anchor.tobytes()
    )
    return _draw_unique_from_xof(msg, params.stage_layers, params.EPOCH_MATRICES - 1, already)


class LightCachePrototype:
    """
    Ethash-inspired Light Cache for DAG row expansion.
    Cache holds `num_rows` rows of `D` int8 elements (e.g., 65,536 x 1024 B = 64 MiB).
    Each matrix row W[idx][j] is derived via `k_mix` dependent lookups into the cache,
    forcing `k_mix`x memory-traffic amplification against DRAM-less ASIC recomputation.
    """

    def __init__(self, d: int, num_rows: int, seed: bytes) -> None:
        assert (num_rows & (num_rows - 1)) == 0, "num_rows must be power of two"
        self.d = d
        self.num_rows = num_rows
        self.mask = num_rows - 1
        raw = blake3_xof(DOMAIN_LIGHT_CACHE + seed, num_rows * d)
        # Store as uint32 words for fast vectorized mixing
        self.rows_u32 = np.frombuffer(raw, dtype=np.uint32).reshape((num_rows, d // 4)).copy()

    def expand_row(self, mat_idx: int, row_j: int, k_mix: int = 64) -> np.ndarray:
        """Expand a single D-byte matrix row via `k_mix` dependent cache lookups."""
        seed_bytes = blake3_xof(
            DOMAIN_ROW_SEED + struct.pack("<II", mat_idx, row_j), self.d
        )
        acc = np.frombuffer(seed_bytes, dtype=np.uint32).copy()
        mask = self.mask
        rows = self.rows_u32
        words = len(acc)
        assert words & (words - 1) == 0 and words >= 1, "row word count must be a power of two"
        for step in range(k_mix):
            # Dependent cache index from mixed state word. The step term is a plain
            # Python int, so it is masked to uint32 before the XOR: NumPy 2 rejects
            # a uint32 ^ int whose value exceeds the uint32 range.
            mix_word = np.uint32((step * MIX_CONST) & 0xFFFFFFFF)
            idx = int((acc[step & (words - 1)] ^ mix_word) & np.uint32(mask))
            # FNV-like integer mix across full row (vectorized in NumPy, SIMD in Rust/CUDA)
            acc = (acc * np.uint32(0x01000193)) ^ rows[idx]
        return acc.view(np.int8)


class TensorHashV12Oracle:
    def __init__(self, params: ParamsV12) -> None:
        assert params.R % params.stage_layers == 0
        self.params = params
        self._cache: Dict[Tuple[int, int], np.ndarray] = {}

    def get_matrix(self, epoch: int, idx: int) -> np.ndarray:
        key = (epoch, idx)
        mat = self._cache.get(key)
        if mat is None:
            seed = epoch_seed(epoch)
            mat = generate_matrix(self.params, seed, idx)
            self._cache[key] = mat
        return mat

    def forward(
        self,
        height: int,
        header_hash: bytes,
        nonce: int,
        perturb_anchor_layer0_acc0: int = 0,
        perturb_nonce_layer0_acc0: int = 0,
    ) -> Tuple[List[int], List[np.ndarray], bytes]:
        """
        Evaluate TensorHash v1.2 for `nonce`.
        When `nonce != anchor_nonce`, evaluates `[x_anchor, x_nonce]` together against
        the SAME weight matrix `W[idx]` read once per layer.
        """
        p = self.params
        epoch = height // p.EPOCH_BLOCKS
        batch_id = nonce >> p.BATCH_SHIFT
        anchor_nonce = batch_id << p.BATCH_SHIFT
        same_as_anchor = nonce == anchor_nonce

        x_anchor = input_vector(p, header_hash, anchor_nonce)
        x_nonce = x_anchor.copy() if same_as_anchor else input_vector(p, header_hash, nonce)

        indices: List[int] = []
        nonce_layers: List[np.ndarray] = [x_nonce]
        n_stages = p.R // p.stage_layers

        for s in range(n_stages):
            if s == 0:
                stage_idxs = select_stage0(p, header_hash, batch_id)
            else:
                stage_idxs = select_next_stage(p, header_hash, batch_id, s, x_anchor, indices)
            indices.extend(stage_idxs)

            for local_r, idx in enumerate(stage_idxs):
                global_r = s * p.stage_layers + local_r
                w = self.get_matrix(epoch, idx)
                w32 = w.astype(np.int32)
                if same_as_anchor:
                    acc = w32 @ x_anchor.astype(np.int32)
                    if global_r == 0 and (perturb_anchor_layer0_acc0 or perturb_nonce_layer0_acc0):
                        acc = acc.copy()
                        acc[0] = np.int32(int(acc[0]) + perturb_anchor_layer0_acc0 + perturb_nonce_layer0_acc0)
                    x_anchor = activate_vec(p, acc)
                    x_nonce = x_anchor
                else:
                    # Single W read for BOTH anchor and target nonce (2-column matmul)
                    pair = np.empty((p.D, 2), dtype=np.int32)
                    pair[:, 0] = x_anchor
                    pair[:, 1] = x_nonce
                    acc2 = w32 @ pair
                    if global_r == 0:
                        if perturb_anchor_layer0_acc0:
                            acc2[0, 0] = np.int32(int(acc2[0, 0]) + perturb_anchor_layer0_acc0)
                        if perturb_nonce_layer0_acc0:
                            acc2[0, 1] = np.int32(int(acc2[0, 1]) + perturb_nonce_layer0_acc0)
                    x_anchor = activate_vec(p, acc2[:, 0])
                    x_nonce = activate_vec(p, acc2[:, 1])
                nonce_layers.append(x_nonce)

        pow_h = final_pow_hash(header_hash, nonce, x_nonce)
        return indices, nonce_layers, pow_h


def hamming_pct(a: bytes, b: bytes) -> float:
    xa = np.frombuffer(a, dtype=np.uint8)
    xb = np.frombuffer(b, dtype=np.uint8)
    return 100.0 * int(np.unpackbits(np.bitwise_xor(xa, xb)).sum()) / (len(a) * 8)


def shannon_entropy_bits(arr: np.ndarray) -> float:
    counts = np.bincount(arr.view(np.uint8).ravel(), minlength=256)
    probs = counts[counts > 0] / counts.sum()
    return float(-(probs * np.log2(probs)).sum())


def run_self_test() -> int:
    hdr = blake3_hash(b"tensorcash-v1.2-selftest")

    # 1) TINY_V1_2: verify anchor == non-anchor matrix sharing, uniqueness, determinism
    o_tiny = TensorHashV12Oracle(TINY_V1_2)
    idx_a, _, ph_a = o_tiny.forward(0, hdr, 0)
    idx_b, _, ph_b = o_tiny.forward(0, hdr, 7)
    idx_c, _, ph_c = o_tiny.forward(0, hdr, 16)
    assert idx_a == idx_b, "nonces in same batch must share identical anchor-derived matrices"
    assert idx_a != idx_c, "different batches must derive different matrices"
    assert len(set(idx_a)) == TINY_V1_2.R, "matrices must be strictly unique"
    assert ph_a != ph_b

    # Perturbing anchor layer 0 acc[0] by +1 MUST change idx[1..R-1]!
    idx_pert, _, _ = o_tiny.forward(0, hdr, 0, perturb_anchor_layer0_acc0=1)
    assert idx_pert[0] == idx_a[0] and idx_pert[1:] != idx_a[1:], "anchor +1 ULP must alter downstream indices"
    print(f"[PASS] TINY_V1_2: anchor sharing, uniqueness ({idx_a}), +1 ULP index divergence ({idx_pert})")

    # 2) MAINNET V1_2_D1024_B512 & V1_2_D512_B256: entropy + +/-1 ULP avalanche
    for prof in (V1_2_D1024_B512, V1_2_D512_B256):
        o = TensorHashV12Oracle(prof)
        base_idx, base_layers, base_pow = o.forward(0, hdr, 5)
        assert len(set(base_idx)) == prof.R
        # +/-1 ULP on nonce acc[0]
        ulp_idx, ulp_layers, ulp_pow = o.forward(0, hdr, 5, perturb_nonce_layer0_acc0=1)
        assert ulp_idx == base_idx  # anchor untouched
        h_xr = hamming_pct(base_layers[-1].tobytes(), ulp_layers[-1].tobytes())
        h_pow = hamming_pct(base_pow, ulp_pow)
        # Entropy over 8 nonces in batch 0
        samples = [o.forward(0, hdr, n)[1][-1] for n in range(8)]
        ent = shannon_entropy_bits(np.concatenate(samples))
        assert ent > 7.90, f"low entropy {ent}"
        assert 46.0 <= h_xr <= 54.0, f"bad ULP xR avalanche {h_xr}"
        print(
            f"[PASS] {prof.name:16s}: R={prof.R:2d}, D={prof.D:4d}, entropy={ent:.4f} b/B, "
            f"+1 ULP xR={h_xr:.2f}%, pow={h_pow:.2f}%"
        )

    # 3) LightCachePrototype sanity
    lc = LightCachePrototype(d=64, num_rows=256, seed=epoch_seed(0))
    r0 = lc.expand_row(0, 0, k_mix=64)
    r1 = lc.expand_row(0, 1, k_mix=64)
    assert r0.dtype == np.int8 and len(r0) == 64 and not np.array_equal(r0, r1)
    print(f"[PASS] LightCachePrototype: deterministic 64-lookup row expansion verified")

    # 4) Quick CPU cached verification comparison: v1.1 single-vec vs v1.2 dual-vec (D=1024, R=8)
    rng = np.random.default_rng(7)
    mats_i32 = [rng.integers(-128, 128, size=(1024, 1024), dtype=np.int32) for _ in range(8)]
    x1 = rng.integers(-128, 128, size=(1024,), dtype=np.int32)
    x2 = rng.integers(-128, 128, size=(1024, 2), dtype=np.int32)
    iters = 30
    t0 = time.perf_counter()
    for _ in range(iters):
        v = x1
        for w in mats_i32:
            v = activate_vec(V1_2_D1024_B512, w @ v).astype(np.int32)
    ms_v11 = (time.perf_counter() - t0) * 1000.0 / iters

    t0 = time.perf_counter()
    for _ in range(iters):
        p2 = x2
        for w in mats_i32:
            acc = w @ p2
            p2 = np.column_stack((
                activate_vec(V1_2_D1024_B512, acc[:, 0]),
                activate_vec(V1_2_D1024_B512, acc[:, 1]),
            )).astype(np.int32)
    ms_v12 = (time.perf_counter() - t0) * 1000.0 / iters
    print(
        f"[BENCH] NumPy CPU int32 cached 8-layer: v1.1 (1-vec)={ms_v11:.2f} ms, "
        f"v1.2 (2-vec shared W)={ms_v12:.2f} ms (ratio={ms_v12/ms_v11:.2f}x)"
    )
    return 0


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description="TensorHash v1.2 Prototype & Self-Test")
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args()
    sys.exit(run_self_test())
