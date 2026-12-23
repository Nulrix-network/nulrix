# Security Policy

## Scope and Current Project Status

**Nulrix** (`NLRX` Mainnet / `tNLRX` Testnet-0, [nulrix.org](https://nulrix.org)) is in **Public Testnet-0 (M3.2)**:
- Implemented and bit-exact verified (Rust / Python / CUDA): **TensorHash v1.2** PoW (`9/9` golden vectors), canonical `116`-byte header codec, integer **ASERT (`aserti3-2d`)**, Fair-Launch emission math, zero-cuBLAS CUDA miner, hardened Stratum pool server (`tensorcash_pool`), and non-custodial **Nulrix Wallet v0.2.1** (V7 / ZIP-248 with shielded Ironwood).
- **Testnet-0 scope and audit posture:**
  - Testnet-0 coins (`tNLRX`) have no monetary value, and the chain may be reset before Mainnet.
  - Never reuse a Testnet-0 24-word seed phrase for Mainnet funds.
  - The Zebra fork (`node/zebra`) and Ironwood V7 integration are under public Testnet-0 validation and await an independent security audit before Mainnet launch. Upstream Zcash / Orchard audits do **not** automatically cover Nulrix fork integration.

## Reporting a Vulnerability

Please do **not** open public GitHub issues for suspected PoW shortcuts, consensus splits, header or codec malleability, Stratum DoS, wallet key exposure, or cryptographic flaws.

- **GitHub Security Advisories (preferred):** Use `Security -> Report a vulnerability` at [https://github.com/Nulrix-network/nulrix/security/advisories/new](https://github.com/Nulrix-network/nulrix/security/advisories/new) for private coordinated disclosure.
- **Email:** `security@nulrix.org`
- **Release Artifact Verification:** Release checksum manifests (`SHA256SUMS`) and release tags are signed with the Ed25519 release key in [`RELEASE_SIGNERS`](RELEASE_SIGNERS) (`release@nulrix.org`, fingerprint `SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`), alongside GitHub Build Provenance Attestations:
  ```sh
  ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS
  sha256sum -c SHA256SUMS
  ```
- **PGP Encryption:** A dedicated PGP key for encrypted vulnerability emails will be published in signed GitHub release artifacts ([https://github.com/Nulrix-network/nulrix/releases](https://github.com/Nulrix-network/nulrix/releases)) and at `https://nulrix.org/.well-known/pgp-key.txt` before Mainnet; until then, prefer GitHub Security Advisories for confidential reports.
- **What to include:** Affected component and commit hash, minimal reproduction steps or PoC, and observed vs expected consensus or security behavior.
- **Response target:** Acknowledgment within 48 hours, coordinated disclosure timeline agreed with the reporter, and a public postmortem in `docs/THREAT_MODEL_AND_POSTMORTEMS.md` after fix verification.
- **Bug Bounty (Testnet-0):** Verified security reports on Testnet-0 are eligible under Track C (up to `3,000 NLRX` pool) as published on [testnet.nulrix.org/#rewards](https://testnet.nulrix.org/#rewards).
