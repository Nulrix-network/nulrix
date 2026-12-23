use tensorhash::{
    activate_i32_to_i8, epoch_seed, eval_stateless, meets_target, select_idx0, EpochDataset,
    LightCache, Params, MIX_CONST,
};

#[test]
fn activation_edge_cases_exact() {
    let cases: &[i32] = &[
        0,
        1,
        -1,
        1023,
        1024,
        -1024,
        -1025,
        260_096,
        -260_096,
        16_777_216,
        -16_777_216,
        i32::MIN,
        i32::MAX,
    ];
    for &acc in cases {
        let got = activate_i32_to_i8(&Params::MAINNET, acc);
        let q = (acc.wrapping_add(1024) >> 11).clamp(-127, 127);
        let u = (acc as u32).wrapping_mul(MIX_CONST);
        let mix = ((u ^ (u >> 16)) & 0xFF) as u8;
        let expected = (((q as i8) as u8) ^ mix) as i8;
        assert_eq!(got, expected, "mismatch for acc={acc}");
    }
    assert_ne!(
        activate_i32_to_i8(&Params::MAINNET, 0),
        activate_i32_to_i8(&Params::MAINNET, 1)
    );
    assert_ne!(
        activate_i32_to_i8(&Params::MAINNET, 0),
        activate_i32_to_i8(&Params::MAINNET, -1)
    );
}

#[test]
fn cached_matches_light_cache_tiny() {
    let lc = LightCache::generate(Params::TINY, 0);
    let ds = EpochDataset::from_light_cache(&lc);
    let header = *blake3::hash(b"tiny-v1.2-test-header").as_bytes();
    for nonce in [0u64, 1, 15, 16, 17, 1024, u64::MAX - 7] {
        let t_cached = ds.eval_trace(5, &header, nonce);
        let h_fast = ds.eval_cached(5, &header, nonce);
        let t_light = lc.eval_trace(5, &header, nonce);
        assert_eq!(t_cached, t_light, "TINY trace mismatch at nonce={nonce}");
        assert_eq!(h_fast, t_light.pow_hash, "TINY fast mismatch at nonce={nonce}");
    }
}

#[test]
fn cached_matches_light_cache_mainnet() {
    let lc = LightCache::generate(Params::MAINNET, 0);
    let ds = EpochDataset::from_light_cache(&lc);
    let header = *blake3::hash(b"mainnet-v1.2-test-header").as_bytes();
    for nonce in [0u64, 1, 511, 512, 1023] {
        let h_cached = ds.eval_cached(0, &header, nonce);
        let h_light = lc.eval(0, &header, nonce);
        assert_eq!(h_cached, h_light, "MAINNET mismatch at nonce={nonce}");
    }
}

#[test]
fn anchor_dependent_batch_sharing_and_uniqueness() {
    let ds = EpochDataset::generate(Params::TINY, 0);
    let header = *blake3::hash(b"anchor-batch-test").as_bytes();

    // All nonces in batch 0 (0..15) MUST share identical anchor-derived indices
    let t0 = ds.eval_trace(0, &header, 0);
    let t15 = ds.eval_trace(0, &header, 15);
    let t16 = ds.eval_trace(0, &header, 16);
    assert_eq!(t0.selected_indices, t15.selected_indices);
    assert_ne!(t0.selected_indices, t16.selected_indices);
    assert_ne!(t0.pow_hash, t15.pow_hash);

    // Verify strict uniqueness (without replacement) across 200 batches
    for batch in 0u64..200 {
        let tr = ds.eval_trace(0, &header, batch << Params::TINY.batch_shift);
        assert_eq!(tr.selected_indices.len(), Params::TINY.r);
        assert_eq!(
            tr.selected_indices[0],
            select_idx0(&Params::TINY, &header, batch)
        );
        for i in 0..tr.selected_indices.len() {
            assert!(tr.selected_indices[i] < Params::TINY.epoch_matrices);
            for j in (i + 1)..tr.selected_indices.len() {
                assert_ne!(
                    tr.selected_indices[i], tr.selected_indices[j],
                    "duplicate matrix index in batch {batch}"
                );
            }
        }
    }
}

#[test]
fn epoch_boundary_and_stateless_api() {
    assert_eq!(Params::MAINNET.epoch_blocks, 16_384);
    assert_eq!(Params::MAINNET.epoch_from_height(16_383), 0);
    assert_eq!(Params::MAINNET.epoch_from_height(16_384), 1);
    assert_ne!(epoch_seed(0), epoch_seed(1));

    let header = *blake3::hash(b"stateless-tiny").as_bytes();
    let ds1 = EpochDataset::generate(Params::TINY, 1);
    let h_cached = ds1.eval_cached(16, &header, 33);
    let h_stateless = eval_stateless(&Params::TINY, 16, &header, 33);
    assert_eq!(h_cached, h_stateless);
}

#[test]
fn meets_target_little_endian_u256() {
    let mut target = [0x00u8; 32];
    target[31] = 0x10;
    target[0] = 0x05;

    assert!(meets_target(&target, &target));

    let mut lower_msb = target;
    lower_msb[31] = 0x0F;
    lower_msb[0] = 0xFF;
    assert!(meets_target(&lower_msb, &target));

    let mut higher_msb = target;
    higher_msb[31] = 0x11;
    higher_msb[0] = 0x00;
    assert!(!meets_target(&higher_msb, &target));

    let mut higher_lsb = target;
    higher_lsb[0] = 0x06;
    assert!(!meets_target(&higher_lsb, &target));
}

#[test]
fn testnet0_params_json_matches_rust_constants() {
    use tensorhash::emission::{
        BLOCKS_PER_DAY, BLOCKS_PER_YEAR, COIN, DEV_FUND_END_HEIGHT, DEV_FUND_YEAR1_END_HEIGHT,
        DEV_FUND_YEAR2_END_HEIGHT, HALVING_INTERVAL, INITIAL_SUBSIDY, SLOW_START_BLOCKS,
        TAIL_SUBSIDY,
    };
    use tensorhash::network_params::*;

    let raw = std::fs::read_to_string("../../docs/TESTNET0_PARAMS.json")
        .expect("docs/TESTNET0_PARAMS.json must exist as single source of truth");

    let expected_pairs = [
        format!("\"target_block_time_secs\": {}", TARGET_BLOCK_TIME_SECS),
        format!("\"blocks_per_day\": {}", BLOCKS_PER_DAY),
        format!("\"blocks_per_year\": {}", BLOCKS_PER_YEAR),
        format!("\"D\": {}", Params::MAINNET.d),
        format!("\"R\": {}", Params::MAINNET.r),
        format!("\"batch_shift\": {}", Params::MAINNET.batch_shift),
        format!("\"epoch_blocks\": {}", Params::MAINNET.epoch_blocks),
        format!("\"epoch_matrices\": {}", Params::MAINNET.epoch_matrices),
        format!("\"light_cache_rows\": {}", Params::MAINNET.light_cache_rows),
        format!("\"k_mix\": {}", Params::MAINNET.k_mix),
        format!("\"target_spacing_secs\": {}", TARGET_BLOCK_TIME_SECS),
        format!("\"halflife_secs\": {}", ASERT_HALFLIFE_SECS),
        format!("\"max_future_drift_secs\": {}", MAX_FUTURE_DRIFT_SECS),
        format!("\"local_rollback_window_blocks\": {}", ZEBRA_LOCAL_ROLLBACK_WINDOW),
        format!("\"coin_atomic_units\": {}", COIN),
        format!("\"slow_start_blocks\": {}", SLOW_START_BLOCKS),
        format!("\"initial_subsidy_atomic\": {}", INITIAL_SUBSIDY),
        format!("\"halving_interval_blocks\": {}", HALVING_INTERVAL),
        format!("\"tail_subsidy_atomic\": {}", TAIL_SUBSIDY),
        format!("\"protocol_dev_fund_year1_bps\": {}", PROTOCOL_DEV_FUND_YEAR1_BPS),
        format!("\"protocol_dev_fund_year1_end_height\": {}", DEV_FUND_YEAR1_END_HEIGHT),
        format!("\"protocol_dev_fund_year2_bps\": {}", PROTOCOL_DEV_FUND_YEAR2_BPS),
        format!("\"protocol_dev_fund_year2_end_height\": {}", DEV_FUND_YEAR2_END_HEIGHT),
        format!("\"protocol_dev_fund_year3_bps\": {}", PROTOCOL_DEV_FUND_YEAR3_BPS),
        format!("\"protocol_dev_fund_end_height\": {}", DEV_FUND_END_HEIGHT),
        format!("\"reference_miner_dev_fee_pct\": {}", REFERENCE_MINER_DEV_FEE_PCT),
        format!("\"max_orchard_actions_per_block\": {}", MAX_ORCHARD_ACTIONS_PER_BLOCK),
        format!("\"max_ironwood_actions_per_block\": {}", MAX_IRONWOOD_ACTIONS_PER_BLOCK),
        format!("\"global_shielded_budget\": {}", GLOBAL_SHIELDED_BUDGET),
    ];

    for pat in expected_pairs {
        assert!(
            raw.contains(&pat),
            "docs/TESTNET0_PARAMS.json drifted from Rust constants: missing `{pat}`"
        );
    }
}
