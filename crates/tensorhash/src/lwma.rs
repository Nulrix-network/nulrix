//! Consensus-grade integer-only **LWMA-1** (Zawy) Difficulty Adjustment Algorithm.
//!
//! Uses strictly deterministic `u128` arithmetic (zero floating point) so every
//! full node computes bit-identical next targets across all CPU architectures.
//!
//! Parameters for TensorCash v1:
//! - Target block spacing `T = 15` seconds
//! - Averaging window `N = 60` blocks (~15 minutes)
//! - Solvetime clamp: `[1, 6 * T]` = `[1, 90]` seconds
//! - Max future timestamp drift: `60` seconds (enforced in header validation)

/// Target block spacing in seconds.
pub const TARGET_SPACING_SECS: i64 = 15;
/// LWMA averaging window in blocks.
pub const LWMA_WINDOW: usize = 60;
/// Maximum allowed future timestamp drift in seconds.
pub const MAX_FUTURE_DRIFT_SECS: i64 = 60;
/// Maximum clamped solvetime (`6 * T = 90` seconds).
pub const MAX_SOLVETIME_SECS: i64 = 6 * TARGET_SPACING_SECS;

/// Minimal block header sample needed by LWMA-1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DifficultySample {
    /// Block timestamp in Unix seconds.
    pub timestamp: i64,
    /// Work-proportional scalar difficulty (`difficulty >= 1`).
    /// For 256-bit targets, `difficulty = floor(MAX_TARGET / target)`.
    pub difficulty: u128,
}

/// Compute the next block difficulty using integer Zawy LWMA-1.
///
/// `window` MUST contain `N + 1` consecutive blocks in ascending height order
/// (`window[0]` is height `h - N`, ..., `window[N]` is height `h`).
/// If fewer than `LWMA_WINDOW + 1` blocks exist (early genesis ramp), returns
/// the last block's difficulty unchanged.
pub fn next_difficulty_lwma1(window: &[DifficultySample]) -> u128 {
    next_difficulty_lwma1_with_params(window, LWMA_WINDOW, TARGET_SPACING_SECS)
}

/// Parameterized integer LWMA-1 for unit testing and simulation.
pub fn next_difficulty_lwma1_with_params(
    window: &[DifficultySample],
    n: usize,
    target_spacing: i64,
) -> u128 {
    assert!(n >= 2, "LWMA window must be >= 2");
    assert!(target_spacing >= 1, "target_spacing must be >= 1");

    if window.len() < n + 1 {
        return window.last().map(|s| s.difficulty.max(1)).unwrap_or(1);
    }

    let slice = &window[window.len() - (n + 1)..];
    let max_st = 6 * target_spacing;
    let n_u128 = n as u128;
    let t_u128 = target_spacing as u128;

    let mut weighted_solvetimes: u128 = 0;
    let mut sum_difficulty: u128 = 0;

    for i in 1..=n {
        let raw_dt = slice[i].timestamp.saturating_sub(slice[i - 1].timestamp);
        let st = raw_dt.clamp(1, max_st) as u128;
        weighted_solvetimes = weighted_solvetimes.saturating_add((i as u128) * st);
        sum_difficulty = sum_difficulty.saturating_add(slice[i].difficulty.max(1));
    }

    // Weight constant: K = N * (N + 1) * T / 2
    let k: u128 = n_u128 * (n_u128 + 1) * t_u128 / 2;
    // Safety floor to prevent division overflow or extreme upward spike on pathological timestamps
    let min_l: u128 = (k / 10).max(1);
    let l = weighted_solvetimes.max(min_l);

    // next_D = floor((sum_D * (N + 1) * T) / (2 * L))
    // Equivalently: avg_D * K / L, avoiding premature division loss:
    // Use checked multiplication; fall back to dividing sum_D by N first if near u128::MAX.
    let numer_factor = (n_u128 + 1) * t_u128;
    let denom = 2u128.saturating_mul(l);

    let next_d = match sum_difficulty.checked_mul(numer_factor) {
        Some(num) => num / denom,
        None => (sum_difficulty / n_u128).saturating_mul(k) / l,
    };

    next_d.max(1)
}

/// Convert a 128-bit scalar difficulty into a little-endian 256-bit `target`
/// relative to `max_target` (represented as a `u128` shifted into the top 128 bits,
/// or full 256-bit division by `difficulty`).
///
/// Convention: `target = floor((2^256 - 1) / difficulty)` in little-endian byte order.
pub fn difficulty_to_target_le(difficulty: u128) -> [u8; 32] {
    let d = difficulty.max(1);
    if d == 1 {
        return [0xFFu8; 32];
    }

    // Long division of (2^256 - 1) by u128 `d` in base 2^64 (4 limbs, big-endian loop)
    // Dividend = [0xFFFF_FFFF_FFFF_FFFF; 4]
    let mut quot = [0u64; 4];
    let mut rem: u128 = 0;
    for limb_idx in (0..4).rev() {
        // Bring down 64 bits: (rem << 64) | 0xFFFF_FFFF_FFFF_FFFF
        // Since rem < d and d can be up to u128::MAX, perform bit-by-bit for 64 bits
        // so it never overflows u128 regardless of `d`.
        let mut q_limb: u64 = 0;
        for bit in (0..64).rev() {
            // Double `rem` and shift in 1 bit from dividend (all 1s)
            let (r2, carry) = rem.overflowing_shl(1);
            let r_in = r2 | 1u128;
            if carry || r_in >= d {
                rem = r_in.wrapping_sub(d);
                q_limb |= 1u64 << bit;
            } else {
                rem = r_in;
            }
        }
        quot[limb_idx] = q_limb;
    }

    let mut out = [0u8; 32];
    for i in 0..4 {
        out[i * 8..(i + 1) * 8].copy_from_slice(&quot[i].to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lwma1_constant_spacing_preserves_difficulty() {
        let base_d = 1_000_000u128;
        let window: Vec<DifficultySample> = (0..=LWMA_WINDOW)
            .map(|i| DifficultySample {
                timestamp: (i as i64) * TARGET_SPACING_SECS,
                difficulty: base_d,
            })
            .collect();
        let next = next_difficulty_lwma1(&window);
        assert_eq!(next, base_d);
    }

    #[test]
    fn lwma1_fast_blocks_raise_difficulty_and_slow_blocks_lower() {
        let base_d = 1_000_000u128;
        let fast: Vec<DifficultySample> = (0..=LWMA_WINDOW)
            .map(|i| DifficultySample {
                timestamp: (i as i64) * 5, // 3x too fast
                difficulty: base_d,
            })
            .collect();
        assert_eq!(next_difficulty_lwma1(&fast), base_d * 3);

        let slow: Vec<DifficultySample> = (0..=LWMA_WINDOW)
            .map(|i| DifficultySample {
                timestamp: (i as i64) * 45, // 3x too slow
                difficulty: base_d,
            })
            .collect();
        assert_eq!(next_difficulty_lwma1(&slow), base_d / 3);
    }

    #[test]
    fn lwma1_clamps_negative_and_huge_timestamps() {
        let base_d = 1_000_000u128;
        // Negative timestamps clamp to 1s -> capped by min_l = k/10 -> at most 10x jump
        let neg: Vec<DifficultySample> = (0..=LWMA_WINDOW)
            .map(|i| DifficultySample {
                timestamp: 100_000 - (i as i64) * 10,
                difficulty: base_d,
            })
            .collect();
        let next_neg = next_difficulty_lwma1(&neg);
        assert!(next_neg <= base_d * 10 && next_neg > base_d * 5);

        // Huge gaps clamp to 6*T = 90s -> difficulty drops by exactly 6x
        let huge: Vec<DifficultySample> = (0..=LWMA_WINDOW)
            .map(|i| DifficultySample {
                timestamp: (i as i64) * 10_000,
                difficulty: base_d,
            })
            .collect();
        assert_eq!(next_difficulty_lwma1(&huge), base_d / 6);
    }

    #[test]
    fn difficulty_to_target_exact_powers_of_two() {
        assert_eq!(difficulty_to_target_le(1), [0xFFu8; 32]);

        let t256 = difficulty_to_target_le(256);
        assert_eq!(t256[31], 0x00);
        assert_eq!(t256[30], 0xFF);
        assert_eq!(t256[0], 0xFF);

        let t65536 = difficulty_to_target_le(65536);
        assert_eq!(t65536[31], 0x00);
        assert_eq!(t65536[30], 0x00);
        assert_eq!(t65536[29], 0xFF);
    }
}
