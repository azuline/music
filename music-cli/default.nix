{ lib
, rustPlatform
, makeWrapper
, python-pin
, version
, py-deps
, music-py
, music-vfs
, music-watch
}:

let
  crate = dir: lib.fileset.fileFilter (file: file.hasExt "rs" || file.name == "Cargo.toml") dir;
  # The Python CLI. The Rust CLI runs the commands that are not ported yet in it: those of the
  # virtual filesystem and of the watcher.
  music-cli-py = python-pin.pkgs.buildPythonPackage {
    pname = "music-cli";
    version = version;
    src = ./.;
    pyproject = true;
    build-system = [ py-deps.setuptools ];
    propagatedBuildInputs = [
      music-py
      music-vfs
      music-watch
      py-deps.click
    ];
    doCheck = false;
  };
  python = python-pin.withPackages (_: [ music-cli-py ]);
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
  nativeBuildInputs = [ makeWrapper ];
  # The tests run in the development shell, against the Python CLI.
  doCheck = false;
  postInstall = ''
    wrapProgram $out/bin/music --set-default MUSIC_PYTHON ${python}/bin/python
  '';
  meta.mainProgram = "music";
}
