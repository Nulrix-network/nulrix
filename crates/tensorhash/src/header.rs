//! Canonical **TensorHash v1.2 Block Header Codec**, Compact Target (`bits`) Bijection,
//! and Post-NU6.2 **Orchard Shielded Circuit Breaker Policy** (Milestone M0.4).
//!
//! Specification: `docs/HEADER_AND_ORCHARD_SPEC.md`.
//!
//! Design invariants:
//! - Strictly fixed `116`-byte canonical serialization (`108 B` pre-nonce + `8 B` `nonce`),
//!   eliminating `1344`-byte dead Equihash padding and Block ID malleability.
//! - Explicit hash domain separation: `header_hash != block_id != pow_hash`.
//! - Bijective compact target codec: `compact_to_target_canonical(bits)` rejects any
//!   negative, zero, overflowing, or non-minimal `bits` encoding.
//! - Zero-backdoor shielded circuit breaker: no on-chain admin key; enforces
//!   `LEGACY_ORCHARD_ACTIONS_PER_BLOCK = 128`, Turnstile non-negativity, and optional
//!   height-gated soft-fork/operator pause while keeping transparent L1 live.

use std::fmt;

use blake3::Hasher;

use crate::lwma::difficulty_to_target_le;
use crate::network_params::{MAX_FUTURE_DRIFT_SECS, LEGACY_ORCHARD_ACTIONS_PER_BLOCK};
use crate::{meets_target, EpochDataset};

/// Canonical TensorHash v1.2 header version (Testnet-0 / Genesis).
pub const HEADER_VERSION_V1: u32 = 1;

/// Pre-nonce canonical header byte length (`version..bits`).
pub const HEADER_PRE_NONCE_BYTES: usize = 108;

/// Full canonical header byte length (`version..nonce`, zero unused bytes).
pub const CANONICAL_HEADER_BYTES: usize = 116;

/// Domain tag for pre-nonce PoW header hash (`26` bytes).
pub const DOMAIN_HEADER_HASH: &[u8] = b"TensorCash-v1.2-HeaderHash";

/// Domain tag for canonical Block ID (`23` bytes), distinct from `header_hash` and `pow_hash`.
pub const DOMAIN_BLOCK_ID: &[u8] = b"TensorCash-v1.2-BlockID";

/// Distinct network identity constants (Zcash Zebra fork isolation).
pub const MAINNET_MAGIC: [u8; 4] = [0x54, 0x4E, 0x43, 0x01];
pub const TESTNET0_MAGIC: [u8; 4] = [0x54, 0x4E, 0x43, 0x02];
pub const REGTEST_MAGIC: [u8; 4] = [0x54, 0x4E, 0x43, 0xFF];
pub const TESTNET0_BRANCH_ID: u32 = 0x544E_4301;

/// Validation and decoding errors for canonical headers and shielded policy checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    InvalidLength { got: usize, expected: usize },
    UnsupportedVersion(u32),
    NonCanonicalBits(u32),
    TimestampTooOld { time: u32, mtp_11: u32 },
    TimestampTooFarInFuture { time: u32, max_allowed: i64 },
    PowTargetMismatch,
    ShieldedActionsLimitExceeded { count: u32, max: u32 },
    ShieldedPaused { height: u64, activation_height: u64 },
    TurnstileViolation,
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidLength { got, expected } => {
                write!(f, "invalid canonical header length: got {got}, expected {expected}")
            }
            Self::UnsupportedVersion(v) => write!(f, "unsupported header version: {v}"),
            Self::NonCanonicalBits(b) => write!(f, "non-canonical compact bits: 0x{b:08x}"),
            Self::TimestampTooOld { time, mtp_11 } => {
                write!(f, "header timestamp {time} <= MTP(11) {mtp_11}")
            }
            Self::TimestampTooFarInFuture { time, max_allowed } => {
                write!(f, "header timestamp {time} > max allowed {max_allowed}")
            }
            Self::PowTargetMismatch => write!(f, "pow_hash exceeds compact header target"),
            Self::ShieldedActionsLimitExceeded { count, max } => {
                write!(f, "orchard action count {count} exceeds cap {max}")
            }
            Self::ShieldedPaused {
                height,
                activation_height,
            } => write!(
                f,
                "orchard shielded actions paused at height {height} (active from {activation_height})"
            ),
            Self::TurnstileViolation => write!(f, "orchard turnstile balance violation"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Canonical `116`-byte TensorHash v1.2 block header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TensorHashHeader {
    pub version: u32,
    pub prev_block_id: [u8; 32],
    pub merkle_root: [u8; 32],
    pub block_commitments: [u8; 32],
    pub time: u32,
    pub bits: u32,
    pub nonce: u64,
}

impl TensorHashHeader {
    /// Serialize the `108`-byte pre-nonce portion (`version || prev_block_id || merkle_root || block_commitments || time || bits`).
    pub fn to_pre_nonce_bytes(&self) -> [u8; HEADER_PRE_NONCE_BYTES] {
        let mut out = [0u8; HEADER_PRE_NONCE_BYTES];
        out[0..4].copy_from_slice(&self.version.to_le_bytes());
        out[4..36].copy_from_slice(&self.prev_block_id);
        out[36..68].copy_from_slice(&self.merkle_root);
        out[68..100].copy_from_slice(&self.block_commitments);
        out[100..104].copy_from_slice(&self.time.to_le_bytes());
        out[104..108].copy_from_slice(&self.bits.to_le_bytes());
        out
    }

    /// Serialize the complete `116`-byte canonical header (including little-endian `u64` nonce).
    pub fn to_canonical_bytes(&self) -> [u8; CANONICAL_HEADER_BYTES] {
        let mut out = [0u8; CANONICAL_HEADER_BYTES];
        out[0..HEADER_PRE_NONCE_BYTES].copy_from_slice(&self.to_pre_nonce_bytes());
        out[HEADER_PRE_NONCE_BYTES..CANONICAL_HEADER_BYTES]
            .copy_from_slice(&self.nonce.to_le_bytes());
        out
    }

    /// Strictly decode a `116`-byte canonical header, rejecting wrong length,
    /// unsupported `version`, or non-canonical compact `bits`.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<Self, HeaderError> {
        if bytes.len() != CANONICAL_HEADER_BYTES {
            return Err(HeaderError::InvalidLength {
                got: bytes.len(),
                expected: CANONICAL_HEADER_BYTES,
            });
        }

        let version = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if version != HEADER_VERSION_V1 {
            return Err(HeaderError::UnsupportedVersion(version));
        }

        let mut prev_block_id = [0u8; 32];
        prev_block_id.copy_from_slice(&bytes[4..36]);

        let mut merkle_root = [0u8; 32];
        merkle_root.copy_from_slice(&bytes[36..68]);

        let mut block_commitments = [0u8; 32];
        block_commitments.copy_from_slice(&bytes[68..100]);

        let time = u32::from_le_bytes([bytes[100], bytes[101], bytes[102], bytes[103]]);
        let bits = u32::from_le_bytes([bytes[104], bytes[105], bytes[106], bytes[107]]);
        // Enforce strict canonical compact target encoding on decode (zero malleability).
        let _ = compact_to_target_canonical(bits)?;

        let nonce = u64::from_le_bytes([
            bytes[108], bytes[109], bytes[110], bytes[111], bytes[112], bytes[113], bytes[114],
            bytes[115],
        ]);

        Ok(Self {
            version,
            prev_block_id,
            merkle_root,
            block_commitments,
            time,
            bits,
            nonce,
        })
    }

    /// `BLAKE3("TensorCash-v1.2-HeaderHash" || canonical_bytes[0..108])` (PoW input, nonce-independent).
    pub fn header_hash(&self) -> [u8; 32] {
        let pre = self.to_pre_nonce_bytes();
        let mut h = Hasher::new();
        h.update(DOMAIN_HEADER_HASH);
        h.update(&pre);
        *h.finalize().as_bytes()
    }

    /// `BLAKE3("TensorCash-v1.2-BlockID" || canonical_bytes[0..116])` (canonical chain link, != `pow_hash`).
    pub fn block_id(&self) -> [u8; 32] {
        let full = self.to_canonical_bytes();
        let mut h = Hasher::new();
        h.update(DOMAIN_BLOCK_ID);
        h.update(&full);
        *h.finalize().as_bytes()
    }

    /// Decode this header's canonical compact `bits` into a 256-bit little-endian PoW target.
    pub fn target_le(&self) -> Result<[u8; 32], HeaderError> {
        compact_to_target_canonical(self.bits)
    }

    /// Validate header timestamp against `MTP(11)` and `local_time + MAX_FUTURE_DRIFT_SECS (60)`.
    pub fn validate_timestamp(&self, mtp_11: u32, local_time: u32) -> Result<(), HeaderError> {
        if self.time <= mtp_11 {
            return Err(HeaderError::TimestampTooOld {
                time: self.time,
                mtp_11,
            });
        }
        let max_allowed = (local_time as i64) + MAX_FUTURE_DRIFT_SECS;
        if (self.time as i64) > max_allowed {
            return Err(HeaderError::TimestampTooFarInFuture {
                time: self.time,
                max_allowed,
            });
        }
        Ok(())
    }

    /// Validate header version, canonical `bits`, and TensorHash v1.2 PoW against the cached `EpochDataset`.
    /// Returns the verified `pow_hash` on success.
    pub fn validate_pow_cached(
        &self,
        dataset: &EpochDataset,
        height: u64,
    ) -> Result<[u8; 32], HeaderError> {
        if self.version != HEADER_VERSION_V1 {
            return Err(HeaderError::UnsupportedVersion(self.version));
        }
        let target = compact_to_target_canonical(self.bits)?;
        let hh = self.header_hash();
        let pow_hash = dataset.eval_cached(height, &hh, self.nonce);
        if !meets_target(&pow_hash, &target) {
            return Err(HeaderError::PowTargetMismatch);
        }
        Ok(pow_hash)
    }
}

/// Encode a 256-bit little-endian target into canonical Bitcoin/Zcash compact `bits` (`nBits`).
/// Returns `0` only if `target_le` is all zeros (which is rejected by `compact_to_target_canonical`).
pub fn target_to_compact(target_le: &[u8; 32]) -> u32 {
    let mut hi: Option<usize> = None;
    for i in (0..32).rev() {
        if target_le[i] != 0 {
            hi = Some(i);
            break;
        }
    }
    let Some(hi) = hi else {
        return 0;
    };

    let mut size = (hi + 1) as u32;
    let mut compact: u32 = if size <= 3 {
        let mut v: u32 = 0;
        for i in (0..=hi).rev() {
            v = (v << 8) | (target_le[i] as u32);
        }
        v << (8 * (3 - size))
    } else {
        ((target_le[hi] as u32) << 16)
            | ((target_le[hi - 1] as u32) << 8)
            | (target_le[hi - 2] as u32)
    };

    if (compact & 0x0080_0000) != 0 {
        compact >>= 8;
        size += 1;
    }

    (size << 24) | (compact & 0x007f_ffff)
}

/// Strictly decode canonical compact `bits` (`nBits`) into a little-endian 256-bit target.
///
/// Enforces a 1-to-1 bijection (`target_to_compact(&target) == bits`): rejects sign-bit set,
/// zero mantissa, zero/overflowing exponent, non-minimal exponent, and trailing garbage bits.
pub fn compact_to_target_canonical(bits: u32) -> Result<[u8; 32], HeaderError> {
    let size = bits >> 24;
    let sign = bits & 0x0080_0000;
    let word = bits & 0x007f_ffff;

    if sign != 0 || word == 0 || size == 0 || size > 33 {
        return Err(HeaderError::NonCanonicalBits(bits));
    }

    let mut target = [0u8; 32];
    if size <= 3 {
        let shift_bits = 8 * (3 - size);
        let low_mask = (1u32 << shift_bits) - 1;
        if (word & low_mask) != 0 {
            return Err(HeaderError::NonCanonicalBits(bits));
        }
        let val = word >> shift_bits;
        target[0] = (val & 0xFF) as u8;
        target[1] = ((val >> 8) & 0xFF) as u8;
        target[2] = ((val >> 16) & 0xFF) as u8;
    } else {
        let shift_bytes = (size - 3) as usize;
        let b0 = (word & 0xFF) as u8;
        let b1 = ((word >> 8) & 0xFF) as u8;
        let b2 = ((word >> 16) & 0xFF) as u8;

        if shift_bytes < 32 {
            target[shift_bytes] = b0;
        } else if b0 != 0 {
            return Err(HeaderError::NonCanonicalBits(bits));
        }
        if shift_bytes + 1 < 32 {
            target[shift_bytes + 1] = b1;
        } else if b1 != 0 {
            return Err(HeaderError::NonCanonicalBits(bits));
        }
        if shift_bytes + 2 < 32 {
            target[shift_bytes + 2] = b2;
        } else if b2 != 0 {
            return Err(HeaderError::NonCanonicalBits(bits));
        }
    }

    if target_to_compact(&target) != bits {
        return Err(HeaderError::NonCanonicalBits(bits));
    }
    Ok(target)
}

/// Convert an integer ASERT scalar difficulty (`u128`) into canonical compact header `bits`.
pub fn difficulty_to_compact(difficulty: u128) -> u32 {
    let target = difficulty_to_target_le(difficulty);
    target_to_compact(&target)
}

/// Legacy reference policy for the post-NU6.2 Orchard pool, not M2 Zebra consensus.
///
/// SECURITY INVARIANT: There is NO on-chain admin key, developer multisig, or privileged
/// transaction that can pause or unpause the shielded pool. Activation occurs strictly via
/// a coordinated, reproducible node software release (soft fork at a public activation height)
/// or an explicit local operator policy flag during an active CVE incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedPoolPolicy {
    /// Normal mode: Orchard actions allowed up to `LEGACY_ORCHARD_ACTIONS_PER_BLOCK` (128).
    Active,
    /// Emergency shielded freeze active at `height >= activation_height`.
    /// Rejects blocks with `action_count > 0` while transparent L1 remains 100% operational.
    Paused { activation_height: u64 },
}

/// Validate block-level Orchard action count, emergency pause state, and Turnstile accounting.
///
/// `net_inflow_zatoshi` is positive when value enters the Orchard pool (shielding) and
/// negative when value leaves the Orchard pool (deshielding).
/// Returns the updated non-negative Orchard pool balance on success.
pub fn validate_orchard_actions(
    policy: ShieldedPoolPolicy,
    height: u64,
    action_count: u32,
    pool_balance_before: u64,
    net_inflow_zatoshi: i64,
) -> Result<u64, HeaderError> {
    if action_count > LEGACY_ORCHARD_ACTIONS_PER_BLOCK {
        return Err(HeaderError::ShieldedActionsLimitExceeded {
            count: action_count,
            max: LEGACY_ORCHARD_ACTIONS_PER_BLOCK,
        });
    }

    if let ShieldedPoolPolicy::Paused { activation_height } = policy {
        if height >= activation_height && action_count > 0 {
            return Err(HeaderError::ShieldedPaused {
                height,
                activation_height,
            });
        }
    }

    if action_count == 0 && net_inflow_zatoshi != 0 {
        return Err(HeaderError::TurnstileViolation);
    }

    let next_balance = (pool_balance_before as i128) + (net_inflow_zatoshi as i128);
    if next_balance < 0 || next_balance > (u64::MAX as i128) {
        return Err(HeaderError::TurnstileViolation);
    }

    Ok(next_balance as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Params;

    fn sample_header() -> TensorHashHeader {
        TensorHashHeader {
            version: HEADER_VERSION_V1,
            prev_block_id: *blake3::hash(b"prev-block-0").as_bytes(),
            merkle_root: *blake3::hash(b"merkle-root-0").as_bytes(),
            block_commitments: *blake3::hash(b"commitments-0").as_bytes(),
            time: 1_797_750_000,
            bits: 0x2100_ffff, // max target (~2^256 - 2^240)
            nonce: 0x0123_4567_89ab_cdef,
        }
    }

    #[test]
    fn canonical_header_roundtrip_and_zero_malleability() {
        let hdr = sample_header();
        let bytes = hdr.to_canonical_bytes();
        assert_eq!(bytes.len(), 116);

        let decoded = TensorHashHeader::from_canonical_bytes(&bytes).expect("valid header");
        assert_eq!(decoded, hdr);

        // Short or trailing bytes MUST be rejected
        assert_eq!(
            TensorHashHeader::from_canonical_bytes(&bytes[..115]),
            Err(HeaderError::InvalidLength {
                got: 115,
                expected: 116
            })
        );
        let mut with_trailing = bytes.to_vec();
        with_trailing.push(0);
        assert_eq!(
            TensorHashHeader::from_canonical_bytes(&with_trailing),
            Err(HeaderError::InvalidLength {
                got: 117,
                expected: 116
            })
        );

        // Unsupported version MUST be rejected
        let mut bad_ver = bytes;
        bad_ver[0..4].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            TensorHashHeader::from_canonical_bytes(&bad_ver),
            Err(HeaderError::UnsupportedVersion(2))
        );

        // Domain separation: header_hash != block_id, and flipping any single bit changes block_id
        let hh = hdr.header_hash();
        let bid = hdr.block_id();
        assert_ne!(hh, bid);

        for byte_idx in 0..CANONICAL_HEADER_BYTES {
            let mut mutated = bytes;
            mutated[byte_idx] ^= 0x01;
            let mut h = Hasher::new();
            h.update(DOMAIN_BLOCK_ID);
            h.update(&mutated);
            assert_ne!(
                *h.finalize().as_bytes(),
                bid,
                "block_id unaffected by bit flip at byte {byte_idx}"
            );
        }
    }

    #[test]
    fn compact_bits_strict_canonical_bijection() {
        // Valid canonical boundary encodings
        let valid_cases = [
            0x0101_0000u32, // target = 1
            0x017f_0000u32, // target = 0x7f
            0x0200_8000u32, // target = 0x80 (sign-bit shifted)
            0x0312_3456u32, // 3-byte target
            0x1d00_ffffu32, // Bitcoin genesis target
            0x207f_ffffu32, // large 32-byte target
            0x2100_ffffu32, // max 256-bit compact target (from [0xFF; 32])
        ];
        for bits in valid_cases {
            let target = compact_to_target_canonical(bits).expect("canonical bits must decode");
            assert_eq!(target_to_compact(&target), bits, "roundtrip mismatch 0x{bits:08x}");
        }

        // Max target [0xFF; 32] encodes to 0x2100_ffff
        assert_eq!(target_to_compact(&[0xFFu8; 32]), 0x2100_ffff);
        assert_eq!(difficulty_to_compact(1), 0x2100_ffff);

        // Non-canonical, negative, zero, or overflowing encodings MUST be rejected
        let invalid_cases = [
            0x0000_0000u32, // zero size & mantissa
            0x1d00_0000u32, // zero mantissa
            0x0180_0000u32, // negative sign bit set
            0x1d80_ffffu32, // negative sign bit set
            0x0101_0001u32, // trailing garbage bits for size=1
            0x0200_0100u32, // non-minimal exponent (should be 0x0101_0000)
            0x0400_0001u32, // non-minimal exponent (leading zero bytes)
            0x2101_0000u32, // overflows 256 bits (byte 32 non-zero)
            0x2200_0001u32, // size > 33 overflows 256 bits
        ];
        for bits in invalid_cases {
            assert_eq!(
                compact_to_target_canonical(bits),
                Err(HeaderError::NonCanonicalBits(bits)),
                "non-canonical bits 0x{bits:08x} was not rejected"
            );
        }
    }

    #[test]
    fn timestamp_and_pow_validation_end_to_end_tiny() {
        let mut hdr = sample_header();
        assert_eq!(hdr.validate_timestamp(hdr.time - 1, hdr.time), Ok(()));
        assert_eq!(
            hdr.validate_timestamp(hdr.time, hdr.time),
            Err(HeaderError::TimestampTooOld {
                time: hdr.time,
                mtp_11: hdr.time
            })
        );
        assert_eq!(
            hdr.validate_timestamp(hdr.time - 10, hdr.time - 60),
            Ok(())
        );
        assert!(matches!(
            hdr.validate_timestamp(hdr.time - 10, hdr.time - 61),
            Err(HeaderError::TimestampTooFarInFuture { .. })
        ));

        // End-to-end PoW check with TINY EpochDataset
        let ds = EpochDataset::generate(Params::TINY, 0);
        hdr.bits = 0x2100_ffff; // very easy target -> should pass immediately
        let pow_hash = hdr.validate_pow_cached(&ds, 0).expect("easy target passes");
        assert_ne!(pow_hash, hdr.block_id());
        assert_ne!(pow_hash, hdr.header_hash());

        // Impossible target (target = 1) must fail PoW validation
        hdr.bits = 0x0101_0000;
        assert_eq!(
            hdr.validate_pow_cached(&ds, 0),
            Err(HeaderError::PowTargetMismatch)
        );
    }

    #[test]
    fn shielded_circuit_breaker_and_turnstile_rules() {
        // Normal mode: up to 128 actions allowed, 129 rejected
        assert_eq!(
            validate_orchard_actions(ShieldedPoolPolicy::Active, 100, 128, 1_000, 500),
            Ok(1_500)
        );
        assert_eq!(
            validate_orchard_actions(ShieldedPoolPolicy::Active, 100, 129, 1_000, 0),
            Err(HeaderError::ShieldedActionsLimitExceeded {
                count: 129,
                max: 128
            })
        );

        // Turnstile violation: net outflow exceeding pool balance rejected
        assert_eq!(
            validate_orchard_actions(ShieldedPoolPolicy::Active, 100, 1, 500, -501),
            Err(HeaderError::TurnstileViolation)
        );
        // Zero actions with non-zero balance delta rejected
        assert_eq!(
            validate_orchard_actions(ShieldedPoolPolicy::Active, 100, 0, 500, 1),
            Err(HeaderError::TurnstileViolation)
        );

        // Paused policy: blocks before activation_height still allow actions;
        // blocks at/after activation_height reject Orchard actions while transparent blocks (0 actions) succeed!
        let paused = ShieldedPoolPolicy::Paused {
            activation_height: 500,
        };
        assert_eq!(
            validate_orchard_actions(paused, 499, 10, 1_000, -100),
            Ok(900)
        );
        assert_eq!(
            validate_orchard_actions(paused, 500, 1, 1_000, 0),
            Err(HeaderError::ShieldedPaused {
                height: 500,
                activation_height: 500
            })
        );
        // Transparent-only L1 block (0 Orchard actions, 0 delta) continues normally!
        assert_eq!(
            validate_orchard_actions(paused, 500, 0, 1_000, 0),
            Ok(1_000)
        );
    }
}
