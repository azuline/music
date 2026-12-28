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
        version = nixpkgs.lib.strings.removeSuffix "\n" (builtins.readFile ./music-py/music/.version);
        py-deps = with python-pin.pkgs; {
          inherit
            # Runtime deps of the Python package.
            appdirs
            tomli-w
            # Dev tools. The tests write their audio files with mutagen.
            mutagen
            mypy
            pytest
            pytest-timeout
            pytest-xdist
            syrupy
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
              ];
            })
          ];
          propagatedBuildInputs = [
            (pkgs.lib.optional pkgs.stdenv.isDarwin pkgs.macfuse-stubs)
          ];
        };
        packages = rec {
          # The `music` program: the command line, the virtual filesystem, and the watcher.
          music = pkgs.callPackage ./music-cli { inherit version; };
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
