# Browsing the Virtual Filesystem

The virtual filesystem is the primary user interface of this project. It presents the music library
as a directory tree organized by the library's metadata. Because every program can read files, other
programs integrate with the library for free: browse it with a file manager like
[nnn](https://github.com/jarun/nnn) and play it with a media player like [mpv](https://mpv.io/).

# Mounting & Unmounting

Mount the virtual filesystem with the `music fs mount` command. By default, the command starts a
daemon in the background. Pass the `--foreground/-f` flag to run the filesystem in the foreground
instead.

Unmount the virtual filesystem with the `music fs unmount` command. This command calls `umount`, so
it has the same restrictions as `umount`: for example, unmounting fails while the virtual filesystem
is in use.

# Directory Structure

The virtual filesystem has 12 top-level directories. Each one is a different view of the library:

- `1. Releases`
- `1. Releases - New`
- `1. Releases - Favorites`
- `1. Releases - Added On`
- `1. Releases - Released On`
- `2. Artists`
- `3. Genres`
- `4. Descriptors`
- `5. Labels`
- `6. Loose Tracks`
- `7. Collages`
- `8. Playlists`

The names are numbered so that the directories sort in a deliberate order.

Most of the views are self-explanatory. The sections below describe the ones that are not.

## Added On and Released On

These two views list the same releases as `1. Releases`, sorted by date. By default, each release
name is prefixed with the date the release was added to the library (`Added On`) or the date the
release came out (`Released On`), so that a plain `ls` sorts the releases chronologically:

```bash
$ ls -1 "1. Releases - Added On/"
'[2023-10-23] BLACKPINK - 2016. SQUARE ONE - Single'
'[2023-10-25] NewJeans - 2022. Ditto - Single'
```

## Loose Tracks

The Loose Tracks view lists the releases whose release type is `loosetrack`. These releases are
left out of every other view's list of releases. This lets you keep one-off tracks for playlists
without filling the release views with many single-track entries.

Loose tracks can still be added to playlists and collages, and their tracks still appear in the flat
`!All Tracks` directories described below (for example, `1. Releases/!All Tracks`).

## All Tracks

Every release view, every individual artist, genre, descriptor, and label, the Loose Tracks view,
and every collage contains a special `!All Tracks` directory. This directory contains all the tracks
of the releases in that view, flattened into a single directory. Use it to shuffle everything by an
artist or in a genre without descending into each release. For example:

```bash
$ cd $vfs_mount_dir

$ ls -1 "2. Artists/LOOΠΔ/!All Tracks/"
'LOOΠΔ - 2017. Kim Lip - Eclipse.opus'
'LOOΠΔ - 2017. Kim Lip - Twilight.opus'
...

$ mpv --shuffle "3. Genres/K-Pop/!All Tracks/"
```

The names of the tracks in an `!All Tracks` directory are set by the `xxx.all_tracks` path
templates.

# Directory and File Names

Each release has a virtual directory name and each track has a virtual file name. These names differ
from the names in the source directory: they are generated from the audio tags, so they change
whenever the tags change.

The directory and file names are configurable. See [Directory & Filename Templates](./TEMPLATES.md)
for details.

Cover art always appears as `cover.{ext}`, regardless of its filename in the source directory. The
release's `.rose.{uuid}.toml` datafile is also visible in the release's virtual directory.

# Hiding Artists, Genres, Descriptors, and Labels

Individual artists, genres, descriptors, and labels can be hidden from their view directories
(`Artists`, `Genres`, `Descriptors`, and `Labels`) with the `vfs.x_blacklist` and `vfs.x_whitelist`
configuration options. See [Configuration](./CONFIGURATION.md) for how to set a blacklist or a
whitelist.

# Pinning Artists, Genres, Descriptors, and Labels

Favorite artists, genres, descriptors, and labels can be pinned to the top of their view directories
with the `vfs.x_pinned` configuration parameters. The directory name of a pinned entry is prefixed
with `!`, so that file managers sort it before the unpinned entries. For example, with
`vfs.artists_pinned = ["LOOΠΔ"]`:

```bash
$ ls -1 "2. Artists/"
'!LOOΠΔ'
'BLACKPINK'
'NewJeans'
...
```

A pinned entry is only available under its prefixed name. See [Configuration](./CONFIGURATION.md)
for additional documentation.

# Operations

The library can be modified through the virtual filesystem.

Writes to a file in the virtual filesystem are passed through to the underlying source file. Other
operations, such as creating, renaming, and deleting files and directories, are translated into
specific actions on the library. For example, deleting a release's directory deletes the release.

See [Managing Releases](./RELEASES.md) and [Managing Playlists & Collages](./PLAYLISTS_COLLAGES.md)
for the supported virtual filesystem operations.
