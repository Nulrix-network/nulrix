//! Single Source of Truth for **TensorCash Testnet-0** consensus parameters.
//!
//! Frozen target block time: **`15` seconds** (`5,760` blocks/day, `2,102,400` blocks/year).
//! Unit tests enforce exact parity between this module, `docs/TESTNET0_PARAMS.json`,
//! `Params::MAINNET`, `asert::DEFAULT_ASERT_HALFLIFE_SECS`, and `emission::*`.

use crate::asert::DEFAULT_ASERT_HALFLIFE_SECS;
use crate::emission::{
    BLOCKS_PER_DAY, BLOCKS_PER_YEAR, COIN, DEV_FUND_END_HEIGHT, DEV_FUND_YEAR1_BPS,
    DEV_FUND_YEAR1_END_HEIGHT, DEV_FUND_YEAR2_BPS, DEV_FUND_YEAR2_END_HEIGHT, DEV_FUND_YEAR3_BPS,
    HALVING_INTERVAL, INITIAL_SUBSIDY, SLOW_START_BLOCKS, TAIL_SUBSIDY,
};
use crate::{Params, FNV_PRIME, MIX_CONST};

/// Canonical target block spacing in seconds (`15s`).
pub const TARGET_BLOCK_TIME_SECS: i64 = 15;

/// ASERT (`aserti3-2d`) difficulty half-life in seconds (`1800s` = 30 min).
pub const ASERT_HALFLIFE_SECS: i64 = DEFAULT_ASERT_HALFLIFE_SECS;

/// Maximum tolerated future block timestamp drift in seconds.
pub const MAX_FUTURE_DRIFT_SECS: i64 = 60;

/// Zebra `>= 5.2.0` local rollback storage window (operational rollback depth, NOT finality).
pub const ZEBRA_LOCAL_ROLLBACK_WINDOW: u64 = 1000;

/// Consensus cap on Ironwood actions per 15s block.
pub const MAX_IRONWOOD_ACTIONS_PER_BLOCK: u32 = 128;
/// Orchard is disabled in the M2 Ironwood-only profile.
pub const MAX_ORCHARD_ACTIONS_PER_BLOCK: u32 = 0;
/// Shared per-block budget for shielded actions; only Ironwood is enabled.
pub const GLOBAL_SHIELDED_BUDGET: u32 = MAX_IRONWOOD_ACTIONS_PER_BLOCK;
/// Orchard cap used only by the pre-M2 reference policy helper.
pub(crate) const LEGACY_ORCHARD_ACTIONS_PER_BLOCK: u32 = 128;

/// Stepped Protocol Dev Fund rates in basis points (`7.5% -> 6.25% -> 5.0% -> 0%` at Year 3).
/// Separate from reference miner dev fee (`0%`) and independent pool fees.
pub const PROTOCOL_DEV_FUND_YEAR1_BPS: u64 = DEV_FUND_YEAR1_BPS;
pub const PROTOCOL_DEV_FUND_YEAR2_BPS: u64 = DEV_FUND_YEAR2_BPS;
pub const PROTOCOL_DEV_FUND_YEAR3_BPS: u64 = DEV_FUND_YEAR3_BPS;

/// Reference open-source miner developer fee (`0%`).
pub const REFERENCE_MINER_DEV_FEE_PCT: u64 = 0;

/// Compile-time consistency assertions tying 15s spacing to PoW, DAA, and Emission constants.
const _: () = {
    assert!(TARGET_BLOCK_TIME_SECS == 15);
    assert!(BLOCKS_PER_DAY == (86_400 / TARGET_BLOCK_TIME_SECS as u64));
    assert!(BLOCKS_PER_YEAR == 365 * BLOCKS_PER_DAY);
    assert!(SLOW_START_BLOCKS == 14 * BLOCKS_PER_DAY);
    assert!(HALVING_INTERVAL == 3 * BLOCKS_PER_YEAR);
    assert!(DEV_FUND_YEAR1_END_HEIGHT == BLOCKS_PER_YEAR);
    assert!(DEV_FUND_YEAR2_END_HEIGHT == 2 * BLOCKS_PER_YEAR);
    assert!(DEV_FUND_END_HEIGHT == 3 * BLOCKS_PER_YEAR);
    assert!(PROTOCOL_DEV_FUND_YEAR1_BPS == 750);
    assert!(PROTOCOL_DEV_FUND_YEAR2_BPS == 625);
    assert!(PROTOCOL_DEV_FUND_YEAR3_BPS == 500);
    assert!(INITIAL_SUBSIDY == 10 * COIN);
    assert!(TAIL_SUBSIDY == COIN / 2);
    assert!(Params::MAINNET.d == 1024);
    assert!(Params::MAINNET.r == 8);
    assert!(Params::MAINNET.batch_shift == 9);
    assert!(Params::MAINNET.epoch_blocks == 16_384);
    assert!(Params::MAINNET.epoch_matrices == 2048);
    assert!(Params::MAINNET.light_cache_rows == 65_536);
    assert!(Params::MAINNET.k_mix == 128);
    assert!(ASERT_HALFLIFE_SECS == 1800);
    assert!(MIX_CONST == 0x9E37_79B1);
    assert!(FNV_PRIME == 0x0100_0193);
};
