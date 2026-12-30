# AGENTS.md

Conventions for working in this repository, derived from its history and existing code. Read
`docs/ARCHITECTURE.md` before making a non-trivial change.

## Commands

All tooling runs inside the Nix dev shell.

```bash
nix develop --command make check      # typecheck + test + lintcheck; run before pushing
nix develop --command make lint       # autoformat: cargo fmt, clippy --fix, ruff, prettier
nix develop --command make build      # build the web bundle, the binary, and music-py/music/_rust.so
nix develop --command make snapshot   # rewrite tests/cli/snapshots after an intended output change
nix develop --command cargo test      # the Rust tests alone; add `--test cli` or a filter to narrow
```

The virtual filesystem tests mount a real FUSE filesystem and need `/dev/fuse`. On macOS, they need
macFUSE with its file system extension enabled, and are skipped when a mount fails.

`make test` runs the Rust tests and then the Python compatibility suite. `make typecheck` and
`make test` run `make build` first, which builds the `music` binary (`target/debug/music`) and the
extension module.

## Layout

Rust is the only implementation; see "Language Choice" in `docs/ARCHITECTURE.md`.

- The root package, `music`, is the library and the one `music` binary. `src/<module>.rs` is a
  module of the library. `src/cli.rs` (with `src/cli/`), `src/virtualfs.rs`, and `src/watcher.rs`
  are the frontends, which are subcommands of the binary. Do not add another crate or binary.
- `src/web.rs` is the server of the web app, behind the default `web` feature: the routes and the
  state that they share. `src/web/` has what they call: the synced units, the writes, the cover
  arts, and the settings of the interface, whose code blocks and knows nothing of HTTP. `web/` is its
  browser application: TypeScript and React, bundled by `web/build.sh` into `web/dist`, which the
  binary embeds and which is not committed. Its dependencies are the tarballs of `web/vendor/`,
  installed offline; to add one, add its tarball and those of its dependencies. It is typechecked
  by `tsc` and linted by `oxlint`; it has no formatter.
  Every control of the interface (a button, a link, a field, a slider, a list, a table, a menu, a
  dialog) is a component of React Aria, never a bare element with handlers and roles of its own.
  The controls are styled in `web/src/ui.tsx`, and the layouts compose them. The styles are the
  utilities of Tailwind, written on the elements; `web/src/app.css` holds only the theme, and takes
  no class for a component.
- `Cargo.toml` is the source of truth for the version (`[workspace.package]`) and the dependencies.
- `music-py/src/<module>.rs` binds the library into the `music._rust` extension module. Declare each
  binding in `music-py/music/_rust.pyi`; `make typecheck` fails if the stub and the module disagree.
- `music-py/music/_types.py` holds the dataclasses that the bindings exchange, and
  `music-py/music/__init__.py` exports the public API. They have no logic of their own; do not add
  any.
- The tests are Rust tests. The only Python test is the compatibility suite of the Python package,
  `music-py/music/public_api_test.py`.

## Architecture rules

- **Source files are the source of truth.** Audio tags, `.rose.{uuid}.toml` datafiles, and the
  `!collages/*.toml` and `!playlists/*.toml` files hold all state. Every write goes to those files
  and is followed by an `update_cache_for_*` call.
- **The read cache is disposable.** It is deterministically derived from the source files and is
  dropped and rebuilt whenever `cache.sql` or a cache-affecting config field changes. There are no
  migrations. Never store state that exists only in the cache.
- **The `cache` module owns SQLite.** Other modules use its read functions; the one exception is the
  rules engine's full-text search query.
- **The `cli`, `virtualfs`, `watcher`, and `web` modules are frontends; the rest is the library.** A
  function that a script could use belongs to the library, and is bound in `music-py` and exported
  from `music`'s `__init__.py`. The library does not depend on a frontend.
- **Take the write lock once per workload.** A function that writes to the source files takes the
  one lock of the library, `write_lock(c)`, at its start and holds it through the cache update that
  follows its writes. The lock is reentrant, so the function can call others that take it.
- **Scans do not write to the cache.** The cache update scans releases in parallel on the global
  Rayon pool and writes through one connection. A tag write returns a `WrittenTrack`; pass it to the
  cache update instead of reading the file again.

## Code conventions

- Functions take `c: &Config` as their first argument.
- Errors the user can cause are the expected errors, which the `music` program prints without a
  backtrace. Define the error at the top of the module that returns it.
- Each module opens with a doc comment that explains what it encapsulates. Comments explain why, not
  what.
- State changes log at `info`; the code is heavily instrumented with `debug` logs.
- Rust is formatted with `cargo fmt` and linted with clippy, with warnings denied. Python is
  formatted with Ruff at line length 120 and typed under `mypy` in strict mode. Markdown is
  formatted with prettier.
- A user-visible change updates `docs/` in the same commit.

## Testing philosophy

Tests run the real thing and assert on what the user would observe. The suite drives real audio
files in `testdata/`, a real SQLite cache, a real FUSE mount, and a real watchdog process. It has no
mocking layer, and that is deliberate: this project's bugs live in the interaction between tags,
files, and the cache, which a stub cannot reproduce.

1. **Assert on outcomes, not on calls.** Run the operation, then read the result back: tags via
   `AudioTags::from_file`, the datafile via `toml`, the cache via the functions of the `cache`
   module or a direct `SELECT`, the mount via plain filesystem calls. Do not assert that a function
   was called, how many times, or in what order.
2. **Never patch Music's own code.** No mocks, spies, fakes, or test-only branches on Music
   functions, methods, or constants. If a behavior can only be observed by patching an internal, it
   is an implementation detail; do not test it.
3. **Stub only what a test cannot drive: the human.** The tests of the CLI type into the prompts and
   set `$EDITOR` to a script. For a library function, pass the interaction in as a parameter (for
   example the editor function), rather than patching it.
4. **Do not test wiring.** A test must be able to fail because the user-visible behavior broke.
   Whether a code path takes a lock, calls a helper, or skips a read is covered by testing the
   primitive once (`test_write_lock`) and the end result everywhere else. If the only way to write the
   test is to restate the implementation, delete the test.
5. **Test in the layer that owns the behavior.** Exhaustive cases live in the unit tests of the
   library module. The CLI, VFS, and watcher tests are walkthroughs that check that the frontend
   reaches the library, and cover what only the frontend does. The Python suite checks only that
   the public API is compatible and reaches the library; do not test behavior there.
6. **Build state through the shared fixtures** of `music::testing`. `TestLibrary::empty()` gives an
   isolated source directory, cache, and mount point. `TestLibrary::new()` adds a copy of
   `testdata/` and a real cache update over it; use it for anything that writes.
   `TestLibrary::seeded()` inserts a fixed set of rows for read-path tests, and
   `TestLibrary::seeded_static()` is the same with fixed paths for snapshots. Add a case to
   `testdata/` or the seed before writing a one-off fixture.
7. **Prefer fewer, denser tests.** One test may walk a whole workflow with a comment per step, as
   `tests/virtualfs.rs` and `tests/watcher.rs` do. Do not add a test per branch for coverage;
   coverage is not measured.
8. **Compare whole values.** Assert equality against the full expected value or list, written out
   literally. Use the snapshots of `tests/cli/snapshots` only for large output (`tests/cli/dump.rs`).
9. **Poll, do not sleep.** For asynchronous behavior, poll with `retry_for` until the expected state
   appears. Give timing assertions slack for slow CI runners.

### Mechanics

- The tests of a library module are its `mod tests`, at the bottom of `src/<module>.rs`.
- The tests of the frontends are the integration tests of `tests/`: `tests/cli/` runs the `music`
  binary, `tests/virtualfs.rs` mounts the virtual filesystem, and `tests/watcher.rs` runs the
  watcher, and `tests/web.rs` serves the web app and makes HTTP requests to it. `tests/common/mod.rs` is their shared harness: `music(&library, &[..])` runs the binary,
  and `mount(&library)` mounts the filesystem for as long as its guard lives.
- Tests are plain functions named `test_<function>_<scenario>`.
- The fixtures of the Python suite live in the root `conftest.py`.
