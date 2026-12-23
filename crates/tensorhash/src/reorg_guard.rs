//! **EXPERIMENTAL (NOT FROZEN FOR L1 CONSENSUS — M0.3 SIMULATOR ONLY)**
//!
//! Two-layer 51% Rental-Attack Reorg Defense (`reorg_guard`).
//!
//! AUDIT WARNING (Dec 2026):
//! 1. Zcash `Zebra 5.2.0` (June 2026) increased `MAX_BLOCK_REORG_HEIGHT` from 99 to **1000**
//!    as a local node rollback policy (NOT global consensus) to prevent permanent chain splits.
//! 2. Hard rolling finality at depth 100 combined with arrival-order-dependent delay penalties
//!    can cause irreversible splits under 50-minute network partitions and node disagreement
//!    across restarts / IBD.
//! 3. Consensus fork-choice in TensorCash remains **deterministic heaviest cumulative chainwork**.
//!    This module is retained strictly for M0.3 Monte Carlo / partition simulation and
//!    non-consensus operational reorg alerting until formally proven partition-safe.

/// Hard rolling finality depth (matches `zebra-state` `MAX_BLOCK_REORG_HEIGHT`).
pub const FINALIZATION_DEPTH: u64 = 100;

/// Shallow fork depth with zero penalty (normal network propagation / orphan blocks).
pub const FREE_REORG_DEPTH: u64 = 5;

/// Upper cap on delay penalty blocks so genuine long partitions still converge.
pub const MAX_PENALTY_BLOCKS: u64 = 150;

/// Consensus decision for a competing branch that forks `fork_depth` blocks behind the
/// node's current active tip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkDecision {
    /// Branch is eligible to replace the active tip immediately (if cumulative work is higher).
    Accept,
    /// Hidden fork is penalized: caller must hold the competing branch until it has been
    /// extended by at least `remaining_penalty_blocks` additional blocks past its initial
    /// overtake point (and still holds strictly higher cumulative work).
    Delay {
        total_penalty_blocks: u64,
        remaining_penalty_blocks: u64,
    },
    /// Fork point is buried behind `FINALIZATION_DEPTH` immutable finalized blocks.
    RejectFinalized {
        fork_depth: u64,
        finalization_depth: u64,
    },
}

/// Deterministic Horizen-style quadratic penalty for a hidden fork of depth `fork_depth`.
/// Returns `None` if `fork_depth > FINALIZATION_DEPTH` (hard finalized rejection).
#[inline]
pub const fn reorg_penalty_blocks(fork_depth: u64) -> Option<u64> {
    if fork_depth > FINALIZATION_DEPTH {
        return None;
    }
    if fork_depth <= FREE_REORG_DEPTH {
        return Some(0);
    }
    let excess = fork_depth - FREE_REORG_DEPTH;
    // Quadratic ramp: k=6 -> 1, k=7 -> 3, k=8 -> 6, k=10 -> 15, k=15 -> 55, k=20 -> 120, k>=23 -> 150
    let raw = excess * (excess + 1) / 2;
    if raw > MAX_PENALTY_BLOCKS {
        Some(MAX_PENALTY_BLOCKS)
    } else {
        Some(raw)
    }
}

/// Evaluate whether a competing branch with higher cumulative work may replace the active tip.
///
/// - `fork_depth`: number of blocks on the active chain after the common ancestor (`tip_height - ancestor_height`).
/// - `observed_extension_blocks`: number of additional blocks mined on the competing branch
///   *after* it first became visible to this node (starts at `0` on initial hidden-chain reveal).
#[inline]
pub const fn evaluate_reorg(fork_depth: u64, observed_extension_blocks: u64) -> ForkDecision {
    match reorg_penalty_blocks(fork_depth) {
        None => ForkDecision::RejectFinalized {
            fork_depth,
            finalization_depth: FINALIZATION_DEPTH,
        },
        Some(0) => ForkDecision::Accept,
        Some(penalty) => {
            if observed_extension_blocks >= penalty {
                ForkDecision::Accept
            } else {
                ForkDecision::Delay {
                    total_penalty_blocks: penalty,
                    remaining_penalty_blocks: penalty - observed_extension_blocks,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shallow_orphans_have_zero_penalty() {
        for k in 0..=FREE_REORG_DEPTH {
            assert_eq!(reorg_penalty_blocks(k), Some(0));
            assert_eq!(evaluate_reorg(k, 0), ForkDecision::Accept);
        }
    }

    #[test]
    fn hidden_forks_incur_quadratic_bounded_penalty() {
        assert_eq!(reorg_penalty_blocks(6), Some(1));
        assert_eq!(reorg_penalty_blocks(7), Some(3));
        assert_eq!(reorg_penalty_blocks(10), Some(15));
        assert_eq!(reorg_penalty_blocks(15), Some(55));
        assert_eq!(reorg_penalty_blocks(20), Some(120));
        assert_eq!(reorg_penalty_blocks(22), Some(150)); // 17*18/2 = 153 -> capped at 150
        assert_eq!(reorg_penalty_blocks(99), Some(MAX_PENALTY_BLOCKS));
        assert_eq!(reorg_penalty_blocks(100), Some(MAX_PENALTY_BLOCKS));

        // 10-block hidden fork requires 15 observed extension blocks
        assert_eq!(
            evaluate_reorg(10, 0),
            ForkDecision::Delay {
                total_penalty_blocks: 15,
                remaining_penalty_blocks: 15,
            }
        );
        assert_eq!(
            evaluate_reorg(10, 14),
            ForkDecision::Delay {
                total_penalty_blocks: 15,
                remaining_penalty_blocks: 1,
            }
        );
        assert_eq!(evaluate_reorg(10, 15), ForkDecision::Accept);
    }

    #[test]
    fn finalized_blocks_cannot_be_reorged() {
        assert_eq!(reorg_penalty_blocks(101), None);
        assert_eq!(
            evaluate_reorg(101, 10_000),
            ForkDecision::RejectFinalized {
                fork_depth: 101,
                finalization_depth: FINALIZATION_DEPTH,
            }
        );
    }
}
