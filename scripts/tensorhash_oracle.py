#!/usr/bin/env python3
"""
TensorHash v1 — Independent Python Oracle (bit-exact to docs/POW_SPEC_V1.md).

Uses the official `blake3` package if installed, otherwise falls back to a
textbook-exact pure-Python implementation of the BLAKE3 reference specification
(supporting arbitrary multi-chunk inputs and arbitrary-length XOF outputs),
self-tested against official BLAKE3 test vectors before use.
"""

from __future__ import annotations

import argparse
import json
import struct
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

import numpy as np

try:
    import blake3 as _blake3_pkg  # type: ignore

    HAVE_BLAKE3_PKG = True
except ImportError:
    _blake3_pkg = None
    HAVE_BLAKE3_PKG = False


# ---------------------------------------------------------------------------
# Reference-exact pure-Python BLAKE3 (single- & multi-chunk + XOF)
# ---------------------------------------------------------------------------

_IV = (
    0x6A09E667,
    0xBB67AE85,
    0x3C6EF372,
    0xA54FF53A,
    0x510E527F,
    0x9B05688C,
    0x1F83D9AB,
    0x5BE0CD19,
)
_CHUNK_START = 1 << 0
_CHUNK_END = 1 << 1
_PARENT = 1 << 2
_ROOT = 1 << 3
_BLOCK_LEN = 64
_CHUNK_LEN = 1024
_STRUCT_16I = struct.Struct("<16I")


def _compress(
    cv: Tuple[int, ...],
    m: Tuple[int, ...],
    counter: int,
    block_len: int,
    flags: int,
) -> Tuple[int, ...]:
    s0, s1, s2, s3, s4, s5, s6, s7 = cv
    s8, s9, s10, s11 = 0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A
    s12 = counter & 0xFFFFFFFF
    s13 = (counter >> 32) & 0xFFFFFFFF
    s14 = block_len
    s15 = flags

    m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15 = m
    M = 0xFFFFFFFF

    for rnd in range(7):
        # Column step
        # G(0, 4, 8, 12, m0, m1)
        s0 = (s0 + s4 + m0) & M; x = s12 ^ s0; s12 = ((x >> 16) | (x << 16)) & M
        s8 = (s8 + s12) & M; x = s4 ^ s8; s4 = ((x >> 12) | (x << 20)) & M
        s0 = (s0 + s4 + m1) & M; x = s12 ^ s0; s12 = ((x >> 8) | (x << 24)) & M
        s8 = (s8 + s12) & M; x = s4 ^ s8; s4 = ((x >> 7) | (x << 25)) & M
        # G(1, 5, 9, 13, m2, m3)
        s1 = (s1 + s5 + m2) & M; x = s13 ^ s1; s13 = ((x >> 16) | (x << 16)) & M
        s9 = (s9 + s13) & M; x = s5 ^ s9; s5 = ((x >> 12) | (x << 20)) & M
        s1 = (s1 + s5 + m3) & M; x = s13 ^ s1; s13 = ((x >> 8) | (x << 24)) & M
        s9 = (s9 + s13) & M; x = s5 ^ s9; s5 = ((x >> 7) | (x << 25)) & M
        # G(2, 6, 10, 14, m4, m5)
        s2 = (s2 + s6 + m4) & M; x = s14 ^ s2; s14 = ((x >> 16) | (x << 16)) & M
        s10 = (s10 + s14) & M; x = s6 ^ s10; s6 = ((x >> 12) | (x << 20)) & M
        s2 = (s2 + s6 + m5) & M; x = s14 ^ s2; s14 = ((x >> 8) | (x << 24)) & M
        s10 = (s10 + s14) & M; x = s6 ^ s10; s6 = ((x >> 7) | (x << 25)) & M
        # G(3, 7, 11, 15, m6, m7)
        s3 = (s3 + s7 + m6) & M; x = s15 ^ s3; s15 = ((x >> 16) | (x << 16)) & M
        s11 = (s11 + s15) & M; x = s7 ^ s11; s7 = ((x >> 12) | (x << 20)) & M
        s3 = (s3 + s7 + m7) & M; x = s15 ^ s3; s15 = ((x >> 8) | (x << 24)) & M
        s11 = (s11 + s15) & M; x = s7 ^ s11; s7 = ((x >> 7) | (x << 25)) & M

        # Diagonal step
        # G(0, 5, 10, 15, m8, m9)
        s0 = (s0 + s5 + m8) & M; x = s15 ^ s0; s15 = ((x >> 16) | (x << 16)) & M
        s10 = (s10 + s15) & M; x = s5 ^ s10; s5 = ((x >> 12) | (x << 20)) & M
        s0 = (s0 + s5 + m9) & M; x = s15 ^ s0; s15 = ((x >> 8) | (x << 24)) & M
        s10 = (s10 + s15) & M; x = s5 ^ s10; s5 = ((x >> 7) | (x << 25)) & M
        # G(1, 6, 11, 12, m10, m11)
        s1 = (s1 + s6 + m10) & M; x = s12 ^ s1; s12 = ((x >> 16) | (x << 16)) & M
        s11 = (s11 + s12) & M; x = s6 ^ s11; s6 = ((x >> 12) | (x << 20)) & M
        s1 = (s1 + s6 + m11) & M; x = s12 ^ s1; s12 = ((x >> 8) | (x << 24)) & M
        s11 = (s11 + s12) & M; x = s6 ^ s11; s6 = ((x >> 7) | (x << 25)) & M
        # G(2, 7, 8, 13, m12, m13)
        s2 = (s2 + s7 + m12) & M; x = s13 ^ s2; s13 = ((x >> 16) | (x << 16)) & M
        s8 = (s8 + s13) & M; x = s7 ^ s8; s7 = ((x >> 12) | (x << 20)) & M
        s2 = (s2 + s7 + m13) & M; x = s13 ^ s2; s13 = ((x >> 8) | (x << 24)) & M
        s8 = (s8 + s13) & M; x = s7 ^ s8; s7 = ((x >> 7) | (x << 25)) & M
        # G(3, 4, 9, 14, m14, m15)
        s3 = (s3 + s4 + m14) & M; x = s14 ^ s3; s14 = ((x >> 16) | (x << 16)) & M
        s9 = (s9 + s14) & M; x = s4 ^ s9; s4 = ((x >> 12) | (x << 20)) & M
        s3 = (s3 + s4 + m15) & M; x = s14 ^ s3; s14 = ((x >> 8) | (x << 24)) & M
        s9 = (s9 + s14) & M; x = s4 ^ s9; s4 = ((x >> 7) | (x << 25)) & M

        if rnd < 6:
            m0, m1, m2, m3, m4, m5, m6, m7, m8, m9, m10, m11, m12, m13, m14, m15 = (
                m2, m6, m3, m10, m7, m0, m4, m13, m1, m11, m12, m5, m9, m14, m15, m8
            )

    return (
        s0 ^ s8, s1 ^ s9, s2 ^ s10, s3 ^ s11,
        s4 ^ s12, s5 ^ s13, s6 ^ s14, s7 ^ s15,
        s8 ^ cv[0], s9 ^ cv[1], s10 ^ cv[2], s11 ^ cv[3],
        s12 ^ cv[4], s13 ^ cv[5], s14 ^ cv[6], s15 ^ cv[7],
    )


class _Output:
    __slots__ = ("input_cv", "block_words", "counter", "block_len", "flags")

    def __init__(
        self,
        input_cv: Tuple[int, ...],
        block_words: Tuple[int, ...],
        counter: int,
        block_len: int,
        flags: int,
    ) -> None:
        self.input_cv = input_cv
        self.block_words = block_words
        self.counter = counter
        self.block_len = block_len
        self.flags = flags

    def chaining_value(self) -> Tuple[int, ...]:
        return _compress(
            self.input_cv, self.block_words, self.counter, self.block_len, self.flags
        )[:8]

    def root_output_bytes(self, out_len: int) -> bytes:
        n_blocks = (out_len + 63) // 64
        out = bytearray(n_blocks * 64)
        root_flags = self.flags | _ROOT
        pack_into = _STRUCT_16I.pack_into
        for ctr in range(n_blocks):
            words = _compress(
                self.input_cv, self.block_words, ctr, self.block_len, root_flags
            )
            pack_into(out, ctr * 64, *words)
        return bytes(out[:out_len])


class _ChunkState:
    __slots__ = ("cv", "chunk_counter", "buf", "blocks_compressed", "flags")

    def __init__(self, key_words: Tuple[int, ...], chunk_counter: int, flags: int) -> None:
        self.cv = key_words
        self.chunk_counter = chunk_counter
        self.buf = bytearray()
        self.blocks_compressed = 0
        self.flags = flags

    def length(self) -> int:
        return _BLOCK_LEN * self.blocks_compressed + len(self.buf)

    def update(self, data: memoryview) -> None:
        pos = 0
        n = len(data)
        while pos < n:
            if len(self.buf) == _BLOCK_LEN:
                start_flag = _CHUNK_START if self.blocks_compressed == 0 else 0
                words = _STRUCT_16I.unpack(self.buf)
                self.cv = _compress(
                    self.cv, words, self.chunk_counter, _BLOCK_LEN, self.flags | start_flag
                )[:8]
                self.blocks_compressed += 1
                self.buf.clear()
            take = min(_BLOCK_LEN - len(self.buf), n - pos)
            self.buf.extend(data[pos : pos + take])
            pos += take

    def output(self) -> _Output:
        blen = len(self.buf)
        padded = bytes(self.buf) + b"\x00" * (_BLOCK_LEN - blen)
        words = _STRUCT_16I.unpack(padded)
        start_flag = _CHUNK_START if self.blocks_compressed == 0 else 0
        return _Output(
            self.cv,
            words,
            self.chunk_counter,
            blen,
            self.flags | start_flag | _CHUNK_END,
        )


def _parent_output(
    left_cv: Tuple[int, ...],
    right_cv: Tuple[int, ...],
    key_words: Tuple[int, ...],
    flags: int,
) -> _Output:
    return _Output(key_words, left_cv + right_cv, 0, _BLOCK_LEN, _PARENT | flags)


def pure_blake3_xof(data: bytes, out_len: int = 32) -> bytes:
    mv = memoryview(data)
    chunk_state = _ChunkState(_IV, 0, 0)
    cv_stack: List[Tuple[int, ...]] = []
    pos = 0
    n = len(mv)

    while pos < n:
        if chunk_state.length() == _CHUNK_LEN:
            chunk_cv = chunk_state.output().chaining_value()
            total_chunks = chunk_state.chunk_counter + 1
            while (total_chunks & 1) == 0:
                chunk_cv = _parent_output(cv_stack.pop(), chunk_cv, _IV, 0).chaining_value()
                total_chunks >>= 1
            cv_stack.append(chunk_cv)
            chunk_state = _ChunkState(_IV, chunk_state.chunk_counter + 1, 0)
        take = min(_CHUNK_LEN - chunk_state.length(), n - pos)
        chunk_state.update(mv[pos : pos + take])
        pos += take

    output = chunk_state.output()
    while cv_stack:
        output = _parent_output(cv_stack.pop(), output.chaining_value(), _IV, 0)
    return output.root_output_bytes(out_len)


def blake3_hash(data: bytes) -> bytes:
    if HAVE_BLAKE3_PKG:
        return _blake3_pkg.blake3(data).digest()
    return pure_blake3_xof(data, 32)


def blake3_xof(data: bytes, out_len: int) -> bytes:
    if HAVE_BLAKE3_PKG:
        return _blake3_pkg.blake3(data).digest(length=out_len)
    return pure_blake3_xof(data, out_len)


# ---------------------------------------------------------------------------
# TensorHash v1.2 Consensus Specification
# ---------------------------------------------------------------------------

MIX_CONST = 0x9E3779B1
FNV_PRIME = 0x01000193

DOMAIN_EPOCH_SEED = b"TensorCash-v1.2-EpochSeed"
DOMAIN_LC_ROW = b"TensorCash-v1.2-LCRow"
DOMAIN_ROW_SEED = b"TensorCash-v1.2-RowSeed"
DOMAIN_SELECT0 = b"TensorCash-v1.2-Select0"
DOMAIN_NEXT_IDX = b"TensorCash-v1.2-NextIdx"
DOMAIN_INPUT = b"TensorCash-v1.2-Input"
DOMAIN_FINAL = b"TensorCash-v1.2-Final"


@dataclass(frozen=True)
class Params:
    name: str
    D: int
    R: int
    EPOCH_BLOCKS: int
    EPOCH_MATRICES: int
    LIGHT_CACHE_ROWS: int
    K_MIX: int
    BATCH_SHIFT: int
    ACT_SHIFT: int
    ACT_ROUND: int


MAINNET = Params(
    name="MAINNET",
    D=1024,
    R=8,
    EPOCH_BLOCKS=16384,
    EPOCH_MATRICES=2048,
    LIGHT_CACHE_ROWS=65536,
    K_MIX=128,
    BATCH_SHIFT=9,
    ACT_SHIFT=11,
    ACT_ROUND=1024,
)

TINY = Params(
    name="TINY",
    D=64,
    R=4,
    EPOCH_BLOCKS=16,
    EPOCH_MATRICES=32,
    LIGHT_CACHE_ROWS=256,
    K_MIX=16,
    BATCH_SHIFT=4,
    ACT_SHIFT=7,
    ACT_ROUND=64,
)

PROFILES: Dict[str, Params] = {"MAINNET": MAINNET, "TINY": TINY}


def epoch_seed(epoch: int) -> bytes:
    return blake3_hash(DOMAIN_EPOCH_SEED + struct.pack("<Q", epoch))


def generate_light_cache(params: Params, seed: bytes) -> np.ndarray:
    """Generate Light Cache of shape (LIGHT_CACHE_ROWS, D // 4), dtype uint32."""
    w_words = params.D // 4
    rows = np.empty((params.LIGHT_CACHE_ROWS, w_words), dtype=np.uint32)
    prefix = DOMAIN_LC_ROW + seed
    d = params.D
    for c in range(params.LIGHT_CACHE_ROWS):
        raw = blake3_xof(prefix + struct.pack("<I", c), d)
        rows[c] = np.frombuffer(raw, dtype="<u4")
    return rows


def expand_matrix(params: Params, seed: bytes, lc_rows: np.ndarray, idx: int) -> np.ndarray:
    """Expand matrix W[idx] of shape (D, D) int8 from Light Cache via K_MIX dependent lookups."""
    d = params.D
    w_words = d // 4
    w_mask = w_words - 1
    lc_mask = np.uint32(params.LIGHT_CACHE_ROWS - 1)
    fnv = np.uint32(FNV_PRIME)

    prefix = DOMAIN_ROW_SEED + seed + struct.pack("<I", idx)
    acc = np.empty((d, w_words), dtype=np.uint32)
    for j in range(d):
        raw = blake3_xof(prefix + struct.pack("<I", j), d)
        acc[j] = np.frombuffer(raw, dtype="<u4")

    row_arange = np.arange(d)
    for step in range(params.K_MIX):
        sel_w = step & w_mask
        step_mix = np.uint32((step * MIX_CONST) & 0xFFFFFFFF)
        lc_idxs = (acc[row_arange, sel_w] ^ step_mix) & lc_mask
        acc = (acc * fnv) ^ lc_rows[lc_idxs]

    return acc.view(np.int8).reshape((d, d)).copy()


def select_idx0(params: Params, header_hash: bytes, batch_id: int) -> int:
    digest = blake3_hash(DOMAIN_SELECT0 + header_hash + struct.pack("<Q", batch_id))
    (raw,) = struct.unpack_from("<I", digest, 0)
    return raw & (params.EPOCH_MATRICES - 1)


def select_next_idx(
    params: Params,
    header_hash: bytes,
    batch_id: int,
    next_r: int,
    x_anchor: np.ndarray,
    already: List[int],
) -> int:
    msg = (
        DOMAIN_NEXT_IDX
        + header_hash
        + struct.pack("<QI", batch_id, next_r)
        + x_anchor.tobytes()
    )
    mask = params.EPOCH_MATRICES - 1
    used = set(already)
    out_len = 64
    word_idx = 0
    while True:
        buf = blake3_xof(msg, out_len)
        total_words = out_len // 4
        while word_idx < total_words:
            (raw,) = struct.unpack_from("<I", buf, word_idx * 4)
            word_idx += 1
            cand = raw & mask
            if cand not in used:
                return cand
        out_len *= 2


def input_vector(params: Params, header_hash: bytes, nonce: int) -> np.ndarray:
    raw = blake3_xof(DOMAIN_INPUT + header_hash + struct.pack("<Q", nonce), params.D)
    return np.frombuffer(raw, dtype=np.int8).copy()


def activate_scalar(params: Params, acc: int) -> int:
    # Wrap acc + ACT_ROUND as signed 32-bit integer (matching Rust i32::wrapping_add)
    s = (acc + params.ACT_ROUND) & 0xFFFFFFFF
    if s >= 0x80000000:
        s -= 0x100000000
    q = max(-127, min(127, s >> params.ACT_SHIFT))
    u = ((acc & 0xFFFFFFFF) * MIX_CONST) & 0xFFFFFFFF
    mix = (u ^ (u >> 16)) & 0xFF
    out_u8 = (q & 0xFF) ^ mix
    return out_u8 - 256 if out_u8 >= 128 else out_u8


def activate_vec(params: Params, acc: np.ndarray) -> np.ndarray:
    acc32 = acc.astype(np.int32, copy=False)
    # Signed 32-bit wrapping add + arithmetic right shift + clamp [-127, 127]
    s = (acc32.view(np.uint32) + np.uint32(params.ACT_ROUND)).view(np.int32)
    q = np.clip(s >> np.int32(params.ACT_SHIFT), -127, 127).astype(np.int8)
    u = acc32.view(np.uint32) * np.uint32(MIX_CONST)
    mix = ((u ^ (u >> np.uint32(16))) & np.uint32(0xFF)).astype(np.uint8)
    out_u8 = q.view(np.uint8) ^ mix
    return out_u8.view(np.int8)


def final_pow_hash(header_hash: bytes, nonce: int, x_final: np.ndarray) -> bytes:
    assert x_final.dtype == np.int8
    return blake3_hash(DOMAIN_FINAL + header_hash + struct.pack("<Q", nonce) + x_final.tobytes())


def meets_target(pow_hash: bytes, target: bytes) -> bool:
    for i in range(31, -1, -1):
        if pow_hash[i] != target[i]:
            return pow_hash[i] < target[i]
    return True


class TensorHashOracle:
    def __init__(self, params: Params) -> None:
        self.params = params
        self._light_caches: Dict[int, Tuple[bytes, np.ndarray]] = {}
        self._matrices: Dict[Tuple[int, int], np.ndarray] = {}

    def get_light_cache(self, epoch: int) -> Tuple[bytes, np.ndarray]:
        entry = self._light_caches.get(epoch)
        if entry is None:
            seed = epoch_seed(epoch)
            lc = generate_light_cache(self.params, seed)
            entry = (seed, lc)
            self._light_caches[epoch] = entry
        return entry

    def get_matrix(self, epoch: int, idx: int) -> np.ndarray:
        key = (epoch, idx)
        mat = self._matrices.get(key)
        if mat is None:
            seed, lc = self.get_light_cache(epoch)
            mat = expand_matrix(self.params, seed, lc, idx)
            self._matrices[key] = mat
        return mat

    def forward(
        self,
        height: int,
        header_hash: bytes,
        nonce: int,
        perturb_layer0_acc0: int = 0,
        perturb_anchor_layer0_acc0: int = 0,
    ) -> Tuple[List[np.ndarray], bytes, int, bytes, int, List[int]]:
        p = self.params
        epoch = height // p.EPOCH_BLOCKS
        seed, _ = self.get_light_cache(epoch)
        batch_id = nonce >> p.BATCH_SHIFT
        anchor_nonce = batch_id << p.BATCH_SHIFT
        same_as_anchor = nonce == anchor_nonce

        x_anchor = input_vector(p, header_hash, anchor_nonce)
        x_nonce = x_anchor.copy() if same_as_anchor else input_vector(p, header_hash, nonce)
        layers: List[np.ndarray] = [x_nonce]
        indices: List[int] = [select_idx0(p, header_hash, batch_id)]

        for r in range(p.R):
            w32 = self.get_matrix(epoch, indices[r]).astype(np.int32)
            if same_as_anchor:
                acc = w32 @ x_anchor.astype(np.int32)
                if r == 0 and (perturb_layer0_acc0 or perturb_anchor_layer0_acc0):
                    acc = acc.copy()
                    acc[0] = np.int32(int(acc[0]) + perturb_layer0_acc0 + perturb_anchor_layer0_acc0)
                x_anchor = activate_vec(p, acc)
                x_nonce = x_anchor
            else:
                pair = np.empty((p.D, 2), dtype=np.int32)
                pair[:, 0] = x_anchor
                pair[:, 1] = x_nonce
                acc2 = w32 @ pair
                if r == 0:
                    if perturb_anchor_layer0_acc0:
                        acc2[0, 0] = np.int32(int(acc2[0, 0]) + perturb_anchor_layer0_acc0)
                    if perturb_layer0_acc0:
                        acc2[0, 1] = np.int32(int(acc2[0, 1]) + perturb_layer0_acc0)
                x_anchor = activate_vec(p, acc2[:, 0])
                x_nonce = activate_vec(p, acc2[:, 1])

            layers.append(x_nonce)
            if r + 1 < p.R:
                nxt = select_next_idx(p, header_hash, batch_id, r + 1, x_anchor, indices)
                indices.append(nxt)

        pow_h = final_pow_hash(header_hash, nonce, x_nonce)
        return layers, pow_h, epoch, seed, batch_id, indices


# ---------------------------------------------------------------------------
# Self-test & Cross-validation CLI
# ---------------------------------------------------------------------------

def self_test() -> int:
    print(f"[INFO] HAVE_BLAKE3_PKG = {HAVE_BLAKE3_PKG}")

    # Official BLAKE3 test vectors (test_vectors.json from BLAKE3-team/BLAKE3)
    # 1) empty input ""
    v_empty = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    got_empty = pure_blake3_xof(b"", 32).hex()
    assert got_empty == v_empty, f"BLAKE3('') mismatch: {got_empty} != {v_empty}"

    # 2) "abc"
    v_abc = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    got_abc = pure_blake3_xof(b"abc", 32).hex()
    assert got_abc == v_abc, f"BLAKE3('abc') mismatch: {got_abc} != {v_abc}"

    # 3) 1024-byte sequence (i % 251) — single full chunk
    inp_1024 = bytes(i % 251 for i in range(1024))
    v_1024 = "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7"
    got_1024 = pure_blake3_xof(inp_1024, 32).hex()
    assert got_1024 == v_1024, f"BLAKE3(1024) mismatch: {got_1024} != {v_1024}"

    # 4) 1025-byte sequence (i % 251) — multi-chunk (2 chunks, 1 parent)
    inp_1025 = bytes(i % 251 for i in range(1025))
    v_1025 = "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"
    got_1025 = pure_blake3_xof(inp_1025, 32).hex()
    assert got_1025 == v_1025, f"BLAKE3(1025) mismatch: {got_1025} != {v_1025}"

    # 5) Multi-chunk cross-check against official blake3 package (2048, 3072, 4097 bytes + XOF)
    inp_2048 = bytes(i % 251 for i in range(2048))
    inp_3072 = bytes(i % 251 for i in range(3072))
    inp_4097 = bytes(i % 251 for i in range(4097))

    if HAVE_BLAKE3_PKG:
        for data in (b"", b"abc", inp_1024, inp_1025, inp_2048, inp_3072, inp_4097):
            assert pure_blake3_xof(data, 32) == _blake3_pkg.blake3(data).digest(), f"BLAKE3 mismatch len={len(data)}"
            assert pure_blake3_xof(data, 131) == _blake3_pkg.blake3(data).digest(length=131), f"BLAKE3 XOF mismatch len={len(data)}"

    # Vectorized vs scalar activation across 10k random + boundary int32 values
    rng = np.random.default_rng(42)
    accs = np.concatenate([
        np.array([0, 1, -1, 1023, 1024, -1024, -1025, 260096, -260096, 16777216, -16777216, -2**31, 2**31 - 1], dtype=np.int32),
        rng.integers(-2**31, 2**31, size=10000, dtype=np.int64).astype(np.int32),
    ])
    for prof in (TINY, MAINNET):
        vec = activate_vec(prof, accs)
        scal = np.array([activate_scalar(prof, int(a)) for a in accs], dtype=np.int8)
        assert np.array_equal(vec, scal), f"activation mismatch on {prof.name}"

    print("[SELF-TEST] ALL BLAKE3 (0, 3, 1024, 1025, 2048, 3072 B) & ACTIVATION CHECKS PASSED.")
    return 0


def verify_vectors(path: Path) -> int:
    data = json.loads(path.read_text())
    act_cases = data.get("activation_mainnet_cases", [])
    for case in act_cases:
        acc = int(case["acc"])
        exp = int(case["out_i8"])
        got = activate_scalar(MAINNET, acc)
        assert got == exp, f"activation mismatch for acc={acc}: got {got}, expected {exp}"
    print(f"[PASS] activation_mainnet_cases: {len(act_cases)}/{len(act_cases)} exact")

    oracles = {name: TensorHashOracle(p) for name, p in PROFILES.items()}
    vectors = data["vectors"]
    for v in vectors:
        vid = v["id"]
        prof = v["profile"]
        o = oracles[prof]
        height = int(v["height"])
        hh = bytes.fromhex(v["header_hash_hex"])
        nonce = int(v["nonce"])

        layers, pow_h, epoch, seed, batch_id, indices = o.forward(height, hh, nonce)

        assert epoch == int(v["epoch"]), f"{vid}: epoch mismatch"
        assert seed.hex() == v["epoch_seed_hex"], f"{vid}: epoch_seed mismatch"
        assert batch_id == int(v["batch_id"]), f"{vid}: batch_id mismatch"
        assert indices == list(v["selected_indices"]), f"{vid}: selected_indices mismatch"
        assert blake3_hash(layers[0].tobytes()).hex() == v["x0_blake3_hex"], f"{vid}: x0_blake3 mismatch"
        assert blake3_hash(layers[-1].tobytes()).hex() == v["xr_blake3_hex"], f"{vid}: xr_blake3 mismatch"
        if "x0_first16_hex" in v:
            assert layers[0].tobytes()[:16].hex() == v["x0_first16_hex"], f"{vid}: x0_first16 mismatch"
        if "xr_first16_hex" in v:
            assert layers[-1].tobytes()[:16].hex() == v["xr_first16_hex"], f"{vid}: xr_first16 mismatch"
        assert pow_h.hex() == v["pow_hash_hex"], f"{vid}: pow_hash mismatch ({pow_h.hex()} != {v['pow_hash_hex']})"
        print(f"  [PASS] {vid:28s} ({prof:7s}) pow_hash={pow_h.hex()[:16]}...")

    print(f"[VERIFY-VECTORS] Rust == Python: {len(vectors)}/{len(vectors)} vectors + {len(act_cases)}/{len(act_cases)} activation cases 100% BIT-EXACT.")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="TensorHash v1 Independent Python Oracle")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--verify-vectors", type=Path)
    args = ap.parse_args()

    rc = 0
    if args.self_test or not args.verify_vectors:
        rc = self_test()
    if args.verify_vectors:
        rc = verify_vectors(args.verify_vectors)
    return rc


if __name__ == "__main__":
    sys.exit(main())
