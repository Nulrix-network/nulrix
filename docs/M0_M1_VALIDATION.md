# M0–M1 functional verification

This snapshot contains the Rust reference and local Stratum pool, CUDA benchmark/miner and Stratum client, consensus fixtures and independent verifiers. It is not a security audit or network release.

- TensorHash v1.2 fixture: 9/9 GPU/Rust vectors on four farm cards in the separate `bench-v1.2-hive-20261220` run; that tag records the actual measured binary, not the later Stratum build.
- M0.4: independent Python matches 25/25 ASERT cases and 5/5 canonical headers; all 9 malformed compact encodings rejected.
- M1: 30/30 Rust tests, including five Stratum tests. Native CUDA builds for `sm_70/75/86/89` reported zero stack and zero spills. The V100 local end-to-end run accepted 10 shares and found five blocks; loopback framing, token, worker, nonce-prefix, and bind guards were checked.
- ASERT restart follow-up: a V100 found four blocks and submitted 20 accepted shares. The before/after `/stats` counters were `height=5`, `blocks_found=4`, `accepted_shares=20`, `block_diff=1064896`. The journal recorded one anchor and `next_block_diff` on all four block records; the next-job difficulty was preserved on replay. The temporary journal was removed.
