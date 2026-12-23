//! Consensus-grade integer-only **Fair Launch Emission & Stepped Dev Fund Schedule**.
//!
//! All values are denominated in atomic units (`1 TNC = 100_000_000` units, "tatoshi").
//! Zero floating-point arithmetic is used in consensus reward calculation.
//!
//! Schedule parameters (`T = 15s`):
//! - Premine: `0`
//! - Block time: `15` seconds (`5,760` blocks/day, `2,102,400` blocks/year)
//! - 14-day linear slow-start (`blocks 1..=80,640`): ramps linearly from `10%` to `100%`
//! - Base reward: `10.0 TNC`, halving every `3` years (`6,307,200` blocks) down to
//!   a permanent tail emission floor of `0.5 TNC` (`50_000_000` atomic units)
//! - Transparent Stepped Protocol Dev Fund (hard-coded sunset at first halving):
//!   - Year 1 (`blocks 1 ..= 2,102,400`): **`7.50%`** (`750` bps = `3 / 40`)
//!   - Year 2 (`blocks 2,102,401 ..= 4,204,800`): **`6.25%`** (`625` bps = `1 / 16`)
//!   - Year 3 (`blocks 4,204,801 ..= 6,307,200`): **`5.00%`** (`500` bps = `1 / 20`)
//!   - Year 4+ (`height >= 6,307,201`): **`0.00%`** permanently in consensus.

/// Atomic units per 1 TNC (`10^8`).
pub const COIN: u64 = 100_000_000;
/// Blocks per day at 15-second spacing.
pub const BLOCKS_PER_DAY: u64 = 5_760;
/// Blocks per 365-day year at 15-second spacing.
pub const BLOCKS_PER_YEAR: u64 = 2_102_400;
/// 14-day linear slow-start window.
pub const SLOW_START_BLOCKS: u64 = 14 * BLOCKS_PER_DAY; // 80,640
/// 3-year halving interval.
pub const HALVING_INTERVAL: u64 = 3 * BLOCKS_PER_YEAR; // 6,307,200
/// End height of Year 1 Dev Fund tier (`7.50%`).
pub const DEV_FUND_YEAR1_END_HEIGHT: u64 = BLOCKS_PER_YEAR; // 2,102,400
/// End height of Year 2 Dev Fund tier (`6.25%`).
pub const DEV_FUND_YEAR2_END_HEIGHT: u64 = 2 * BLOCKS_PER_YEAR; // 4,204,800
/// Last block height eligible for the Protocol Dev Fund (end of Year 3 / first halving).
pub const DEV_FUND_END_HEIGHT: u64 = 3 * BLOCKS_PER_YEAR; // 6,307,200
/// Protocol Dev Fund rates in basis points (`10_000` bps = `100%`).
pub const DEV_FUND_YEAR1_BPS: u64 = 750; // 7.50%
pub const DEV_FUND_YEAR2_BPS: u64 = 625; // 6.25%
pub const DEV_FUND_YEAR3_BPS: u64 = 500; // 5.00%
/// Initial full block subsidy (`10.0 TNC`).
pub const INITIAL_SUBSIDY: u64 = 10 * COIN;
/// Perpetual tail emission floor (`0.5 TNC`).
pub const TAIL_SUBSIDY: u64 = COIN / 2;

/// Split of a block's coinbase subsidy between miner and protocol dev fund.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubsidySplit {
    pub total: u64,
    pub miner: u64,
    pub dev_fund: u64,
}

/// Protocol Dev Fund share in basis points (`10_000` = 100%) at block `height`.
pub const fn dev_fund_bps(height: u64) -> u64 {
    if height == 0 || height > DEV_FUND_END_HEIGHT {
        0
    } else if height <= DEV_FUND_YEAR1_END_HEIGHT {
        DEV_FUND_YEAR1_BPS
    } else if height <= DEV_FUND_YEAR2_END_HEIGHT {
        DEV_FUND_YEAR2_BPS
    } else {
        DEV_FUND_YEAR3_BPS
    }
}

/// Exact integer block subsidy (in atomic units) at `height`.
/// Genesis block (`height == 0`) mints `0` coins (0% premine).
pub const fn block_subsidy(height: u64) -> u64 {
    if height == 0 {
        return 0;
    }

    let era = (height - 1) / HALVING_INTERVAL;
    let base = if era >= 64 {
        TAIL_SUBSIDY
    } else {
        let shifted = INITIAL_SUBSIDY >> era;
        if shifted < TAIL_SUBSIDY {
            TAIL_SUBSIDY
        } else {
            shifted
        }
    };

    if height <= SLOW_START_BLOCKS {
        // Linear ramp from 10% (height=1) to 100% (height=SLOW_START_BLOCKS):
        // subsidy = base * (10 + 90 * (h - 1) / (SLOW_START_BLOCKS - 1)) / 100
        // Computed in u128 to prevent any intermediate overflow or rounding drift.
        let h_off = (height - 1) as u128;
        let span = (SLOW_START_BLOCKS - 1) as u128;
        let num = (base as u128) * (10u128 * span + 90u128 * h_off);
        let den = 100u128 * span;
        (num / den) as u64
    } else {
        base
    }
}

/// Exact integer split of block subsidy at `height` (`miner + dev_fund == total`).
pub const fn subsidy_split(height: u64) -> SubsidySplit {
    let total = block_subsidy(height);
    let bps = dev_fund_bps(height);
    let dev_fund = if bps > 0 {
        ((total as u128) * (bps as u128) / 10_000u128) as u64
    } else {
        0
    };
    SubsidySplit {
        total,
        miner: total - dev_fund,
        dev_fund,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genesis_has_zero_premine() {
        let s0 = subsidy_split(0);
        assert_eq!(s0.total, 0);
        assert_eq!(s0.miner, 0);
        assert_eq!(s0.dev_fund, 0);
        assert_eq!(dev_fund_bps(0), 0);
    }

    #[test]
    fn slow_start_boundaries_and_monotonicity() {
        assert_eq!(block_subsidy(1), COIN); // 10% of 10 TNC = 1.0 TNC
        assert_eq!(block_subsidy(SLOW_START_BLOCKS), INITIAL_SUBSIDY); // 10.0 TNC
        assert_eq!(block_subsidy(SLOW_START_BLOCKS + 1), INITIAL_SUBSIDY);

        let mut prev = block_subsidy(1);
        for h in 2..=SLOW_START_BLOCKS {
            let cur = block_subsidy(h);
            assert!(cur >= prev, "slow-start must be monotonically non-decreasing at h={h}");
            prev = cur;
        }
    }

    #[test]
    fn halvings_and_tail_floor() {
        assert_eq!(block_subsidy(HALVING_INTERVAL), 10 * COIN);
        assert_eq!(block_subsidy(HALVING_INTERVAL + 1), 5 * COIN);
        assert_eq!(block_subsidy(2 * HALVING_INTERVAL + 1), 250_000_000); // 2.5 TNC
        assert_eq!(block_subsidy(3 * HALVING_INTERVAL + 1), 125_000_000); // 1.25 TNC
        assert_eq!(block_subsidy(4 * HALVING_INTERVAL + 1), 62_500_000);  // 0.625 TNC
        assert_eq!(block_subsidy(5 * HALVING_INTERVAL + 1), TAIL_SUBSIDY); // 0.5 TNC floor
        assert_eq!(block_subsidy(100 * HALVING_INTERVAL), TAIL_SUBSIDY);
    }

    #[test]
    fn stepped_dev_fund_tiers_and_hard_sunset() {
        // Year 1: 7.50% (0.075 TNC at block 1; 0.75 TNC at full 10 TNC subsidy)
        let b1 = subsidy_split(1);
        assert_eq!(b1.total, COIN);
        assert_eq!(b1.dev_fund, 7_500_000);
        assert_eq!(b1.miner + b1.dev_fund, b1.total);

        let y1_end = subsidy_split(DEV_FUND_YEAR1_END_HEIGHT);
        assert_eq!(y1_end.total, INITIAL_SUBSIDY);
        assert_eq!(y1_end.dev_fund, 75_000_000); // 0.75 TNC
        assert_eq!(y1_end.miner, 925_000_000);

        // Year 2: 6.25% (0.625 TNC at 10 TNC subsidy)
        let y2_start = subsidy_split(DEV_FUND_YEAR1_END_HEIGHT + 1);
        assert_eq!(y2_start.dev_fund, 62_500_000);
        assert_eq!(y2_start.miner, 937_500_000);

        let y2_end = subsidy_split(DEV_FUND_YEAR2_END_HEIGHT);
        assert_eq!(y2_end.dev_fund, 62_500_000);
        assert_eq!(y2_end.miner + y2_end.dev_fund, y2_end.total);

        // Year 3: 5.00% (0.50 TNC at 10 TNC subsidy)
        let y3_start = subsidy_split(DEV_FUND_YEAR2_END_HEIGHT + 1);
        assert_eq!(y3_start.dev_fund, 50_000_000);
        assert_eq!(y3_start.miner, 950_000_000);

        let y3_end = subsidy_split(DEV_FUND_END_HEIGHT);
        assert_eq!(y3_end.total, INITIAL_SUBSIDY);
        assert_eq!(y3_end.dev_fund, 50_000_000);
        assert_eq!(y3_end.miner + y3_end.dev_fund, y3_end.total);

        // Year 4+ (first halving block 6,307,201): 0.00% permanently
        let first_post = subsidy_split(DEV_FUND_END_HEIGHT + 1);
        assert_eq!(first_post.total, 5 * COIN);
        assert_eq!(first_post.dev_fund, 0);
        assert_eq!(first_post.miner, 5 * COIN);
        assert_eq!(dev_fund_bps(u64::MAX), 0);
    }

    #[test]
    fn exact_dev_fund_total_to_the_last_tatoshi_and_zero_after_sunset() {
        let mut total_dev_fund: u128 = 0;
        let mut y1_dev_fund: u128 = 0;
        let mut y2_dev_fund: u128 = 0;
        let mut y3_dev_fund: u128 = 0;
        for h in 1..=DEV_FUND_END_HEIGHT {
            let split = subsidy_split(h);
            assert_eq!(split.miner + split.dev_fund, split.total);
            let df = split.dev_fund as u128;
            total_dev_fund += df;
            if h <= DEV_FUND_YEAR1_END_HEIGHT {
                y1_dev_fund += df;
            } else if h <= DEV_FUND_YEAR2_END_HEIGHT {
                y2_dev_fund += df;
            } else {
                y3_dev_fund += df;
            }
        }
        assert_eq!(y1_dev_fund, 154_958_399_957_665u128);
        assert_eq!(y2_dev_fund, 131_400_000_000_000u128);
        assert_eq!(y3_dev_fund, 105_120_000_000_000u128);
        assert_eq!(total_dev_fund, 391_478_399_957_665u128);
        assert_eq!(subsidy_split(DEV_FUND_END_HEIGHT + 1).dev_fund, 0);
    }
}
