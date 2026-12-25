# Maintaining the Cache

The read cache is a SQLite database that replicates the metadata in `music_source_dir`. It exists
solely for performance: reading from SQLite is far faster than reading tags from every audio file.

The read cache has no state of its own. _All_ of its data is derived from the `music_source_dir`.
Every write therefore goes to the source files first, and is followed by a cache update, which
brings the cache back in line with the source directory.

> [!NOTE]
> See [Architecture](./ARCHITECTURE.md) for how the read cache fits into the rest of this project.

# Cache Drift

The cache is updated whenever a change is made through the command line or the virtual filesystem,
so a library that is only modified through these two stays up to date on its own.

A change made directly to the source directory, for example by another tagging program, is not
seen. The cache then still holds the previous state of the source directory. This is called _cache
drift_.

A drifted cache can show outdated metadata or point to files that no longer exist. To fix the
drift, the cache must be updated.

# Updating the Cache

The `music cache update` command updates the cache manually. It finds the files in the source
directory that changed and updates the read cache to match.

For performance, the command only rereads files whose last modified time (mtime) differs from the
one recorded during the previous cache update. Pass the `--force/-f` flag to reread every file.

There are three ways that the cache is updated without running `music cache update` by hand:

1. Every change made through the command line or the virtual filesystem updates the cache for the
   files that it changed.
2. Mounting the virtual filesystem updates the cache for the entire source directory.
3. The `music cache watch` command starts a watcher that listens for changes in the source
   directory and updates the cache whenever a file changes. Run the watcher if you edit the source
   directory with other programs. Stop it with `music cache unwatch`.

The cache update never moves or renames files in the source directory. The only thing that it writes
to the audio files is the release and track IDs of files that do not have them yet.

# Duplicate IDs

Releases and tracks are identified by the IDs stored in the `.rose.{uuid}.toml` datafile and in the
audio tags. Tools that copy or synchronize the source directory can leave behind duplicates, so that
the same ID appears at multiple paths:

1. A release directory with multiple `.rose.{uuid}.toml` datafiles.
2. Multiple release directories with the same release ID.
3. Multiple track files with the same track ID.

In each case, the alphanumerically first path keeps the ID. The other paths are ignored: they are
left out of the cache, and a warning is logged that names the ignored path and the path that kept
the ID. The ignored files are never deleted or modified. To resolve a warning, remove the unwanted
copy from the source directory.

Commands that take a release path fail when given the path of an ignored release directory, instead
of acting on the directory that kept the release ID.

# Cache Resets

The read cache is deleted and rebuilt from scratch when any of the following change:

1. The installed version of this project.
2. A configuration option that affects the contents of the cache.
3. The schema of the cache database.

A full rebuild is reasonably fast, though an order of magnitude slower than a cache update that
finds no changes.

Because the cache holds no state of its own, deleting it loses no data. If the cache ends up in a
bad state that `music cache update --force` does not fix, delete the cache directory and run
`music cache update` to rebuild it. This should not be necessary outside of a bug.
