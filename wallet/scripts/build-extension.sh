#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
REPO_ROOT="$(cd .. && pwd -P)"
CARGO_PREFIX="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_PREFIX="${RUSTUP_HOME:-$HOME/.rustup}"
export PATH="$CARGO_PREFIX/bin:$HOME/.cargo/bin:$PATH"
export CC_wasm32_unknown_unknown=${CC_wasm32_unknown_unknown:-clang}
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$CARGO_PREFIX=/cargo --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$RUSTUP_PREFIX=/rustup --remap-path-prefix=$REPO_ROOT=/src"
[[ "$(wasm-bindgen --version)" == 'wasm-bindgen 0.2.114' ]]
cargo build --offline --locked -p tensorcash-wallet-core --profile wasm --target wasm32-unknown-unknown --jobs "${CARGO_BUILD_JOBS:-4}"
wasm-bindgen --target web --no-typescript --out-dir chrome-ext/wasm target/wasm32-unknown-unknown/wasm/tensorcash_wallet_core.wasm
node scripts/wasm-e2e.mjs smoke
