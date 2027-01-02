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
functions for working with it. Four frontends sit on top of the library: a command line interface,
a virtual filesystem, a watcher that updates the cache when the source directory changes, and a web
app. The frontends consume the library but are not part of it. The library and the four frontends
are modules of one Rust package, which builds one program, `music`: each frontend is a subcommand of it.

Other frontends can be built on top of the library, such as an `mpd` daemon or a `subsonic` API,
either in Rust on the `music` crate or in Python on the `music` package.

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

The virtual filesystem is built on the `fuser` library. `fuser` is a fairly low-level FUSE
library, which leaves us to work with system-level concepts such as inodes.

Though these concepts have much to do with filesystems, they have little to do with music. The
virtual filesystem code is therefore split into two main layers:

1. `MusicLogicalCore`: The domain logic, exposed as syscall-like functions at a higher semantic
   level. It works with virtual paths and knows nothing about inodes.
2. `VirtualFS`: A wrapper around `MusicLogicalCore` that translates the FUSE syscalls into calls to
   the logical core, manages inodes, caches for performance, and "lies" a little so that user tools
   work transparently.

The module contains a few other supporting types as well. The virtual filesystem module is organized
as objects that own one another, and favors composition over inheritance.

## Reloading the Configuration

A mounted virtual filesystem reloads its configuration without remounting. The mounting process
records itself as a file named after its PID in `{cache_dir}/vfs-pids/` and holds an exclusive lock
on that file while it is mounted, which tells a live mount apart from a stale record. `music fs
reload` sends `SIGUSR2` to every live record.

The mounted process blocks `SIGUSR2` in all threads and consumes it in a dedicated thread. That
thread parses and validates the configuration file, and on failure keeps the current configuration.
It then invalidates the read cache if needed and swaps the configuration in `VirtualFS`, both while
holding the lock of the filesystem. Every FUSE request handler runs under that lock, so the swap happens between two requests. The swap rebuilds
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

# Web App

The web app is a server, the `web` module, and a browser application, `web/`. The server is behind
the `web` Cargo feature, which is on by default. The browser application is built into `web/dist`
by `make build`, and the program embeds it, so the program remains one file.

The server holds no state of its own. It derives everything that it serves from the read cache and
the configuration, and every write goes through the same library functions as the command line and
the virtual filesystem. The library is blocking, so the server calls it on Tokio's blocking pool.

## Synchronization

The browser keeps a full copy of the metadata of the library, and reads only that copy. The server
splits the library into units: each release, each track, each collage, each playlist, each view,
and the interface settings. Each unit has a hash of its content.

- `GET /api/snapshot` returns every unit. A browser with no copy starts from it.
- `GET /api/manifest` returns the key and the hash of every unit. The browser compares it against
  its copy and fetches the units that differ with `POST /api/units`.
- `GET /api/events` is a stream of server-sent events that names the units that changed. The events
  are hints: the browser reconciles against the manifest whenever the stream reconnects, so a missed
  event is repaired.

The server notices changes that other programs make by polling the version of the read cache, so a
write from the command line, the virtual filesystem, or the watcher reaches the browser too. The
read cache has the path of a cover and not its contents, so the server also polls the cover files
for a cover that was replaced by another file of the same name.

Cover art is not part of the units; a unit only carries the version of its cover, a hash of the
path, the modification time, and the size of the file. Covers are served by the ID of the release or
the name of the playlist. A request with the current version of the cover in its URL (`?v=`) is
cached forever by the browser; a request without it, or with an older version, is answered with the
current cover and `Cache-Control: no-cache`. Thumbnails of 64 and 512 pixels are generated on first request and kept in
`{cache_dir}/web-thumbnails/`, which is as disposable as the read cache.

In the browser, the copy is persisted in IndexedDB. Of the open tabs, one is the leader, chosen
with a Web Lock: it holds the event stream, writes to IndexedDB, and sends the writes. The other
tabs follow it over a `BroadcastChannel`. The copy is a set of immutable maps, one per kind of unit,
and a component subscribes to the one unit or the one kind that it shows, so a change rerenders only
what shows it.

## Writes

A write is applied to the browser's copy at once, and is appended to an outbox, which is persisted
too. The leader sends the outbox in order, one write at a time. A write that fails to reach the
server, or that the server cannot take the write lock for (`503`), is sent again. A write that the
server refuses is reverted in the browser and kept with its error, to be applied again or dismissed.
So is a write whose answer the browser cannot read, so that it does not hold up the ones after it.
When IndexedDB refuses to store something, over the quota for one, the tab goes on from its memory.

The interface settings are the `[web.ui]` table of the configuration file. The server edits the
file with `toml_edit`, which keeps the comments and the formatting, validates the result as a
configuration, and replaces the file atomically while holding the write lock. `[web.ui]` does not
affect the read cache, so such a write does not rebuild it. Other options that were edited in the
file since the server read it wait for `music web reload`.

## Security

The web app has no login. It listens on `127.0.0.1` unless configured otherwise, and is meant to be
exposed only on a private network. A page of another website must not be able to write to the
library through the user's browser, so a request that writes must carry an `Origin` header that
matches its `Host` header, and when `web.allowed_hosts` is set, a request to any other `Host` is
refused, which defeats DNS rebinding. Audio and covers are addressed by ID, never by path.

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
additional, fully accurate filtering step in memory. That filter is not performant enough to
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

The cache update is also parallel. The releases are scanned on a pool of `max_proc` threads, which
only read: they `stat` the files, parse the changed ones, and send the rows to write to one writer.
The writer holds the only connection that writes, and commits thousands of rows per transaction. The
full text search index of a row is only rewritten when a searchable field of the row changed.

## Writes

The library has one write lock: an `flock` on `{cache_dir}/write.lock`. Every function that writes
to the source files takes it once, at its start, and holds it until the read cache reflects its
writes. Writes are rare and short, so they simply take turns: a second writer waits for the first.
The kernel releases the lock of a process that dies, so there is no timeout and no stale lock.
Readers never take the lock. They read the SQLite database, which is in WAL mode, while a writer
writes.

A function that writes tags does not read the files back to update the cache. Each write returns
the tags that it wrote and the mtime of the file after the write, and the cache is updated from
those. The files that someone else changed are found by the cache update, by their mtimes.

Tags are written in place where the file has room for them: into the `PADDING` block of a FLAC
file, the padding of an ID3v2 tag, or the `free` atom that follows the `ilst` atom of an M4A file.
The audio is then not rewritten, so the cost of a tag edit does not depend on the size of the file.
When the tags outgrow their room, the file is rewritten once, with new padding for the next edits.
Reads are likewise bounded: the first 128KB of a file are read at once, which holds the tags of
almost every file, and the rest is only read if the tags or cover art extend past them.

# Logging

The `music` program writes its logs to stderr. A daemonized virtual filesystem or watcher has no
terminal, so run it in the foreground (`--foreground`) to see its logs.

Debug logging can be turned on with the `--verbose/-v` option. The code is heavily instrumented with
debug logging. If you stumble upon a bug that you can reproduce, reproduce it with debug logging
enabled.

A Python script that calls `initialize_logging` receives the logs of the library through the
`logging` module. With `output="file"`, they are written to
`${XDG_STATE_HOME:-$HOME/.local/state}/music/music.log` on Linux and `~/Library/Logs/music/music.log` on
MacOS. The log file rotates once it reaches 20MB, and the previous 10 rotations are kept.

# Language Choice

This project was first written in Python, to make it a quick project, but Python is ultimately too
slow for a virtual filesystem. It has since been rewritten in Rust. Rust is the only implementation:
there is no Python runtime behind the `music` program.

The repository is a Cargo workspace of two packages:

- `music`, at the root, is the library and the `music` binary. The modules of the library read and
  write the tags with `lofty`, keep the read cache with `rusqlite` and a bundled SQLite, and render
  the path templates with MiniJinja. The `cli` module parses the command line with clap, the
  `virtualfs` module serves the mount with `fuser`, and the `watcher` module watches the source
  directory with `notify`.
- `music-py` binds the library into the Python extension module `music._rust` with PyO3. Maturin
  builds it, with the Python package around it, into the `music` wheel.

The version of the project is the version of the workspace in `Cargo.toml`.

The parallel cache update and the parallel tag writes run on the global Rayon pool. A list of IDs is bound to a query
as one `rarray` parameter, so a query has the same number of parameters however large the library
is. The virtual filesystem holds no tree of the library in memory: every operation reads the cache,
behind short-lived caches. A daemonized `fs mount` or `cache watch` starts the same command line as
a new background process, as a process with threads cannot safely fork.

## Python Package

The `music` Python package exists for scripting. It is a thin layer over `music._rust`:

- The functions and the errors are those of the Rust library. `music/__init__.py` exports them, and
  `music/_rust.pyi` declares their types; `mypy.stubtest` checks the stubs against the module.
- The values that the functions exchange, such as `Config`, `Release`, `Track`, `AudioTags`, and
  `Rule`, are Python dataclasses in `music/_types.py`, which the bindings construct and read. `MusicDate` and
  `MusicDateRange` are Rust types.
- `VirtualFS`, `mount_virtualfs`, `reload_virtualfs`, `unmount_virtualfs`,
  `validate_virtualfs_config`, and `start_watchdog` are bound like the library functions, so a
  script can mount the virtual filesystem and watch the source directory too.

The public API is what `music/__init__.py` exports: the package has no public submodules. The errors
of the library are printed by the `music` program under the name of the module that raises them,
such as `music.releases.ReleaseDoesNotExistError`.

The tests of the behavior are Rust tests: unit tests beside each module of the library, and
integration tests in `tests/` that run the `music` binary, mount the virtual filesystem, and run the
watcher. The Python package has a compatibility suite, `music-py/music/public_api_test.py`, which
checks that the public API is the one that scripts were written against
(`testdata/public-api.json`) and that it reaches the Rust library.
