{
  lib,
  pkgs,
  rustPlatform,
  worker-build,
  esbuild,
  lld,
  binaryen,
  # optional workerd config (config.capnp), installed as $out/config.capnp
  configFile ? null,
}:

let
  # worker-build drives wasm-bindgen, whose version must match the wasm-bindgen
  # library Cargo.lock resolves or the generated bindings get rejected; the
  # version is pinned from the lockfile (shared with the devShell)
  wasmBindgen = import ./wasm-bindgen.nix { inherit lib pkgs; };
  wasm-bindgen-cli = wasmBindgen.wasm-bindgen-cli;
in

rustPlatform.buildRustPackage {
  pname = "will-be-done-alerts";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [
    worker-build
    wasm-bindgen-cli
    esbuild
    lld
    binaryen
  ];

  buildPhase = ''
    runHook preBuild
    # worker-build caches its tooling under $HOME; the sandbox has none
    export HOME="$TMPDIR/home"
    export XDG_CACHE_HOME="$HOME/.cache"
    mkdir -p "$HOME"
    # use the nixpkgs tools instead of worker-build's runtime downloads
    export WASM_BINDGEN_BIN=${wasm-bindgen-cli}/bin/wasm-bindgen
    export ESBUILD_BIN=${esbuild}/bin/esbuild
    export WASM_OPT_BIN=${binaryen}/bin/wasm-opt
    worker-build --release
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p $out
    cp -r build/. $out/
    ${lib.optionalString (configFile != null) "cp ${configFile} $out/config.capnp"}
    runHook postInstall
  '';

  doCheck = true;

  meta = {
    description = "A Cloudflare Worker that runs daily at a configurable local time, checks that date's will-be-done daily list, and posts to ntfy only when tasks remain unfinished";
    platforms = lib.platforms.all;
  };
}
