# AGENTS.md

Conventions for working in this repository, derived from its history and existing code. Read
`docs/ARCHITECTURE.md` before making a non-trivial change.

## Commands

All tooling runs inside the Nix dev shell.

```bash
nix develop --command make check      # typecheck + test + lintcheck; run before pushing
nix develop --command make lint       # autoformat: cargo fmt, clippy --fix, ruff, prettier
nix develop --command make build      # build the Rust extension module into music-py/music/_rust.so
nix develop --command make snapshot   # regenerate syrupy snapshots after an intended output change
```

The virtual filesystem tests mount a real FUSE filesystem and need `/dev/fuse`. On macOS, they need
macFUSE with its file system extension enabled, and are skipped when a mount fails.

`make test` runs the Rust tests and then the Python suite. `make typecheck` and `make test` run
`make build` first, which builds the `music` binary (`target/debug/music`) and the extension module.

## Layout

Rust is the only implementation; see "Language Choice" in `docs/ARCHITECTURE.md`.

- `music-core/src/<module>.rs` is the library. `music-cli`, `music-vfs`, and `music-watch` are the
  frontends, which build into the `music` binary.
- `music-py/src/<module>.rs` binds the crates into the `music._rust` extension module. Declare each
  binding in `music-py/music/_rust.pyi`; `make typecheck` fails if the stub and the module disagree.
- `music-py/music/<module>.py` holds the dataclasses that the bindings exchange and re-exports the
  functions of `music._rust`. It has no logic of its own; do not add any.
- The exhaustive tests are the Python `*_test.py` files, which drive the library through the `music`
  package and the frontends through the `music` binary. Rust unit tests cover what Python cannot
  observe.
- `testdata/reference` holds what the Python implementation, which this project was first written
  in, reported for the scenarios of the `*_reference_test.py` files. Do not re-record it: a
  difference is a regression unless the change in behavior is intended and documented.

## Architecture rules

- **Source files are the source of truth.** Audio tags, `.rose.{uuid}.toml` datafiles, and the
  `!collages/*.toml` and `!playlists/*.toml` files hold all state. Every write goes to those files
  and is followed by an `update_cache_for_*` call.
- **The read cache is disposable.** It is deterministically derived from the source files and is
  dropped and rebuilt whenever `cache.sql` or a cache-affecting config field changes. There are no
  migrations. Never store state that exists only in the cache.
- **`music.cache` owns SQLite.** Other modules use its read functions; the one exception is the
  rules engine's full-text search query.
- **`music-core` is a library; `music-cli`, `music-vfs`, and `music-watch` are frontends.** A
  function that a script could use belongs to the library, and is bound in `music-py` and exported
  from `music`'s `__init__.py`.
- **Take the write lock once per workload.** A function that writes to the source files takes the
  one lock of the library, `write_lock(c)`, at its start and holds it through the cache update that
  follows its writes. The lock is reentrant, so the function can call others that take it.
- **Scans do not write to the cache.** The cache update scans releases in parallel on the global
  Rayon pool and writes through one connection. A tag write returns a `WrittenTrack`; pass it to the
  cache update instead of reading the file again.

## Code conventions

- Functions take `c: Config` as their first argument. Optional arguments are keyword-only.
- Data is modeled as dataclasses. Types are fully annotated; `mypy` runs in strict mode.
- Errors the user can cause subclass `MusicExpectedError` and are printed without a traceback.
  Everything else subclasses `MusicError`. Define the error class at the top of the module that
  raises it.
- Each module opens with a docstring that explains what it encapsulates. Comments explain why, not
  what.
- Logging uses `logger = logging.getLogger(__name__)`. State changes log at `info`; the code is
  heavily instrumented with `debug` logs.
- Ruff with line length 120. Markdown is formatted with prettier.
- A user-visible change updates `docs/` in the same commit.

## Testing philosophy

Tests run the real thing and assert on what the user would observe. The suite drives real audio
files in `testdata/`, a real SQLite cache, a real FUSE mount, and a real watchdog process. It has no
mocking layer, and that is deliberate: this project's bugs live in the interaction between tags,
files, and the cache, which a stub cannot reproduce.

1. **Assert on outcomes, not on calls.** Run the operation, then read the result back: tags via
   `AudioTags.from_file`, the datafile via `tomllib`, the cache via `music.cache` functions or a
   direct `SELECT`, the mount via plain filesystem calls. Do not assert that a function was called,
   how many times, or in what order.
2. **Never patch Music's own code.** No `monkeypatch`, `mock.patch`, spies, or fakes on Music
   functions, methods, or constants. If a behavior can only be observed by patching an internal, it
   is an implementation detail; do not test it.
3. **Stub only what a test cannot drive: the human.** The tests of the CLI type into the prompts and
   set `$EDITOR` to a script. For a library function, pass the interaction in as a parameter (for
   example `editor_fn`), rather than adding a `monkeypatch`.
4. **Do not test wiring.** A test must be able to fail because the user-visible behavior broke.
   Whether a code path takes a lock, calls a helper, or skips a read is covered by testing the
   primitive once (`test_write_lock`) and the end result everywhere else. If the only way to write the
   test is to restate the implementation, delete the test.
5. **Test in the layer that owns the behavior.** Exhaustive cases live next to the library function
   in `music-py`. The CLI, VFS, and watcher tests are brief walkthroughs that spot-check that the
   frontend reaches the library.
6. **Build state through the shared fixtures.** `config` gives an isolated source directory, cache,
   and mount point. `source_dir` gives a copy of `testdata/` and of a real cache update over it (run
   once per test process); use it for anything that writes. `seeded_cache` inserts a fixed set of rows for read-path tests.
   `static_cache` is the same with fixed paths for snapshots. Add a case to `testdata/` or the seed
   before writing a one-off fixture.
7. **Prefer fewer, denser tests.** One test may walk a whole workflow with a comment per step, as
   `virtualfs_test.py` and `watcher_test.py` do. Do not add a test per branch for coverage; coverage
   is not measured.
8. **Compare whole values.** Assert equality against the full expected dataclass or list, written
   out literally. Use syrupy snapshots only for large JSON output (`cli_dump_test.py`).
9. **Poll, do not sleep.** For asynchronous behavior, loop with `retry_for_sec` until the expected
   state appears. Give timing assertions slack for slow CI runners.

### Mechanics

- The tests of the library are colocated as `*_test.py` beside the modules of `music-py/music`. The
  tests of a frontend are in the `tests` directory of its crate. Shared fixtures live in the root
  `conftest.py`.
- Tests are plain functions named `test_<function>_<scenario>` and typed `-> None`. There are no
  test classes.
- Use `@pytest.mark.usefixtures(...)` when a fixture's value is not used in the test body.
