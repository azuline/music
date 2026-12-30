{
  description = "music";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs { inherit system; };
        python-pin = pkgs.python313;
        version = (fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
        py-deps = with python-pin.pkgs; {
          inherit
            # Runtime deps of the Python package.
            appdirs
            tomli-w
            # Dev tools. `scripts/update_testdata_files.py` writes the audio fixtures with mutagen.
            mutagen
            mypy
            pytest
            pytest-timeout
            pytest-xdist
            ;
        };
        python-with-deps = python-pin.withPackages (_: pkgs.lib.attrsets.mapAttrsToList (a: b: b) py-deps);
      in
      {
        devShells.default = pkgs.mkShell {
          shellHook = ''
            find-up () {
              path=$(pwd)
              while [[ "$path" != "" && ! -e "$path/$1" ]]; do
                path=''${path%/*}
              done
              echo "$path"
            }
            export MUSIC_ROOT="$(find-up flake.nix)"
            export PYTHONPATH="$MUSIC_ROOT/music-py:''${PYTHONPATH:-}"
          '';
          buildInputs = [
            (pkgs.buildEnv {
              name = "music-devshell";
              paths = [
                pkgs.ruff
                pkgs.nodePackages.prettier
                python-with-deps
                pkgs.cargo
                pkgs.rustc
                pkgs.clippy
                pkgs.rustfmt
                # The toolchain of the web app's browser bundle, `web/`. Its JavaScript
                # dependencies are the tarballs of `web/vendor/`.
                pkgs.nodejs
                pkgs.pnpm
                pkgs.esbuild
                pkgs.tailwindcss_4
                pkgs.typescript
                pkgs.oxlint
              ];
            })
          ];
          propagatedBuildInputs = [
            (pkgs.lib.optional pkgs.stdenv.isDarwin pkgs.macfuse-stubs)
          ];
        };
        packages = rec {
          # The `music` program: the command line, the virtual filesystem, and the watcher.
          music = pkgs.callPackage ./. { inherit version; };
          # The Python package for scripting, built as a wheel by maturin.
          music-py = pkgs.callPackage ./music-py { inherit version python-pin py-deps; };
          all = pkgs.buildEnv {
            name = "music-all";
            paths = [
              music
              (python-pin.withPackages (_: [ music-py ]))
            ];
          };
          default = music;
        };
      }
    );
}
