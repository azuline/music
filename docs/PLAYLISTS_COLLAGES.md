# Managing Playlists & Collages

A collage is an ordered list of releases, and a playlist is an ordered list of tracks. This document
covers both together, because apart from what they contain, they work in almost the same way.

# Storage Format

Collages and playlists are stored in the source directory, in the `!collages` and `!playlists`
directories, respectively. Each collage and playlist is a single `.toml` file.

For example:

```
source/
├── !collages
│   └── Road Trip.toml
└── !playlists
    └── Shower.toml
```

The contents of a collage's `.toml` file look like:

```toml

[[releases]]
uuid = "018b268e-ef68-7180-a01e-19bc3fdf970e"
description_meta = "BLACKPINK - 2016. SQUARE TWO - Single"

[[releases]]
uuid = "018b4ff1-acdf-7ff1-bcd6-67757aea0fed"
description_meta = "LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
```

And the contents of a playlist's `.toml` file look like:

```toml
[[tracks]]
uuid = "018b6514-6fb7-7cc6-9d23-8eaf0b1beee8"
description_meta = "LOOΠΔ ODD EYE CIRCLE - Chaotic.opus"

[[tracks]]
uuid = "018b6514-72e7-7321-832d-1a524dbf1a3b"
description_meta = "BLACKPINK - PLAYING WITH FIRE.opus"
```

Each entry refers to a release or track by its UUID. Since a UUID means nothing to a reader, each
entry also has a `description_meta` field, which holds the virtual directory or file name of the
release or track. The cache update keeps the `description_meta` fields up to date.

The order of the entries is the order of the releases or tracks in the collage or playlist.

A playlist can also have cover art, which is stored next to the playlist as
`{playlist_name}.{image_ext}`. For example, the cover art of `Shower.toml` is `Shower.jpg` (or
`Shower.png`). The file extensions that are treated as images are set by the `valid_art_exts`
option. See [Configuration](./CONFIGURATION.md).

> [!NOTE]
> When a release or track is deleted from the source directory, it is not removed from the collages
> and playlists that it belongs to. Its entry is instead flagged as "missing," which hides it from
> the virtual filesystem. If the release or track later returns to the source directory, the flag is
> removed, and the release or track regains its position in the collage or playlist.
>
> This is because a missing release or track may be only temporarily missing. For example, a file
> may be deleted by a tool like Syncthing and then added back later.

# Printing Metadata

Collage and playlist metadata can be printed as JSON from the command line, for use in scripts and
for composing your own commands. There are four commands:

```
$ music collages print 'Collage Name'
$ music collages print-all
$ music playlists print 'Playlist Name'
$ music playlists print-all
```

The `print` commands print a single JSON object that represents one collage or playlist. The
`print-all` commands print an array of JSON objects, one per collage or playlist.

# Operations

Editing the `.toml` files by hand is tedious, so collages and playlists are managed through the
command line and the virtual filesystem. The rest of this document demonstrates the supported
operations.

> [!NOTE]
> Commands accept a collage or playlist as either its name or its path. The path may be that of the
> source `.toml` file or that of the virtual directory.

For example, the following commands are equivalent:

```bash
$ music collages print "Long Flight"
$ music collages print "$music_source_dir/!collages/Long Flight.toml"
$ music collages print "$vfs_mount_dir/7. Collages/Long Flight"
```

## Creating a Collage/Playlist

Command line:

```bash
$ music collages create "Morning"
[17:51:22] INFO: Creating collage Morning in source directory
[17:51:22] INFO: Updating cache for collage Morning

$ music playlists create "Evening"
[17:51:47] INFO: Creating playlist Evening in source directory
[17:51:47] INFO: Updating cache for playlist Evening
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ mkdir "7. Collages/Morning"

$ tree "7. Collages/"
7. Collages/
├── Morning/...
└── Road Trip/...

$ mkdir "8. Playlists/Evening"

$ tree "8. Playlists/"
8. Playlists/
├── Evening/...
└── Shower/...
```

## Adding a Release/Track

Command line:

_Releases and tracks can be added by UUID or by path, in either the source directory or the virtual
filesystem._

```bash
$ cd $vfs_mount_dir

$ music collages add-release "Morning" "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
[17:59:38] INFO: Added release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP to collage Morning
[17:59:38] INFO: Updating cache for collage Morning

$ music collages add-release "Morning" "018b268e-ef68-7180-a01e-19bc3fdf970e"
[17:59:44] INFO: Added release BLACKPINK - 2016. SQUARE TWO - Single to collage Morning
[17:59:44] INFO: Updating cache for collage Morning

$ music playlists add-track "Morning" "1. Releases/NewJeans - 2022. Ditto - Single/01. NewJeans - Ditto.opus"
[18:02:10] INFO: Added track NewJeans - Ditto.opus to playlist Evening
[18:02:10] INFO: Updating cache for playlist Evening

$ music playlists add-track "Evening" "018b6514-6fb7-7cc6-9d23-8eaf0b1beee8"
[18:02:21] INFO: Added track LOOΠΔ ODD EYE CIRCLE - Chaotic.opus to playlist Evening
[18:02:21] INFO: Updating cache for playlist Evening
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ cp -r "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP" "7. Collages/Morning/"

$ tree "7. Collages/Morning/"
7. Collages/Morning/
├── 1. BLACKPINK - 2016. SQUARE TWO - Single/...
└── 2. LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/...

$ cp "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/04. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus" "8. Playlists/Evening/"

$ tree "8. Playlists/Evening/"
8. Playlists/Evening/
└── 1. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
```

## Removing a Release/Track

Command line:

_Releases and tracks can be removed by UUID or by path, in either the source directory or the
virtual filesystem._

```bash
$ cd $vfs_mount_dir
$ music collages remove-release "Morning" "7. Collages/Morning/1. LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
[18:11:43] INFO: Removed release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP from collage Morning
[18:11:43] INFO: Updating cache for collage Morning

$ music collages remove-release "Morning" "018b268e-ef68-7180-a01e-19bc3fdf970e"
[18:12:03] INFO: Removed release BLACKPINK - 2016. SQUARE TWO - Single from collage Morning
[18:12:03] INFO: Updating cache for collage Morning

$ music playlists remove-track "Evening" "8. Playlists/Evening/1. NewJeans - Ditto.opus"
[18:12:10] INFO: Removed track NewJeans - Ditto.opus from playlist Evening
[18:12:10] INFO: Updating cache for playlist Evening

$ music playlists remove-track "Evening" "018b6514-6fb7-7cc6-9d23-8eaf0b1beee8"
[18:12:22] INFO: Removed track LOOΠΔ ODD EYE CIRCLE - Chaotic.opus from playlist Evening
[18:12:22] INFO: Updating cache for playlist Evening
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ rmdir "7. Collages/Morning/1. LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"

$ tree "7. Collages/Morning/"
7. Collages/Morning/
0 directories, 0 files

$ rm "8. Playlists/Evening/1. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus"

$ tree "8. Playlists/Evening/"
8. Playlists/Evening/
0 directories, 0 files
```

## Reordering Releases/Tracks

This operation is only supported on the command line. The `edit` commands open the collage or
playlist as a text file in your `$EDITOR`, with one release or track per line. Reorder the lines to
reorder the collage or playlist.

_A release or track can also be removed from the collage or playlist by deleting its line._

```bash
$ music collages edit "Road Trip"
# Opens the following text in $EDITOR:
BLACKPINK - 2016. SQUARE TWO - Single
LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP
# We will save the following text:
LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP
BLACKPINK - 2016. SQUARE TWO - Single
# And the logs printed to stderr are:
[18:20:53] INFO: Edited collage Road Trip from EDITOR
[18:20:53] INFO: Updating cache for collage Road Trip

$ tree "7. Collages/Road Trip/"
7. Collages/Road Trip/
├── 1. LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/...
└── 2. BLACKPINK - 2016. SQUARE TWO - Single/...

$ music playlists edit "Shower"
# Opens the following text in $EDITOR:
LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
NewJeans - Ditto.opus
BLACKPINK - PLAYING WITH FIRE.opus
LOOΠΔ - Eclipse.opus
# We will save the following text:
BLACKPINK - PLAYING WITH FIRE.opus
LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
# And the logs printed to stderr are:
[18:22:42] INFO: Edited playlist Shower from EDITOR
[18:22:42] INFO: Updating cache for playlist Shower

$ tree "8. Playlists/Shower/"
8. Playlists/Shower/
├── 1. BLACKPINK - PLAYING WITH FIRE.opus
└── 2. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
```

### Without an Editor

For scripts and agent harnesses that cannot drive an interactive `$EDITOR`, `--print` writes the
same text to stdout, and `--apply` submits the edited text from a file (or from stdin with `-`).

```bash
$ music collages edit --print "Road Trip" > road-trip.txt
# Reorder or delete lines in road-trip.txt, and then:
$ music collages edit --apply road-trip.txt "Road Trip"

$ music playlists edit --print "Shower" | tac | music playlists edit --apply - "Shower"
```

## Deleting a Collage/Playlist

_Deleting a collage or playlist moves its `.toml` file to the trash bin, following the [freedesktop
spec](https://freedesktop.org/wiki/Specifications/trash-spec/). The collage or playlist can be
restored from there if the deletion was accidental._

Command line:

```bash
$ music collages delete "Morning"
[18:23:44] INFO: Deleted collage Morning from source directory
[18:23:44] INFO: Evicted collage Morning from cache

$ music playlists delete "Evening"
[18:26:38] INFO: Deleted playlist Evening from source directory
[18:26:38] INFO: Evicted playlist Evening from cache
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ rmdir "7. Collages/Morning"

$ tree "7. Collages/"
7. Collages/
└── Road Trip/...

$ rmdir "8. Playlists/Evening"

$ tree "8. Playlists/"
8. Playlists/
└── Shower/...
```

## Renaming a Collage/Playlist

_Renaming a collage or playlist also renames its "adjacent" files, which are the files with the same
stem but a different extension. For example, renaming `Shower.toml` also renames the cover art
`Shower.jpg`._

Command line:

```bash
$ music collages rename "Road Trip" "Long Flight"
[18:29:08] INFO: Renamed collage Road Trip to Long Flight
[18:29:08] INFO: Updating cache for collage Long Flight
[18:29:08] INFO: Evicted collage Road Trip from cache

$ tree "7. Collages/"
7. Collages/
└── Long Flight/...

$ music playlists rename "Shower" "Meal Prep"
[18:30:17] INFO: Renamed playlist Shower to Meal Prep
[18:30:17] INFO: Updating cache for playlist Meal Prep
[18:30:17] INFO: Evicted playlist Shower from cache

$ tree "8. Playlists/"
8. Playlists/
└── Meal Prep/...
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ mv "7. Collages/Road Trip/" "7. Collages/Long Flight"

$ tree "7. Collages/"
7. Collages/
└── Long Flight/...

$ mv "8. Playlists/Shower" "8. Playlists/Meal Prep"

$ tree "8. Playlists/"
8. Playlists/
└── Meal Prep/...
```

## Set Playlist Cover Art

_This operation is playlist-only, as collages do not have their own cover art._

_The cover art always appears as `cover.{ext}` in the virtual filesystem, regardless of its filename
in the source directory._

Command line:

```bash
$ cd $vfs_mount_dir

$ music playlists set-cover "Shower" ./cover.jpg
[20:51:59] INFO: Set the cover of playlist Shower to cover.jpg
[20:51:59] INFO: Updating cache for playlist Shower

$ tree "8. Playlists/Shower/"
8. Playlists/Shower/
├── 1. BLACKPINK - PLAYING WITH FIRE.opus
├── 2. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
└── cover.jpg
```

Virtual filesystem:

_The name of the file created in the playlist directory must be a valid cover art filename. The
valid filenames are set by the `cover_art_stems` and `valid_art_exts` options, which are documented
in [Configuration](./CONFIGURATION.md)._

```bash
$ cd $vfs_mount_dir

$ mv ~/downloads/cover.jpg "8. Playlists/Shower/cover.jpg"

$ tree "8. Playlists/Shower/"
8. Playlists/Shower/
├── 1. BLACKPINK - PLAYING WITH FIRE.opus
├── 2. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
└── cover.jpg
```

## Delete Playlist Cover Art

_This operation is playlist-only, as collages do not have their own cover art._

Command line:

```bash
$ cd $vfs_mount_dir

$ music playlists delete-cover "Shower"
[02:10:34] INFO: Deleted cover arts of playlist Lounge
[02:10:34] INFO: Updating cache for playlist Lounge

$ tree "8. Playlists/Shower/"
8. Playlists/Shower/
├── 1. BLACKPINK - PLAYING WITH FIRE.opus
└── 2. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ rm "8. Playlists/Shower/cover.jpg"

$ tree "8. Playlists/Shower/"
8. Playlists/Shower/
├── 1. BLACKPINK - PLAYING WITH FIRE.opus
└── 2. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
```
