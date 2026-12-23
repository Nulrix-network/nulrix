#!/usr/bin/env python3
"""
TensorCash M0 Simulator:
1) 20-year emission comparison:
   - Option A: 3-year halving from 10.0 TNC down to 0.5 TNC tail emission
   - Option B: Smooth -20%/yr decay from 10.0 TNC down to 0.5 TNC tail emission
   Both include 14-day linear slow-start (10% -> 100%) and stepped Protocol Dev Fund
   (Year 1: 7.5%, Year 2: 6.25%, Year 3: 5.0%, Year 4+: 0% at first halving).
2) LWMA-1 (N=60, T=15s, clamp st in [1, 6*T]) difficulty stress tests:
   - Stable hashrate
   - 10x Vast.ai rental spike for 120 blocks, then instant drop back to 1x
   - Sudden -90% hashrate drop
   - Timestamp warp attack (+60s forward drift by attacker)
"""

from __future__ import annotations

import json
import math
from typing import Dict, List

import numpy as np

BLOCK_TIME_SEC = 15
BLOCKS_PER_DAY = 86400 // BLOCK_TIME_SEC          # 5,760
BLOCKS_PER_YEAR = 365 * BLOCKS_PER_DAY            # 2,102,400
SLOW_START_BLOCKS = 14 * BLOCKS_PER_DAY           # 80,640
DEV_FUND_YEAR1_END = BLOCKS_PER_YEAR              # 2,102,400 (7.50%)
DEV_FUND_YEAR2_END = 2 * BLOCKS_PER_YEAR          # 4,204,800 (6.25%)
DEV_FUND_END_BLOCK = 3 * BLOCKS_PER_YEAR          # 6,307,200 (5.00% -> 0%)
BASE_REWARD = 10.0
TAIL_REWARD = 0.5


def dev_fund_rate(height: int) -> float:
    if height <= 0 or height > DEV_FUND_END_BLOCK:
        return 0.0
    if height <= DEV_FUND_YEAR1_END:
        return 0.075
    if height <= DEV_FUND_YEAR2_END:
        return 0.0625
    return 0.05


def block_reward(height: int, mode: str) -> float:
    if height <= 0:
        return 0.0
    if mode == "A_halving_3yr":
        era = (height - 1) // (3 * BLOCKS_PER_YEAR)
        base = max(TAIL_REWARD, BASE_REWARD / (2.0 ** era))
    elif mode == "B_smooth_20pct":
        # Continuous per-block smooth decay: 0.8^(height / BLOCKS_PER_YEAR)
        years = (height - 1) / float(BLOCKS_PER_YEAR)
        base = max(TAIL_REWARD, BASE_REWARD * (0.8 ** years))
    else:
        raise ValueError(mode)

    if height <= SLOW_START_BLOCKS:
        frac = 0.10 + 0.90 * ((height - 1) / float(SLOW_START_BLOCKS - 1))
        return base * frac
    return base


def simulate_emission(mode: str, total_years: int = 20) -> Dict:
    report_years = {1, 2, 3, 5, 10, 15, 20}
    cum_supply = 0.0
    cum_dev = 0.0
    rows = []

    # Step in daily chunks (5760 blocks) for exact speed and accuracy
    for year in range(1, total_years + 1):
        year_emission = 0.0
        year_dev = 0.0
        start_h = (year - 1) * BLOCKS_PER_YEAR + 1
        end_h = year * BLOCKS_PER_YEAR
        for day in range(365):
            h_mid = start_h + day * BLOCKS_PER_DAY + BLOCKS_PER_DAY // 2
            # Exact daily integration during slow-start, midpoint outside
            if start_h + day * BLOCKS_PER_DAY <= SLOW_START_BLOCKS:
                d_em = sum(
                    block_reward(h, mode)
                    for h in range(start_h + day * BLOCKS_PER_DAY, start_h + (day + 1) * BLOCKS_PER_DAY)
                )
                d_dev = d_em * dev_fund_rate(h_mid)
            else:
                r = block_reward(h_mid, mode)
                d_em = r * BLOCKS_PER_DAY
                d_dev = d_em * dev_fund_rate(h_mid)
            year_emission += d_em
            year_dev += d_dev

        cum_supply += year_emission
        cum_dev += year_dev
        inflation_pct = 100.0 * year_emission / cum_supply
        if year in report_years:
            rows.append({
                "year": year,
                "end_block_reward_tnc": round(block_reward(end_h, mode), 4),
                "year_emission_m": round(year_emission / 1e6, 3),
                "cum_supply_m": round(cum_supply / 1e6, 3),
                "annual_inflation_pct": round(inflation_pct, 2),
                "cum_dev_fund_m": round(cum_dev / 1e6, 3),
                "dev_share_of_supply_pct": round(100.0 * cum_dev / cum_supply, 2),
            })

    return {"mode": mode, "milestones": rows}


# ---------------------------------------------------------------------------
# LWMA-1 Difficulty Adjustment Simulator (Zawy LWMA-1)
# ---------------------------------------------------------------------------

def lwma1_next_difficulty(timestamps: List[float], difficulties: List[float], N: int = 60, T: float = 15.0) -> float:
    """
    Zawy LWMA-1:
      L = sum_{i=1..N} i * clamp(t_i - t_{i-1}, 1, 6*T)
      next_D = (sum_{i=1..N} D_i) * T * (N + 1) / (2 * L)
    Note: using standard weight sum K = N*(N+1)*T/2 -> next_D = avg_D * (N*(N+1)*T/2) / L.
    """
    L = 0.0
    sum_D = 0.0
    start = len(timestamps) - N - 1
    for i in range(1, N + 1):
        dt = timestamps[start + i] - timestamps[start + i - 1]
        st = max(1.0, min(6.0 * T, dt))
        L += i * st
        sum_D += difficulties[start + i]
    # Guard against extreme negative/zero L
    L = max(L, (N * (N + 1) * T) / 20.0)
    k = N * (N + 1) * T / 2.0
    return max(1.0, (sum_D / N) * (k / L))


def run_lwma_scenario(
    name: str,
    n_blocks: int,
    hashrate_fn,
    timestamp_warp_fn=None,
    N: int = 60,
    T: float = 15.0,
    seed: int = 2026,
) -> Dict:
    rng = np.random.default_rng(seed)
    base_h = 1000.0
    base_d = base_h * T  # expected solvetime = D / H = T = 15s

    timestamps = [i * T for i in range(N + 1)]
    true_times = list(timestamps)
    difficulties = [base_d for _ in range(N + 1)]

    solvetimes = []
    ratios = []

    for b in range(n_blocks):
        d = lwma1_next_difficulty(timestamps, difficulties, N=N, T=T)
        h = hashrate_fn(b, base_h)
        # Poisson block arrival: Exp(mean = d / h)
        dt_true = float(rng.exponential(d / h))
        t_true = true_times[-1] + dt_true
        t_hdr = t_true if timestamp_warp_fn is None else timestamp_warp_fn(b, t_true, timestamps[-1])
        true_times.append(t_true)
        timestamps.append(t_hdr)
        difficulties.append(d)
        solvetimes.append(dt_true)
        ratios.append(d / (h * T))

    st_arr = np.array(solvetimes)
    rat_arr = np.array(ratios)

    # Stabilization metric: blocks until |D / (H*T) - 1| <= 0.15 for 10 consecutive blocks after perturbation
    def blocks_to_stabilize(start_idx: int) -> int:
        consec = 0
        for idx in range(start_idx, len(ratios)):
            if abs(ratios[idx] - 1.0) <= 0.15:
                consec += 1
                if consec >= 10:
                    return idx - start_idx - 9
            else:
                consec = 0
        return -1

    res = {
        "scenario": name,
        "blocks": n_blocks,
        "mean_solvetime_s": round(float(st_arr.mean()), 2),
        "median_solvetime_s": round(float(np.median(st_arr)), 2),
        "p95_solvetime_s": round(float(np.percentile(st_arr, 95)), 2),
        "max_solvetime_s": round(float(st_arr.max()), 2),
        "mean_diff_over_ideal": round(float(rat_arr.mean()), 3),
        "min_diff_over_ideal": round(float(rat_arr.min()), 3),
        "max_diff_over_ideal": round(float(rat_arr.max()), 3),
    }
    if name == "spike_10x_then_drop":
        res["stabilize_after_10x_spike_blocks"] = blocks_to_stabilize(100)
        res["stabilize_after_drop_back_blocks"] = blocks_to_stabilize(220)
        res["max_st_after_drop_s"] = round(float(st_arr[220:320].max()), 2)
    elif name == "drop_90pct":
        res["stabilize_after_90pct_drop_blocks"] = blocks_to_stabilize(100)
        res["max_st_after_drop_s"] = round(float(st_arr[100:220].max()), 2)
    return res


def main() -> None:
    emission_a = simulate_emission("A_halving_3yr")
    emission_b = simulate_emission("B_smooth_20pct")

    lwma_results = [
        run_lwma_scenario(
            "stable_1000",
            1000,
            lambda b, h0: h0,
        ),
        run_lwma_scenario(
            "spike_10x_then_drop",
            500,
            lambda b, h0: h0 * 10.0 if 100 <= b < 220 else h0,
        ),
        run_lwma_scenario(
            "drop_90pct",
            400,
            lambda b, h0: h0 * 0.10 if b >= 100 else h0,
        ),
        run_lwma_scenario(
            "timestamp_warp_plus60s",
            600,
            lambda b, h0: h0,
            # Attacker pushes block timestamps +60s into the future (capped by consensus max future drift)
            timestamp_warp_fn=lambda b, t_true, t_prev: t_true + (60.0 if b >= 100 else 0.0),
        ),
    ]

    out = {
        "emission_comparison": [emission_a, emission_b],
        "lwma1_stress_tests": lwma_results,
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
