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
      # The library, with the schema of the read cache and the version that it includes.
      ../music-core
      ../music-py/music/.version
      (crate ../music-py)
      (crate ./.)
      (crate ../music-vfs)
      (crate ../music-watch)
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;
  cargoBuildFlags = [ "--package" "music-cli" ];
  # The tests mount a filesystem and run the Python test suite, so they run in the development shell.
  doCheck = false;
  meta = {
    description = "A music manager with a virtual filesystem";
    mainProgram = "music";
  };
}
