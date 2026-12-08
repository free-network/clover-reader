#!/usr/bin/env bash
# Rebuilds the contract and delegate WASM the UI embeds (ui/contracts/).
# Contract and delegate keys are hashes of these files: commit them, and
# rebuild only on purpose, since every collection moves to a new key (and
# the delegate to new, empty storage) when they change.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown \
  -p clover-reader-collection-contract -p clover-reader-devices-contract -p clover-reader-delegate
target="${CARGO_TARGET_DIR:-target}"
mkdir -p ui/contracts
for c in clover_reader_collection_contract clover_reader_devices_contract clover_reader_delegate; do
  cp "$target/wasm32-unknown-unknown/release/$c.wasm" "ui/contracts/$c.wasm"
done
ls -la ui/contracts
