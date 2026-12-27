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

## Reloading the Configuration

After you edit the configuration file, run `music fs reload` to apply it to the mounted virtual
filesystem. The filesystem stays mounted: files that are open and writes that are in progress
continue, and the new views, path templates, whitelists, and blacklists are served from the next
request on. Paths that the new configuration no longer serves disappear.

`music fs reload` fails if the configuration file is invalid or `music_source_dir` is not a
directory. The mounted filesystem then keeps its current configuration. The reload happens in the background of the mounted process; if a change to the
configuration invalidates the read cache, the directories fill in again as the cache rebuilds.

Sending the `SIGUSR2` signal to the mounted process does the same as `music fs reload`.

Three options are fixed when the virtual filesystem is mounted. To change `vfs.mount_dir`,
`max_proc`, or `cache_dir`, unmount the virtual filesystem and mount it again.

# Directory Structure

Each top-level directory of the virtual filesystem is a different view of the library. By default, the
views are:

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

You can replace these views with your own. See [Custom Views](#custom-views).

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
(by default, `Artists`, `Genres`, `Descriptors`, and `Labels`) with the `vfs.x_blacklist` and
`vfs.x_whitelist` configuration options. See [Configuration](./CONFIGURATION.md) for how to set a
blacklist or a whitelist.

# Custom Views

The views are configurable. To define your own, add `[[vfs.views]]` entries to the configuration
file:

```toml
# All releases.
[[vfs.views]]
name = "Releases"
entity = "release"

# The artists that have a K-Pop release, and their K-Pop releases.
[[vfs.views]]
name = "K-Pop Artists"
entity = "artist"
matcher = "genre:^K-Pop$"

# All tracks produced by SOPHIE, as a flat list.
[[vfs.views]]
name = "Produced by SOPHIE"
entity = "track"
matcher = "trackartist[producer]:^SOPHIE$"
path_templates.track = "{{ trackartists | artistsfmt }} - {{ tracktitle }}"

# The releases in the Road Trip collage.
[[vfs.views]]
name = "Road Trip"
entity = "release"
matcher = "'collage:^Road Trip$'"

# The tracks in the Gym playlist.
[[vfs.views]]
name = "Gym"
entity = "track"
matcher = "playlist:^Gym$"

[[vfs.views]]
name = "Playlists"
entity = "playlist"
```

As soon as one view is defined, **the configured views replace all of the default views**. To keep
some of the default views, copy them from [Default Views](#default-views). Views appear under their
exact `name`; include a number in it to control how they sort. Run `music fs reload` to apply a
change to the mounted virtual filesystem.

Each view has the following options:

- `name`: The name of the top-level directory. Must be unique.
- `entity`: What the view lists. This sets the shape of the directory tree:

  | `entity`     | Directory tree             |
  | ------------ | -------------------------- |
  | `release`    | `release/track`            |
  | `track`      | `track`                    |
  | `artist`     | `artist/release/track`     |
  | `genre`      | `genre/release/track`      |
  | `descriptor` | `descriptor/release/track` |
  | `label`      | `label/release/track`      |
  | `collage`    | `collage/release/track`    |
  | `playlist`   | `playlist/track`           |

- `matcher`: Optional. Only show what matches this rules engine matcher. See
  [Matchers](#matchers). Not supported for `collage` and `playlist` views, which always list all
  collages or playlists.
- `path_templates.release`, `path_templates.track`, and `path_templates.all_tracks`: Optional. The
  templates for the names in this view. See [Directory & Filename Templates](./TEMPLATES.md) for the
  defaults.

## Matchers

The `matcher` option takes a matcher of the rules engine, such as `genre:^K-Pop$` or
`trackartist[guest]:SOPHIE`. Both release tags and track tags are supported. See
[Improving Your Music Metadata](./METADATA_TOOLS.md#track-matchers) for the syntax.

Matchers can be combined with `and`, `or`, `not`, and parentheses, as in
`genre:^K-Pop$ and not new:^true$`. A matcher that contains whitespace or parentheses must be quoted,
as in `"collage:^Road Trip$" or genre:"Dream Pop"`. See
[Boolean Logic](./METADATA_TOOLS.md#boolean-logic).

A view with a matcher is a filtered version of the same view without one:

- A release is shown if at least one of its tracks matches. Its directory contains all of its tracks.
- An artist, genre, descriptor, or label is shown if at least one of its releases matches. Its
  directory only contains those releases.
- `track` views and `!All Tracks` directories only contain the matching tracks.

A few details to keep in mind:

- An exact genre matcher, like `genre:^Electronic$`, also matches the releases of its child genres
  (e.g. Techno), and releases that have the genre as a secondary genre. Other genre matchers, like
  `genre:Electronic`, only test the primary genres that are tagged on the release.
- Loose tracks are left out of the lists of releases, unless the matcher matches on their release type,
  like `releasetype:^loosetrack$`, or on a collage. A matcher under a `not` does not count. Their tracks still appear in `track` views and `!All Tracks`.
- A view that matches on a collage or playlist does not show position numbers, and is not a way to edit
  the collage or playlist: deleting a release from such a view deletes the release itself. Use a
  `collage` or `playlist` view for that.
- The `vfs.x_blacklist` and `vfs.x_whitelist` options apply to all views. The
  `vfs.hide_x_with_only_new_releases` options only apply to views without a matcher.

## Default Views

These are the views that are used when the configuration file does not define any. Defining them
yourself like this has the same result, so you can use this as a starting point. The one difference is
that the `path_templates.releases_xxx` and `path_templates.loose_tracks` options only apply to the
built-in default views; set `path_templates` on the view instead.

```toml
# The default views.

[[vfs.views]]
name = "1. Releases"
entity = "release"

[[vfs.views]]
name = "1. Releases - New"
entity = "release"
matcher = "new:^true$"

[[vfs.views]]
name = "1. Releases - Favorites"
entity = "release"
matcher = "favorite:^true$"

[[vfs.views]]
name = "1. Releases - Added On"
entity = "release"
path_templates.release = """
[{{ added_at[:10] }}]
{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
{% if favorite %} [FAVORITE]{% endif %}{% if new %} [NEW]{% endif %}
"""

[[vfs.views]]
name = "1. Releases - Released On"
entity = "release"
path_templates.release = """
[{{ originaldate or releasedate or '0000-00-00' }}]
{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
{% if favorite %} [FAVORITE]{% endif %}{% if new %} [NEW]{% endif %}
"""

[[vfs.views]]
name = "2. Artists"
entity = "artist"

[[vfs.views]]
name = "3. Genres"
entity = "genre"

[[vfs.views]]
name = "4. Descriptors"
entity = "descriptor"

[[vfs.views]]
name = "5. Labels"
entity = "label"

[[vfs.views]]
name = "6. Loose Tracks"
entity = "release"
matcher = "releasetype:^loosetrack$"

[[vfs.views]]
name = "7. Collages"
entity = "collage"

[[vfs.views]]
name = "8. Playlists"
entity = "playlist"
```

# Pinning Artists, Genres, Descriptors, and Labels

Favorite artists, genres, descriptors, and labels can be pinned to the top of their view directories
with the `vfs.x_pinned` configuration parameters. The directory name of a pinned entry is prefixed
with `vfs.pinned_prefix` (`!` by default), so that file managers sort it before the unpinned entries. For example, with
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
