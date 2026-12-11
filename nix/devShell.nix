{
  lib,
  pkgs,
  mkShell,
  rustc,
  cargo,
  rust-analyzer,
  rustfmt,
  clippy,
  wrangler,
  worker-build,
  esbuild,
  lld,
  binaryen,
}:

let
  # same pinned wasm-bindgen as `nix/package.nix`, so `wrangler deploy` from the
  # shell doesn't fall back to worker-build's version-matched-at-runtime
  # downloads
  wasmBindgen = import ./wasm-bindgen.nix { inherit lib pkgs; };
in

mkShell {
  packages = [
    rustc
    cargo
    rust-analyzer
    rustfmt
    clippy
    wrangler
    worker-build
    wasmBindgen.wasm-bindgen-cli
    esbuild
    lld
    binaryen
  ];

  shellHook = ''
    echo -e "\nwill-be-done-alerts dev shell\n"

    # use the pinned nixpkgs tools instead of worker-build's runtime downloads
    export WASM_BINDGEN_BIN=${wasmBindgen.wasm-bindgen-cli}/bin/wasm-bindgen
    export ESBUILD_BIN=${pkgs.esbuild}/bin/esbuild
    export WASM_OPT_BIN=${pkgs.binaryen}/bin/wasm-opt

    echo -e "┌──────────┬─────────────────────┐"
    echo -e "│ Check    │ cargo check         │"
    echo -e "│ Test     │ cargo test          │"
    echo -e "│ Clippy   │ cargo clippy        │"
    echo -e "│ Format   │ cargo fmt           │"
    echo -e "│ Build    │ worker-build        │"
    echo -e "│ Deploy   │ wrangler deploy     │"
    echo -e "│ Nix build│ nix build           │"
    echo -e "└──────────┴─────────────────────┘"
  '';
}
