# Clover Reader

A feed reader that runs as a Freenet web app. It follows feeds in Freenet
websites, bare feed contracts, Freebird, River, Radica and asocial contracts,
grouped in private (encrypted) and public collections tied to your Viso
persona. Design: [DESIGN.md](DESIGN.md).

Needs `~/clover-search` next to this repo: the UI uses its `clover-extract`
crate by path.

```sh
nix develop            # dx 0.7.10, wasm-bindgen-cli 0.2.118, deploy-tool
cargo test             # clover-reader-core, the contracts, the delegate
scripts/build-wasm.sh  # rebuild ui/contracts/*.wasm (changes contract keys!)
scripts/e2e.sh         # Playwright against a throwaway `freenet local` node
deploy-tool deploy     # publish the UI to your node (deploy.toml)
```

The end-to-end test uses the system's Chrome or Chromium and installs
`@playwright/test` into `ui/tests/e2e/node_modules` on first run.

AGPL-3.0-or-later (it builds on viso-auth and viso-core).
