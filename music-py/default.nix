{ lib
, rustPlatform
, python-pin
, version
, py-deps
}:

let
  crate = dir: lib.fileset.fileFilter (file: file.hasExt "rs" || file.name == "Cargo.toml") dir;
in
python-pin.pkgs.buildPythonPackage {
  pname = "music";
  version = version;
  # The Python package and the Cargo workspace that its Rust extension module is built from.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../music-core
      ./.
      (crate ../music-cli)
      (crate ../music-vfs)
      (crate ../music-watch)
    ];
  };
  pyproject = true;
  # Where maturin finds pyproject.toml.
  buildAndTestSubdir = "music-py";
  cargoDeps = rustPlatform.importCargoLock { lockFile = ../Cargo.lock; };
  nativeBuildInputs = [
    rustPlatform.cargoSetupHook
    rustPlatform.maturinBuildHook
  ];
  propagatedBuildInputs = [
    py-deps.appdirs
    py-deps.click
    py-deps.jinja2
    py-deps.mutagen
    py-deps.llfuse
    py-deps.send2trash
    py-deps.tomli-w
    py-deps.uuid6
  ];
  doCheck = false;
  # Importing music creates its config directory.
  postFixup = "export HOME=$TMPDIR";
  pythonImportsCheck = [ "music" "music._rust" ];
}
