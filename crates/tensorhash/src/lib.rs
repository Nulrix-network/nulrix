//! Reference implementation and consensus verifier for **TensorHash v1.2**.
//!
//! Bit-exact according to `docs/POW_SPEC_V1.md`:
//! - `D=1024, R=8, B=512`, `EPOCH_BLOCKS=16384`, `EPOCH_MATRICES=2048` (`2 GiB`)
//! - `64 MiB` Light-Cache DAG row expansion (`K_MIX=128`) blocking DRAM-less ASIC recomputation
//! - Anchor-Dependent sequential matrix selection blocking BLAKE3 `batch_id` grinding & L2 cherry-picking

pub mod asert;
pub mod emission;
pub mod header;
pub mod lwma;
pub mod network_params;
pub mod reorg_guard;
pub mod stratum;
pub mod zebra_rpc;

use blake3::Hasher;

/// Odd 32-bit golden-ratio multiplier for exact-bit avalanche and Light-Cache index mixing.
pub const MIX_CONST: u32 = 0x9E37_79B1;

/// 32-bit FNV-1a prime for Light-Cache row mixing.
pub const FNV_PRIME: u32 = 0x0100_0193;

const DOMAIN_EPOCH_SEED: &[u8] = b"TensorCash-v1.2-EpochSeed"; // 25 B (+8 = 33 B)
const DOMAIN_LC_ROW: &[u8] = b"TensorCash-v1.2-LCRow";         // 21 B (+36 = 57 B)
const DOMAIN_ROW_SEED: &[u8] = b"TensorCash-v1.2-RowSeed";     // 23 B (+40 = 63 B)
const DOMAIN_SELECT0: &[u8] = b"TensorCash-v1.2-Select0";      // 23 B (+40 = 63 B)
const DOMAIN_NEXT_IDX: &[u8] = b"TensorCash-v1.2-NextIdx";     // 23 B (+44 + D = 67 + D B)
const DOMAIN_INPUT: &[u8] = b"TensorCash-v1.2-Input";          // 21 B (+40 = 61 B)
const DOMAIN_FINAL: &[u8] = b"TensorCash-v1.2-Final";          // 21 B (+40 + D = 61 + D B)

/// Consensus parameters for a TensorHash v1.2 profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    pub name: &'static str,
    pub d: usize,
    pub r: usize,
    pub epoch_blocks: u64,
    pub epoch_matrices: u32,
    pub light_cache_rows: u32,
    pub k_mix: u32,
    pub batch_shift: u32,
    pub act_shift: u32,
    pub act_round: i32,
}

impl Params {
    /// Mainnet consensus profile (`D=1024, R=8, B=512`, `2 GiB` DAG, `64 MiB` Light-Cache, `K_MIX=128`).
    pub const MAINNET: Self = Self {
        name: "MAINNET",
        d: 1024,
        r: 8,
        epoch_blocks: 16_384,
        epoch_matrices: 2048,
        light_cache_rows: 65_536,
        k_mix: 128,
        batch_shift: 9,
        act_shift: 11,
        act_round: 1024,
    };

    /// Compact unit-test profile (`D=64, R=4, B=16`, `128 KiB` DAG, `16 KiB` Light-Cache, `K_MIX=16`).
    pub const TINY: Self = Self {
        name: "TINY",
        d: 64,
        r: 4,
        epoch_blocks: 16,
        epoch_matrices: 32,
        light_cache_rows: 256,
        k_mix: 16,
        batch_shift: 4,
        act_shift: 7,
        act_round: 64,
    };

    #[inline]
    pub const fn matrix_elems(&self) -> usize {
        self.d * self.d
    }

    #[inline]
    pub const fn row_words(&self) -> usize {
        self.d / 4
    }

    #[inline]
    pub const fn epoch_from_height(&self, height: u64) -> u64 {
        height / self.epoch_blocks
    }

    #[inline]
    pub const fn batch_id(&self, nonce: u64) -> u64 {
        nonce >> self.batch_shift
    }

    #[inline]
    pub const fn anchor_nonce(&self, nonce: u64) -> u64 {
        (nonce >> self.batch_shift) << self.batch_shift
    }
}

/// Complete output of a single TensorHash v1.2 evaluation (test vectors & debugging).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalTrace {
    pub epoch: u64,
    pub epoch_seed: [u8; 32],
    pub batch_id: u64,
    pub selected_indices: Vec<u32>,
    pub x0: Vec<i8>,
    pub xr: Vec<i8>,
    pub pow_hash: [u8; 32],
}

#[inline]
fn i8_as_u8(slice: &[i8]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(slice.as_ptr() as *const u8, slice.len()) }
}

/// `BLAKE3("TensorCash-v1.2-EpochSeed" || le64(epoch))`
#[inline]
pub fn epoch_seed(epoch: u64) -> [u8; 32] {
    let mut h = Hasher::new();
    h.update(DOMAIN_EPOCH_SEED);
    h.update(&epoch.to_le_bytes());
    *h.finalize().as_bytes()
}

/// Select layer-0 matrix index `idx[0]` from `(header_hash, batch_id)`.
#[inline]
pub fn select_idx0(params: &Params, header_hash: &[u8; 32], batch_id: u64) -> u32 {
    debug_assert!(params.epoch_matrices.is_power_of_two());
    let mut h = Hasher::new();
    h.update(DOMAIN_SELECT0);
    h.update(header_hash);
    h.update(&batch_id.to_le_bytes());
    let digest = h.finalize();
    let b = digest.as_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]]) & (params.epoch_matrices - 1)
}

/// Select the next unique matrix index `idx[next_r]` (`1 <= next_r < R`) from `x_anchor[next_r]`.
pub fn select_next_idx(
    params: &Params,
    header_hash: &[u8; 32],
    batch_id: u64,
    next_r: u32,
    x_anchor: &[i8],
    already: &[u32],
) -> u32 {
    debug_assert!(params.epoch_matrices.is_power_of_two());
    debug_assert_eq!(x_anchor.len(), params.d);
    let mask = params.epoch_matrices - 1;

    let mut h = Hasher::new();
    h.update(DOMAIN_NEXT_IDX);
    h.update(header_hash);
    h.update(&batch_id.to_le_bytes());
    h.update(&next_r.to_le_bytes());
    h.update(i8_as_u8(x_anchor));

    let mut xof = h.finalize_xof();
    let mut word = [0u8; 4];
    loop {
        xof.fill(&mut word);
        let cand = u32::from_le_bytes(word) & mask;
        if !already.contains(&cand) {
            return cand;
        }
    }
}

/// Generate initial activation vector `x[0]` (`D` `i8` elements) for `(header_hash, nonce)`.
pub fn input_vector(params: &Params, header_hash: &[u8; 32], nonce: u64) -> Vec<i8> {
    let mut h = Hasher::new();
    h.update(DOMAIN_INPUT);
    h.update(header_hash);
    h.update(&nonce.to_le_bytes());

    let mut x0 = vec![0i8; params.d];
    let bytes: &mut [u8] =
        unsafe { std::slice::from_raw_parts_mut(x0.as_mut_ptr() as *mut u8, x0.len()) };
    h.finalize_xof().fill(bytes);
    x0
}

/// Nonlinear exact-bit activation from `i32` dot-product accumulator to `i8`.
#[inline(always)]
pub fn activate_i32_to_i8(params: &Params, acc: i32) -> i8 {
    let q: i32 = (acc.wrapping_add(params.act_round) >> params.act_shift).clamp(-127, 127);
    let u: u32 = (acc as u32).wrapping_mul(MIX_CONST);
    let mix: u8 = ((u ^ (u >> 16)) & 0xFF) as u8;
    (((q as i8) as u8) ^ mix) as i8
}

/// Final `BLAKE3("TensorCash-v1.2-Final" || header_hash || le64(nonce) || x_final_bytes)`.
#[inline]
pub fn final_pow_hash(header_hash: &[u8; 32], nonce: u64, x_final: &[i8]) -> [u8; 32] {
    let mut h = Hasher::new();
    h.update(DOMAIN_FINAL);
    h.update(header_hash);
    h.update(&nonce.to_le_bytes());
    h.update(i8_as_u8(x_final));
    *h.finalize().as_bytes()
}

/// Little-endian 256-bit unsigned comparison: returns `true` iff `le_u256(pow_hash) <= le_u256(target)`.
#[inline]
pub fn meets_target(pow_hash: &[u8; 32], target: &[u8; 32]) -> bool {
    let mut i = 32;
    while i > 0 {
        i -= 1;
        if pow_hash[i] != target[i] {
            return pow_hash[i] < target[i];
        }
    }
    true
}

/// SIMD-friendly `i8 × i8 -> i32` dot product over two equal-length slices.
#[inline(always)]
pub fn dot_i8(x: &[i8], w_row: &[i8]) -> i32 {
    debug_assert_eq!(x.len(), w_row.len());
    let mut acc = 0i32;

    let mut x_chunks = x.chunks_exact(64);
    let mut w_chunks = w_row.chunks_exact(64);
    for (xc, wc) in x_chunks.by_ref().zip(w_chunks.by_ref()) {
        let mut s = 0i32;
        for i in 0..64 {
            s += (xc[i] as i32) * (wc[i] as i32);
        }
        acc += s;
    }

    for (&xv, &wv) in x_chunks.remainder().iter().zip(w_chunks.remainder().iter()) {
        acc += (xv as i32) * (wv as i32);
    }
    acc
}

/// Dual dot product sharing a single memory pass over `w_row` (for `[x_anchor, x_nonce]`).
#[inline(always)]
pub fn dot_i8_pair(xa: &[i8], xb: &[i8], w_row: &[i8]) -> (i32, i32) {
    debug_assert_eq!(xa.len(), w_row.len());
    debug_assert_eq!(xb.len(), w_row.len());
    let mut acc_a = 0i32;
    let mut acc_b = 0i32;

    let mut xa_c = xa.chunks_exact(64);
    let mut xb_c = xb.chunks_exact(64);
    let mut w_c = w_row.chunks_exact(64);
    for ((ac, bc), wc) in xa_c.by_ref().zip(xb_c.by_ref()).zip(w_c.by_ref()) {
        let mut sa = 0i32;
        let mut sb = 0i32;
        for i in 0..64 {
            let wv = wc[i] as i32;
            sa += (ac[i] as i32) * wv;
            sb += (bc[i] as i32) * wv;
        }
        acc_a += sa;
        acc_b += sb;
    }

    for ((&av, &bv), &wv) in xa_c
        .remainder()
        .iter()
        .zip(xb_c.remainder().iter())
        .zip(w_c.remainder().iter())
    {
        let wi = wv as i32;
        acc_a += (av as i32) * wi;
        acc_b += (bv as i32) * wi;
    }
    (acc_a, acc_b)
}

#[inline]
fn layer_forward(params: &Params, x_in: &[i8], weight: &[i8], x_out: &mut [i8]) {
    let d = params.d;
    debug_assert_eq!(x_in.len(), d);
    debug_assert_eq!(x_out.len(), d);
    debug_assert_eq!(weight.len(), d * d);

    for (j, out_slot) in x_out.iter_mut().enumerate() {
        let w_row = &weight[j * d..(j + 1) * d];
        let acc = dot_i8(x_in, w_row);
        *out_slot = activate_i32_to_i8(params, acc);
    }
}

#[inline]
fn layer_forward_pair(
    params: &Params,
    xa_in: &[i8],
    xb_in: &[i8],
    weight: &[i8],
    xa_out: &mut [i8],
    xb_out: &mut [i8],
) {
    let d = params.d;
    debug_assert_eq!(xa_in.len(), d);
    debug_assert_eq!(xb_in.len(), d);
    debug_assert_eq!(xa_out.len(), d);
    debug_assert_eq!(xb_out.len(), d);
    debug_assert_eq!(weight.len(), d * d);

    for j in 0..d {
        let w_row = &weight[j * d..(j + 1) * d];
        let (acc_a, acc_b) = dot_i8_pair(xa_in, xb_in, w_row);
        xa_out[j] = activate_i32_to_i8(params, acc_a);
        xb_out[j] = activate_i32_to_i8(params, acc_b);
    }
}

/// 64 MiB (`MAINNET`) or 16 KiB (`TINY`) Light Cache for DAG row expansion and light verification.
pub struct LightCache {
    params: Params,
    epoch: u64,
    seed: [u8; 32],
    /// Stored as little-endian `u32` words: `light_cache_rows * (d / 4)` entries.
    rows_u32: Vec<u32>,
}

impl LightCache {
    /// Generate the Light Cache in parallel across available CPU threads.
    pub fn generate(params: Params, epoch: u64) -> Self {
        debug_assert!(params.light_cache_rows.is_power_of_two());
        debug_assert_eq!(params.d % 4, 0);
        let seed = epoch_seed(epoch);
        let n_rows = params.light_cache_rows as usize;
        let w_words = params.row_words();
        let mut rows_u32 = vec![0u32; n_rows * w_words];

        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(n_rows)
            .max(1);

        let rows_per_thread = (n_rows + threads - 1) / threads;
        let chunk_words = rows_per_thread * w_words;

        std::thread::scope(|scope| {
            for (t, chunk) in rows_u32.chunks_mut(chunk_words).enumerate() {
                let start_row = (t * rows_per_thread) as u32;
                let d = params.d;
                scope.spawn(move || {
                    let mut raw = vec![0u8; d];
                    for (local_r, dst_row) in chunk.chunks_mut(w_words).enumerate() {
                        let c = start_row + local_r as u32;
                        let mut h = Hasher::new();
                        h.update(DOMAIN_LC_ROW);
                        h.update(&seed);
                        h.update(&c.to_le_bytes());
                        h.finalize_xof().fill(&mut raw);
                        for w in 0..w_words {
                            dst_row[w] = u32::from_le_bytes([
                                raw[4 * w],
                                raw[4 * w + 1],
                                raw[4 * w + 2],
                                raw[4 * w + 3],
                            ]);
                        }
                    }
                });
            }
        });

        Self {
            params,
            epoch,
            seed,
            rows_u32,
        }
    }

    #[inline]
    pub fn params(&self) -> &Params {
        &self.params
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    #[inline]
    pub fn epoch_seed(&self) -> &[u8; 32] {
        &self.seed
    }

    /// Expand a single matrix `W[idx]` (`D * D` bytes) into `out` using `K_MIX` dependent lookups per row.
    pub fn expand_matrix_into(&self, idx: u32, out: &mut [i8]) {
        let d = self.params.d;
        let w_words = self.params.row_words();
        let w_mask = w_words - 1;
        let lc_mask = (self.params.light_cache_rows - 1) as usize;
        let k_mix = self.params.k_mix;
        debug_assert_eq!(out.len(), d * d);

        let mut seed_raw = vec![0u8; d];
        let mut acc = vec![0u32; w_words];
        let lc = &self.rows_u32;

        for j in 0..d {
            let mut h = Hasher::new();
            h.update(DOMAIN_ROW_SEED);
            h.update(&self.seed);
            h.update(&idx.to_le_bytes());
            h.update(&(j as u32).to_le_bytes());
            h.finalize_xof().fill(&mut seed_raw);

            for w in 0..w_words {
                acc[w] = u32::from_le_bytes([
                    seed_raw[4 * w],
                    seed_raw[4 * w + 1],
                    seed_raw[4 * w + 2],
                    seed_raw[4 * w + 3],
                ]);
            }

            for step in 0..k_mix {
                let sel_word = (step as usize) & w_mask;
                let lc_idx = (acc[sel_word] ^ step.wrapping_mul(MIX_CONST)) as usize & lc_mask;
                let lc_row = &lc[lc_idx * w_words..(lc_idx + 1) * w_words];
                for w in 0..w_words {
                    acc[w] = acc[w].wrapping_mul(FNV_PRIME) ^ lc_row[w];
                }
            }

            let dst = &mut out[j * d..(j + 1) * d];
            for w in 0..w_words {
                let b = acc[w].to_le_bytes();
                dst[4 * w] = b[0] as i8;
                dst[4 * w + 1] = b[1] as i8;
                dst[4 * w + 2] = b[2] as i8;
                dst[4 * w + 3] = b[3] as i8;
            }
        }
    }

    /// Light-client evaluation (holds only the `64 MiB` Light Cache, expands only `R` matrices on demand).
    pub fn eval_trace(&self, height: u64, header_hash: &[u8; 32], nonce: u64) -> EvalTrace {
        let epoch = self.params.epoch_from_height(height);
        assert_eq!(
            epoch, self.epoch,
            "LightCache epoch mismatch: cache={}, height_epoch={}",
            self.epoch, epoch
        );

        let batch_id = self.params.batch_id(nonce);
        let anchor_nonce = self.params.anchor_nonce(nonce);
        let same_as_anchor = nonce == anchor_nonce;

        let x0 = input_vector(&self.params, header_hash, nonce);
        let mut xa_cur = if same_as_anchor {
            x0.clone()
        } else {
            input_vector(&self.params, header_hash, anchor_nonce)
        };
        let mut xn_cur = x0.clone();
        let mut xa_nxt = vec![0i8; self.params.d];
        let mut xn_nxt = vec![0i8; self.params.d];
        let mut mat = vec![0i8; self.params.matrix_elems()];

        let mut selected_indices = Vec::with_capacity(self.params.r);
        selected_indices.push(select_idx0(&self.params, header_hash, batch_id));

        for r in 0..self.params.r {
            let idx = selected_indices[r];
            self.expand_matrix_into(idx, &mut mat);
            if same_as_anchor {
                layer_forward(&self.params, &xa_cur, &mat, &mut xa_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
            } else {
                layer_forward_pair(&self.params, &xa_cur, &xn_cur, &mat, &mut xa_nxt, &mut xn_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
                std::mem::swap(&mut xn_cur, &mut xn_nxt);
            }
            if r + 1 < self.params.r {
                let next_idx = select_next_idx(
                    &self.params,
                    header_hash,
                    batch_id,
                    (r + 1) as u32,
                    &xa_cur,
                    &selected_indices,
                );
                selected_indices.push(next_idx);
            }
        }

        let xr = if same_as_anchor { xa_cur } else { xn_cur };
        let pow_hash = final_pow_hash(header_hash, nonce, &xr);
        EvalTrace {
            epoch,
            epoch_seed: self.seed,
            batch_id,
            selected_indices,
            x0,
            xr,
            pow_hash,
        }
    }

    #[inline]
    pub fn eval(&self, height: u64, header_hash: &[u8; 32], nonce: u64) -> [u8; 32] {
        self.eval_trace(height, header_hash, nonce).pow_hash
    }
}

/// Full in-memory Epoch Dataset (`2 GiB` for `MAINNET`) for `~1 ms` full-node verification.
pub struct EpochDataset {
    params: Params,
    epoch: u64,
    seed: [u8; 32],
    data: Vec<i8>,
}

impl EpochDataset {
    /// Build the full Epoch Dataset in parallel from an existing `LightCache`.
    pub fn from_light_cache(cache: &LightCache) -> Self {
        let params = cache.params;
        let n_mats = params.epoch_matrices as usize;
        let mat_elems = params.matrix_elems();
        let mut data = vec![0i8; n_mats * mat_elems];

        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(n_mats)
            .max(1);

        let mats_per_thread = (n_mats + threads - 1) / threads;
        let chunk_elems = mats_per_thread * mat_elems;

        std::thread::scope(|scope| {
            for (t, chunk) in data.chunks_mut(chunk_elems).enumerate() {
                let start_idx = (t * mats_per_thread) as u32;
                scope.spawn(move || {
                    for (local_i, mat_slice) in chunk.chunks_mut(mat_elems).enumerate() {
                        cache.expand_matrix_into(start_idx + local_i as u32, mat_slice);
                    }
                });
            }
        });

        Self {
            params,
            epoch: cache.epoch,
            seed: cache.seed,
            data,
        }
    }

    /// Generate the Light Cache and expand the entire Epoch Dataset in parallel.
    pub fn generate(params: Params, epoch: u64) -> Self {
        let cache = LightCache::generate(params, epoch);
        Self::from_light_cache(&cache)
    }

    #[inline]
    pub fn params(&self) -> &Params {
        &self.params
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    #[inline]
    pub fn epoch_seed(&self) -> &[u8; 32] {
        &self.seed
    }

    #[inline]
    pub fn matrix(&self, idx: u32) -> &[i8] {
        let mat_elems = self.params.matrix_elems();
        let start = (idx as usize) * mat_elems;
        &self.data[start..start + mat_elems]
    }

    /// Evaluate TensorHash v1.2 using the cached Epoch Dataset (fast full-node path).
    pub fn eval_trace(&self, height: u64, header_hash: &[u8; 32], nonce: u64) -> EvalTrace {
        let epoch = self.params.epoch_from_height(height);
        assert_eq!(
            epoch, self.epoch,
            "EpochDataset epoch mismatch: dataset={}, height_epoch={}",
            self.epoch, epoch
        );

        let batch_id = self.params.batch_id(nonce);
        let anchor_nonce = self.params.anchor_nonce(nonce);
        let same_as_anchor = nonce == anchor_nonce;

        let x0 = input_vector(&self.params, header_hash, nonce);
        let mut xa_cur = if same_as_anchor {
            x0.clone()
        } else {
            input_vector(&self.params, header_hash, anchor_nonce)
        };
        let mut xn_cur = x0.clone();
        let mut xa_nxt = vec![0i8; self.params.d];
        let mut xn_nxt = vec![0i8; self.params.d];

        let mut selected_indices = Vec::with_capacity(self.params.r);
        selected_indices.push(select_idx0(&self.params, header_hash, batch_id));

        for r in 0..self.params.r {
            let w = self.matrix(selected_indices[r]);
            if same_as_anchor {
                layer_forward(&self.params, &xa_cur, w, &mut xa_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
            } else {
                layer_forward_pair(&self.params, &xa_cur, &xn_cur, w, &mut xa_nxt, &mut xn_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
                std::mem::swap(&mut xn_cur, &mut xn_nxt);
            }
            if r + 1 < self.params.r {
                let next_idx = select_next_idx(
                    &self.params,
                    header_hash,
                    batch_id,
                    (r + 1) as u32,
                    &xa_cur,
                    &selected_indices,
                );
                selected_indices.push(next_idx);
            }
        }

        let xr = if same_as_anchor { xa_cur } else { xn_cur };
        let pow_hash = final_pow_hash(header_hash, nonce, &xr);
        EvalTrace {
            epoch,
            epoch_seed: self.seed,
            batch_id,
            selected_indices,
            x0,
            xr,
            pow_hash,
        }
    }

    /// Fast cached evaluation returning only the 32-byte `pow_hash`.
    pub fn eval_cached(&self, height: u64, header_hash: &[u8; 32], nonce: u64) -> [u8; 32] {
        let epoch = self.params.epoch_from_height(height);
        assert_eq!(
            epoch, self.epoch,
            "EpochDataset epoch mismatch: dataset={}, height_epoch={}",
            self.epoch, epoch
        );

        let batch_id = self.params.batch_id(nonce);
        let anchor_nonce = self.params.anchor_nonce(nonce);
        let same_as_anchor = nonce == anchor_nonce;

        let mut xa_cur = input_vector(&self.params, header_hash, anchor_nonce);
        let mut xn_cur = if same_as_anchor {
            Vec::new()
        } else {
            input_vector(&self.params, header_hash, nonce)
        };
        let mut xa_nxt = vec![0i8; self.params.d];
        let mut xn_nxt = if same_as_anchor {
            Vec::new()
        } else {
            vec![0i8; self.params.d]
        };

        let mut selected = [0u32; 16];
        selected[0] = select_idx0(&self.params, header_hash, batch_id);

        for r in 0..self.params.r {
            let w = self.matrix(selected[r]);
            if same_as_anchor {
                layer_forward(&self.params, &xa_cur, w, &mut xa_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
            } else {
                layer_forward_pair(&self.params, &xa_cur, &xn_cur, w, &mut xa_nxt, &mut xn_nxt);
                std::mem::swap(&mut xa_cur, &mut xa_nxt);
                std::mem::swap(&mut xn_cur, &mut xn_nxt);
            }
            if r + 1 < self.params.r {
                selected[r + 1] = select_next_idx(
                    &self.params,
                    header_hash,
                    batch_id,
                    (r + 1) as u32,
                    &xa_cur,
                    &selected[..=r],
                );
            }
        }

        let xr = if same_as_anchor { &xa_cur } else { &xn_cur };
        final_pow_hash(header_hash, nonce, xr)
    }

    /// Verify a block header against `target` using the cached Epoch Dataset.
    pub fn verify_header(
        &self,
        height: u64,
        header_hash: &[u8; 32],
        nonce: u64,
        target: &[u8; 32],
    ) -> bool {
        let pow_hash = self.eval_cached(height, header_hash, nonce);
        meets_target(&pow_hash, target)
    }
}

/// Stateless evaluation (builds LightCache on the fly and expands only the `R` selected matrices).
pub fn eval_stateless_trace(
    params: &Params,
    height: u64,
    header_hash: &[u8; 32],
    nonce: u64,
) -> EvalTrace {
    let epoch = params.epoch_from_height(height);
    let cache = LightCache::generate(*params, epoch);
    cache.eval_trace(height, header_hash, nonce)
}

/// Stateless evaluation returning only the 32-byte `pow_hash`.
pub fn eval_stateless(
    params: &Params,
    height: u64,
    header_hash: &[u8; 32],
    nonce: u64,
) -> [u8; 32] {
    eval_stateless_trace(params, height, header_hash, nonce).pow_hash
}
