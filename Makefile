check: typecheck test lintcheck

# Build the Rust extension module and place it inside the Python package, which is where the dev
# shell's PYTHONPATH finds it. The Nix package builds it with maturin instead. Also build the CLI,
# which the end-to-end tests run as target/debug/music. The CLI embeds the browser bundle of the web
# app, web/dist, so that is built first.
DYLIB_EXT := $(if $(filter Darwin,$(shell uname)),dylib,so)
build:
	web/build.sh
	cargo build --workspace
	cp target/debug/lib_rust.$(DYLIB_EXT) music-py/music/_rust.so.tmp
	mv music-py/music/_rust.so.tmp music-py/music/_rust.so

typecheck: build
	mypy .
	python -m mypy.stubtest music._rust
	cd web && tsc -p .

test: build
	cargo test --workspace
	pytest -n logical .

snapshot: build
	MUSIC_UPDATE_SNAPSHOTS=1 cargo test --test cli

lintcheck:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- --deny warnings
	ruff format --check .
	ruff check .
	prettier --check .
	cd web && oxlint

lint:
	cargo fmt --all
	cargo clippy --workspace --all-targets --fix --allow-dirty --allow-staged -- --deny warnings
	ruff format .
	ruff check --fix .
	prettier --write .

clean:
	git clean -xdf

.PHONY: check build test typecheck snapshot lintcheck lint clean
