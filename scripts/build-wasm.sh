#!/usr/bin/env bash
# Rebuilds the contract and delegate WASM the UI embeds (ui/contracts/).
# Contract and delegate keys are hashes of these files: commit them, and
# rebuild only on purpose, since every collection moves to a new key (and
# the delegate to new, empty storage) when they change.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown \
  -p rss-collection-contract -p rss-devices-contract -p rss-delegate
target="${CARGO_TARGET_DIR:-target}"
for c in rss_collection_contract rss_devices_contract rss_delegate; do
  cp "$target/wasm32-unknown-unknown/release/$c.wasm" "ui/contracts/$c.wasm"
done
ls -la ui/contracts
