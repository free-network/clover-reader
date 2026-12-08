{
  description = "clover-reader - a feed reader on Freenet";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
    freenet-shared = {
      url = "github:free-network/freenet-shared";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { nixpkgs, rust-overlay, flake-utils, freenet-shared, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; overlays = [ (import rust-overlay) ]; };
        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustfmt" ];
          targets = [ "wasm32-unknown-unknown" ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          buildInputs = with pkgs; [
            rustToolchain
            # keep in step with `dioxus` in ui/Cargo.toml
            dioxus-cli
            # dx refuses to build unless this matches `wasm-bindgen` in Cargo.lock
            wasm-bindgen-cli_0_2_118
            binaryen
            pkg-config
            # deploy-tool
            freenet-shared.packages.${system}.default
            # scripts/e2e.sh
            nodejs
          ];
          RUST_SRC_PATH = "${rustToolchain}/lib/rustlib/src/rust/library";
          # sccache stalls builds on this setup
          RUSTC_WRAPPER = "";
        };
      });
}
