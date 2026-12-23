//! Consensus-grade integer-only **ASERT** (`aserti3-2d` cubic fixed-point) Difficulty Adjustment Algorithm.
//!
//! Zero floating-point arithmetic (`u128` / `i128` only), bit-exact across all CPU architectures
//! and identical to the reference Python simulator in `scripts/m0_3_consensus_sim.py`.
//!
//! Formula relative to a fixed anchor block `(anchor_height, anchor_timestamp, anchor_difficulty)`:
//! ```text
//! next_difficulty = anchor_difficulty * 2 ^ ((T * (prev_height - anchor_height) - (prev_timestamp - anchor_timestamp)) / halflife)
//! ```
//! Properties:
//! - Strictly stateless exponential control (immune to moving-window farm-switching oscillations).
//! - Timestamp manipulation (`+60s` warp) causes only a small bounded constant offset (`2^(-60/tau)`),
//!   never compounding across blocks.
//! - Smooth exponential recovery from extreme `10x`–`100x` hashrate spikes and `99%` stalls.

/// Default ASERT half-life in seconds (`1800s` = 30 minutes).
/// Evaluated against `900s` and `3600s` in Milestone M0.3.
pub const DEFAULT_ASERT_HALFLIFE_SECS: i64 = 1800;

/// Maximum representable scalar difficulty (leaves >20 bits headroom for fixed-point multiply).
pub const MAX_ASERT_DIFFICULTY: u128 = u128::MAX >> 20;

/// Fixed anchor block state for ASERT difficulty calculation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsertAnchor {
    pub height: u64,
    pub timestamp: i64,
    pub difficulty: u128,
}

/// Deterministic integer `aserti3-2d` next difficulty for block `prev_height + 1`.
///
/// Uses Euclidean floor division for negative exponents and Mark Lundeberg's monotonic
/// 16-bit fixed-point cubic polynomial approximation of `2^f` (`f in [0, 1)`), max error `< 0.013%`.
pub fn next_difficulty_asert(
    anchor: AsertAnchor,
    prev_height: u64,
    prev_timestamp: i64,
    target_spacing_secs: i64,
    halflife_secs: i64,
) -> u128 {
    assert!(target_spacing_secs >= 1, "target_spacing_secs must be >= 1");
    assert!(halflife_secs >= 1, "halflife_secs must be >= 1");

    let anchor_diff = anchor.difficulty.clamp(1, MAX_ASERT_DIFFICULTY);
    let height_diff: i128 = (prev_height as i128) - (anchor.height as i128);
    let time_diff: i128 = (prev_timestamp as i128) - (anchor.timestamp as i128);

    // Positive exponent => blocks arrived faster than target => difficulty increases.
    // Negative exponent => blocks arrived slower than target => difficulty decreases.
    let exp_num: i128 = (target_spacing_secs as i128) * height_diff - time_diff;

    // 16-bit fixed-point exponent using Euclidean floor division (identical to Python `//`).
    let exponent_fixed: i128 = (exp_num << 16).div_euclid(halflife_secs as i128);
    let shifts: i128 = exponent_fixed >> 16;
    let frac: u128 = (exponent_fixed - (shifts << 16)) as u128; // strictly in [0, 65535]

    // Monotonic cubic polynomial for 2^(frac / 65536) * 65536:
    let poly: u128 = (195_766_423_245_049u128 * frac
        + 971_821_376u128 * frac * frac
        + 5_127u128 * frac * frac * frac
        + (1u128 << 47))
        >> 48;
    let factor: u128 = 65_536u128 + poly; // in [65536, 131072]

    let prod: u128 = anchor_diff * factor; // cannot overflow since anchor_diff <= MAX_ASERT_DIFFICULTY
    let net_shift: i128 = shifts - 16;

    if net_shift < 0 {
        let rshift = (-net_shift) as u128;
        if rshift >= 128 {
            1
        } else {
            (prod >> (rshift as u32)).max(1)
        }
    } else {
        let lshift = net_shift as u128;
        if lshift >= 128 {
            MAX_ASERT_DIFFICULTY
        } else {
            let ls = lshift as u32;
            if prod.leading_zeros() < ls {
                MAX_ASERT_DIFFICULTY
            } else {
                (prod << ls).min(MAX_ASERT_DIFFICULTY)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asert_ideal_spacing_preserves_difficulty_exactly() {
        let anchor = AsertAnchor {
            height: 100,
            timestamp: 1_700_000_000,
            difficulty: 1_000_000,
        };
        for step in [0u64, 1, 10, 1000, 100_000] {
            let d = next_difficulty_asert(
                anchor,
                anchor.height + step,
                anchor.timestamp + (step as i64) * 15,
                15,
                1800,
            );
            assert_eq!(d, anchor.difficulty, "drift at step={step}");
        }
    }

    #[test]
    fn asert_exact_halflife_doubling_and_halving() {
        let anchor = AsertAnchor {
            height: 0,
            timestamp: 10_000,
            difficulty: 1_000_000,
        };
        // 120 blocks at 15s = 1800s ideal; if mined in 0s -> +1 halflife -> 2x difficulty
        let d_double = next_difficulty_asert(anchor, 120, 10_000, 15, 1800);
        assert_eq!(d_double, 2_000_000);

        // 0 blocks mined after 1800s stall -> -1 halflife -> 0.5x difficulty
        let d_half = next_difficulty_asert(anchor, 0, 11_800, 15, 1800);
        assert_eq!(d_half, 500_000);

        // Half of a halflife (+900s ahead) -> sqrt(2) * 1_000_000 ≈ 1_414_213
        let d_sqrt2 = next_difficulty_asert(anchor, 60, 10_000, 15, 1800);
        assert!((d_sqrt2 as i128 - 1_414_213).abs() <= 200, "got {d_sqrt2}");
    }

    #[test]
    fn asert_monotonic_and_overflow_safe() {
        let anchor = AsertAnchor {
            height: 0,
            timestamp: 0,
            difficulty: 10_000_000,
        };
        let mut prev = next_difficulty_asert(anchor, 10, 500, 15, 1800);
        // Decreasing elapsed time (faster blocks) must monotonically increase difficulty
        for t in (0..500).rev() {
            let cur = next_difficulty_asert(anchor, 10, t, 15, 1800);
            assert!(cur >= prev, "non-monotonic at t={t}: {cur} < {prev}");
            prev = cur;
        }
        // Extreme stall & extreme burst never panic
        assert_eq!(next_difficulty_asert(anchor, 0, 10_000_000, 15, 1800), 1);
        assert_eq!(
            next_difficulty_asert(anchor, 10_000_000, 0, 15, 1800),
            MAX_ASERT_DIFFICULTY
        );
    }
}
