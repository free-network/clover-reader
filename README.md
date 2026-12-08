# Clover Reader

A feed reader that runs as a Freenet web app. It follows feeds in Freenet
websites, bare feed contracts, and Freebird, River, Radica and asocial
contracts. Follows are grouped in collections: private ones are encrypted with
a key Viso derives from your persona, and public ones anyone can follow.
Design: [DESIGN.md](DESIGN.md).

## On Freenet

- App: `freenet:74GCZ122m8rqodD3NH66jQk6gwYiCQHX9p8H2sfUw2us`, on your node at
  `http://127.0.0.1:7509/v1/contract/web/74GCZ122m8rqodD3NH66jQk6gwYiCQHX9p8H2sfUw2us/`
- freenet-migrate pointer author key (signs nothing else):
  `BLcuxkWf6LxW16AQaUtrESTqispVZfjALN5TmWqn4K6r`

  | `app_id` | pointer contract |
  |---|---|
  | `clover-reader.collection-contract` | `3i6T6igKUYobphxK3RcmXwEvfrJsKeSoMxv1pmMuUaoR` |
  | `clover-reader.delegate` | `9Bpau7GHZbsyXqbSvW5i5iPaakVhitFHXdzQ45Ma9uTN` |

  Resolve them with `freenet_migrate::resolve_app_pointer` to follow upgrades.

Signing in needs a Viso that supports per-app secrets (`key=v1`).

## Building

```sh
nix develop            # dx 0.7.10, wasm-bindgen-cli 0.2.118, deploy-tool, node
cargo test             # core, the contract, the delegate, the pointer tool, the migration guard
scripts/build-wasm.sh  # rebuild ui/contracts/*.wasm: re-keys contracts, see DESIGN.md §5 "Upgrades"
scripts/e2e.sh         # Playwright against a throwaway `freenet local` node
scripts/e2e-network.sh # Playwright, read-only, against your node and the published app
deploy-tool deploy     # publish the UI (deploy.toml; keys in ~/.config/clover-reader)
```

The end-to-end tests use the system's Chrome or Chromium and install
`@playwright/test` into `ui/tests/e2e/node_modules` on first run.

AGPL-3.0-or-later (it builds on viso-auth and viso-core).
