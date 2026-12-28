# Architecture

Data flows through this project in a simple unidirectional loop.

```mermaid
flowchart BT
    S[Source Files]
    C[Read Cache]
    M[Metadata Tooling]
    V[Virtual Filesystem]
    S -->|Populates| C
    M -->|Reads| C
    M -->|Writes| S
    V -->|Writes| S
    V -->|Reads| C
```

1. The source audio files, release datafiles, playlist files, and collage files are the single
   source of truth. All writes are made directly to these source files.
2. The read cache is transient and deterministically derived from the source files. It can always be
   deleted and fully recreated from them. It is updated in response to changes in the source files.
3. The virtual filesystem reads from the read cache for performance. All writes made through the
   virtual filesystem go to the source files, which in turn refreshes the read cache.
4. The metadata tooling reads from the read cache for performance, but always writes to the source
   files directly, which in turn refreshes the read cache.

This architecture guarantees a single source of truth and a single direction for mutations, so the
library and the source files always have the same metadata. If the source files change,
`music cache update` rebuilds the cache so that it fully matches the source files. If
`music cache watch` is running, the cache update happens automatically.

This has some nice consequences:

- External tag editors do not conflict with this project. If an external tool modifies the audio
  tags, those changes are picked up, not overwritten.
- The library is easily synchronized across machines, for example with a tool like Syncthing. As
  long as the source files are in sync, the read caches will match.
- There is no ambiguous conflict resolution between the audio tags and separately stored state,
  because the audio tags _are_ the state. However far the cache drifts from the source files, the
  drift is always resolved by rebuilding the cache.

# Frontends

At its core, this project is a library that manages the state of a music library and exposes
functions for working with it. Three frontends sit on top of the library: a command line interface,
a virtual filesystem, and a watcher that updates the cache when the source directory changes. The
frontends consume the library but are not part of it. This is visible in the package structure:
`music` is the library, and `music_cli`, `music_vfs`, and `music_watch` are the frontends.

Other frontends can be built on top of the `music` library, such as an `mpd` daemon or a `subsonic`
API.

# Release & Track Identifiers

Each release and track is assigned a stable UUID that identifies it. The UUIDs are also used to
track membership in collages and playlists.

These UUIDs are persisted to the source files:

- Each release has a `.rose.{uuid}.toml` datafile, which stores release-level state, such as whether
  the release is new. The UUID is in the filename instead of the file contents for performance: the
  UUID can be collected with a `readdir` call instead of an expensive file read. The release UUID is
  also written to the nonstandard `rosereleaseid` audio tag of each track, which makes the release
  robust to partial data loss and race conditions.
- Each track has a nonstandard `roseid` audio tag that contains the track UUID.

Therefore, provided that other programs do not erase the UUIDs, releases and tracks are identified
correctly across arbitrarily drastic directory renames, file renames, and tag changes. Nothing
depends on the filenames or tags in the source directory remaining static; the source directory can
be freely modified. The only constraint is that each release must be a directory in the root of the
`music_source_dir`.

# Virtual Filesystem

The virtual filesystem is built on the `llfuse` library. `llfuse` is a fairly low-level FUSE
library, which leaves us to work with system-level concepts such as inodes.

Though these concepts have much to do with filesystems, they have little to do with music. The
virtual filesystem code is therefore split into two main layers:

1. `MusicLogicalCore`: The domain logic, exposed as syscall-like functions at a higher semantic
   level. It works with virtual paths and knows nothing about inodes.
2. `VirtualFS`: A wrapper around `MusicLogicalCore` that translates the FUSE syscalls into calls to
   the logical core, manages inodes, caches for performance, and "lies" a little so that user tools
   work transparently.

The module contains a few other supporting classes as well. Because the `llfuse` interface is object
oriented, the entire virtual filesystem module is organized as objects, and favors composition over
inheritance.

## Reloading the Configuration

A mounted virtual filesystem reloads its configuration without remounting. The mounting process
records itself as a file named after its PID in `{cache_dir}/vfs-pids/` and holds an exclusive lock
on that file while it is mounted, which tells a live mount apart from a stale record. `music fs
reload` sends `SIGUSR2` to every live record.

The mounted process blocks `SIGUSR2` in all threads and consumes it in a dedicated thread. That
thread parses and validates the configuration file, and on failure keeps the current configuration.
It then invalidates the read cache if needed and swaps the configuration in `VirtualFS`, both while
holding the `llfuse` global lock. Every FUSE
request handler runs under that lock, so the swap happens between two requests. The swap rebuilds
everything derived from the configuration (virtual names, whitelists and blacklists, attribute
caches) and keeps inodes, open file handles, and ghost files, so operations that span several
requests continue. Afterwards the thread invalidates the directory entries that the kernel has
cached and updates the read cache.

## Ghost Files

Some operations break the conventional expectations of a filesystem. Most still behave _decently_,
but the following two diverge heavily:

1. Adding a release to a collage
2. Adding a track to a playlist

A release is added to a collage by copying its directory into the collage, as with `cp -r`. The
release is identified by the `.rose.{uuid}.toml` datafile among the copied files: when that file is
created in the new directory, the write is translated into an `add_release_to_collage` call.
Afterwards, the release is in the collage, and its tracks appear inside the directory on their own,
since that directory is simply the release.

`cp -r`, however, expects an ordinary filesystem: it creates the directory with `mkdir`, then
creates and writes every file of the release into it, including the audio files. None of those
writes should reach the library, yet all of them must succeed, or `cp` errors. It is quite nice when
basic tools work without erroring!

Thus, "ghost files." To keep tools like `cp` happy, the `VirtualFS` layer pretends that files exist
(or do not exist) for 5 seconds after one of the above two operations. For collages, it pretends
that the directory created by `mkdir` exists and is empty for 5 seconds, and redirects every write
into that directory to `/dev/null`, except for the creation of the datafile.

For playlists, the problem is that the copied file vanishes as soon as its file handle is released:
the track then appears in the playlist under its own virtual name. A command like
`cp --preserve=mode`, which replicates file attributes after releasing the file, fails.

So for playlists, the `VirtualFS` layer pretends that the written file still exists for 5 seconds
after the write. `cp --preserve=mode` can then replicate its attributes onto the ghost file and exit
without errors.

# Rules Engine

The rules engine has two subsystems: the DSL and the rule executor. This section covers the
performance of the rule executor.

The naive implementation searches the SQLite database with `LIKE` queries, which is not performant.
Regex is even less so, which is why matchers do not support regex (though actions do).

Instead, all tags are indexed into SQLite's Full Text Search (FTS). Every character in a tag is
treated as a word, which grants substring search at the expense of a read cache that is twice as
large. Note that this is _not_ the typical way to use an FTS engine: words are typically words, not
individual characters.

However, FTS does not care about ordering, so a search query like `Rose` would also match the
substring `esoR`. This leads to false positives, so the results of the FTS query go through an
additional, fully accurate filtering step in Python. The Python filter is not performant enough to
run on the whole library, but it is efficient enough to run on the subset returned by the FTS query.

In a brief test, the FTS implementation was around a hundred times faster than the naive `LIKE`
query. Queries that took multiple seconds with `LIKE` completed in tens of milliseconds with FTS.

# Read Cache

The read cache fully encapsulates the SQLite database. Other modules do not read from the SQLite
database directly; they use the higher-level read functions of the cache module. The exceptions are
the rules engine's full text search query and the tests, which do query the database directly.

The cache update is optimized to minimize the number of disk accesses, as it is a hot path and quite
expensive if implemented poorly. The update first pulls all relevant cached data from SQLite. Each
cached track stores the mtime of its file during the previous cache update. The update checks
whether any files have changed with `readdir` and `stat` calls, and only reads a file if its mtime
has changed. Throughout the update, it takes note of the changes to apply, and at the end it batches
the writes into a few large SQL queries.

The cache update is also parallelizable, so the work is sharded across multiple processes when 50
or more releases need to be updated.

# Logging

Logs are written to stderr. Logs are also written to disk: to
`${XDG_STATE_HOME:-$HOME/.local/state}/music/music.log` on Linux and `~/Library/Logs/music/music.log` on
MacOS. The log file rotates once it reaches 20MB. The previous 10 rotations are kept; all older
rotations are deleted.

Debug logging can be turned on with the `--verbose/-v` option. The code is heavily instrumented with
debug logging. If you stumble upon a bug that you can reproduce, reproduce it with debug logging
enabled.

The virtual filesystem tests run across multiple processes, so pytest does not display some of
their logs. By default, no logging handler is registered in tests, since pytest registers its own.
Run the tests with `LOG_TEST=1` to attach this project's logging handler, which prints the debug
logs from the other processes on failure.

# Language Choice

Python was chosen to make this a quick project, but it is ultimately too slow for a virtual
filesystem. The library is therefore being ported to Rust incrementally, while its Python API stays
as it is.

The repository is a Cargo workspace whose crates sit next to the Python packages of the same name:

- `music-core` is the library. Each of its modules is the port of the Python module of the same name
  in `music-py/music`.
- `music-py` binds `music-core` into the Python extension module `music._rust` with PyO3. Maturin
  builds it into the `music` wheel.
- `music-cli` is the command line interface: the `music` binary. Its modules are the ports of the
  modules of the Python package `music_cli` next to it.
- `music-vfs` and `music-watch` are the other two frontends. They are placeholders until they are
  ported; the Python frontends remain the ones in use.

A function is switched to its port by decorating its Python implementation with `@ported`, which
replaces it with the function of the same name in `music._rust`. Callers and the public exports of
`music` do not change. The Python implementation stays in place: setting the environment variable
`MUSIC_IMPL=python` selects it instead, and the test suite runs once on each implementation so that
the two cannot diverge. Functions that are not ported yet always run in Python.

The error classes, `MusicDate` and `MusicDateRange`, the genre hierarchy, the parsing of the
configuration file, and path templates are ported. Ported classes are Rust types: the errors are
real Python exception classes that keep the module and base classes of their Python definitions.
The path templates are rendered by MiniJinja in Rust and by Jinja2 in Python; the default templates
only use what the two have in common.

The read cache is ported: the cache update, the locks, and the read queries of `music.cache` run on
rusqlite, with a bundled SQLite. The cache database is the same in the two implementations, row for
row, and so are the hashes that invalidate it, so switching between them does not rebuild the cache.
`Release`, `Track`, and the other dataclasses of the cache remain Python classes, which the port
constructs. In Rust, the batches of a parallel cache update are threads of a Rayon pool rather than
processes, and a list of IDs is bound to a query as one `rarray` parameter, so a query has the same
number of parameters however large the library is.

The command line interface is ported: `music` is a Rust binary that parses its command line with
clap. Its commands, options, exit codes, and output are those of the Python CLI, down to the bytes
of the JSON that it prints, and the test suite runs the same command lines in the two to keep it
so. Errors that the user can cause are still printed under the names that they have in the Python
library, such as `music.releases.ReleaseDoesNotExistError`. Only the messages for a command line
that does not parse are clap's own.

The virtual filesystem and the watcher are ported: `music-vfs/src/virtualfs.rs` serves the mount
with `fuser`, and `music-watch/src/watcher.rs` watches the source directory with `notify`. Each
mirrors the Python module next to it. The virtual filesystem holds no tree of the library in memory:
as in Python, every operation reads the cache, behind the same short-lived caches. A daemonized
`fs mount` or `cache watch` starts the same command line as a new background process, as a process
with threads cannot safely fork. `VirtualFS`, `mount_virtualfs`, `reload_virtualfs`,
`unmount_virtualfs`, `validate_virtualfs_config`, and `start_watchdog` are bound in `music._rust`
like the library functions, so the virtual filesystem and watcher tests run on both
implementations.
