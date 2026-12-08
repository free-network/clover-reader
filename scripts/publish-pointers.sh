#!/usr/bin/env bash
# Publishes Clover Reader's freenet-migrate pointer records (DESIGN.md §5
# "Upgrades"): the current code hash of the collection contract and of the
# delegate, signed by the dedicated author key, so third parties can follow
# upgrades with freenet_migrate::resolve_app_pointer.
#   scripts/publish-pointers.sh <version>
# Each release needs a higher <version>. The key (POINTER_KEY, default
# ~/.config/clover-reader/pointer.key) signs nothing else: keep it offline.
# Needs fdev and curl (the pointer contract is a frozen artifact, fetched by commit).
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION=${1:?usage: scripts/publish-pointers.sh <version>}
KEY=${POINTER_KEY:-$HOME/.config/clover-reader/pointer.key}
POINTER_REV=ff0a300fdc1f23a770c00fcbcee4cdcbc8219cca
POINTER_CODE_HASH=8wnAPaSRY1oYZCz723fdwK6BgzL6q8ozP3buVovXnt6v
tool() { cargo run -q -p clover-reader-pointer -- "$@"; }
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

[ -f "$KEY" ] || { echo "no author key at $KEY (make one: cargo run -p clover-reader-pointer -- keygen $KEY)"; exit 1; }
curl -fsSL "https://raw.githubusercontent.com/freenet/freenet-migrate/$POINTER_REV/contracts/pointer-contract/pointer-v1.wasm" -o "$out/pointer-v1.wasm"
got=$(tool codehash "$out/pointer-v1.wasm")
[ "$got" = "$POINTER_CODE_HASH" ] || { echo "pointer-v1.wasm has code hash $got, expected $POINTER_CODE_HASH"; exit 1; }

for pair in collection-contract:clover_reader_collection_contract delegate:clover_reader_delegate; do
  app_id="clover-reader.${pair%%:*}"
  hash=$(tool codehash "ui/contracts/${pair#*:}.wasm")
  tool sign "$KEY" "$app_id" "$VERSION" "$hash" "$out"
  fdev publish --code "$out/pointer-v1.wasm" --parameters "$out/$app_id.params" contract --state "$out/$app_id.state"
done
