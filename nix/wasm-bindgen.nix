# wasm-bindgen whose version must match the wasm-bindgen library Cargo.lock
# resolves, or the generated bindings get rejected. Derive it from the lockfile
# so cargo updates keep the pair in sync.
{ lib, pkgs }:

let
  cargoLock = fromTOML (builtins.readFile ../Cargo.lock);
  wasmBindgenVersion =
    (builtins.head (builtins.filter (package: package.name == "wasm-bindgen") cargoLock.package))
    .version;
in
{
  inherit wasmBindgenVersion;
  wasm-bindgen-cli = pkgs."wasm-bindgen-cli_${lib.replaceStrings [ "." ] [ "_" ] wasmBindgenVersion}";
}
