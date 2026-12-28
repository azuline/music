{ lib
, rustPlatform
, version
}:

let
  crate = dir: lib.fileset.fileFilter (file: file.hasExt "rs" || file.name == "Cargo.toml") dir;
in
rustPlatform.buildRustPackage {
  pname = "music";
  version = version;
  # The crate and the rest of the Cargo workspace that it is a member of.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../music-core
      # The schema of the read cache, which music-core includes.
      ../music-py/music/cache.sql
      (crate ../music-py)
      (crate ./.)
      (crate ../music-vfs)
      (crate ../music-watch)
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;
  cargoBuildFlags = [ "--package" "music-cli" ];
  # The tests run in the development shell, against the Python CLI.
  doCheck = false;
  meta.mainProgram = "music";
}
