{ lib
, rustPlatform
, version
, nodejs
, pnpm
, esbuild
, tailwindcss_4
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
      ./build.rs
      # The web app, whose browser bundle the program embeds.
      (lib.fileset.difference ./web (lib.fileset.maybeMissing ./web/dist))
      # The sources, with the schema of the read cache.
      ./src
      (lib.fileset.fileFilter (file: file.hasExt "rs" || file.name == "Cargo.toml") ./music-py)
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  cargoBuildFlags = [ "--package" "music" ];
  nativeBuildInputs = [ nodejs pnpm esbuild tailwindcss_4 ];
  # The JavaScript dependencies are the tarballs of web/vendor, so the bundle builds offline.
  preBuild = ''
    export HOME="$TMPDIR"
    bash web/build.sh
  '';
  # The tests mount a filesystem, so they run in the development shell.
  doCheck = false;
  meta = {
    description = "A music manager with a virtual filesystem";
    mainProgram = "music";
  };
}
