{ lib
, rustPlatform
, version
}:

rustPlatform.buildRustPackage {
  pname = "music";
  version = version;
  # The package and the rest of the Cargo workspace that it is the root of.
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      # The sources, with the schema of the read cache.
      ./src
      (lib.fileset.fileFilter (file: file.hasExt "rs" || file.name == "Cargo.toml") ./music-py)
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  cargoBuildFlags = [ "--package" "music" ];
  # The tests mount a filesystem, so they run in the development shell.
  doCheck = false;
  meta = {
    description = "A music manager with a virtual filesystem";
    mainProgram = "music";
  };
}
