# Managing Releases

A release is a directory of audio files in the source directory: an album, a single, an EP, and so
on. This document describes how releases are identified and stored, and the operations available for
managing them.

# Release & Track Identifiers

Each release and track is assigned a UUID, which identifies it across cache updates. The UUIDs are
also used to track membership in collages and playlists.

The UUIDs are persisted to the source files the first time a release is scanned:

- A `.rose.{uuid}.toml` datafile is created in each release directory. The release UUID is also
  written to the nonstandard `rosereleaseid` audio tag of each track.
- The track UUID is written to each track's nonstandard `roseid` audio tag.

# Storage Format

The `.rose.{uuid}.toml` datafile stores the release state that does not belong in the audio tags.
The format of this file is:

```toml
# Release "new"-ness.
new = false
# Release "favorite" status.
favorite = false
# The rating of the release: an integer between 1 and 100. If the release is
# unrated, this key is either -1 or absent.
rating = 90
# The timestamp that the release was "added" to the library. This is the time
# when the `.rose.{uuid}.toml` file was created, which is the first time the
# release was scanned.
added_at = 2018-10-01 00:00:00-04:00
```

All other release metadata is stored in the audio tags. See
[Tagging Conventions](./TAGGING_CONVENTIONS.md).

The release directories and track files in `$music_source_dir` can be renamed to match their tags
with the `music reflush` command. See
[Reflush Tags and Rename Source Files](#reflush-tags-and-rename-source-files).

# "New" Releases

Releases can be flagged as "new." This lets you tell apart the music that you have listened to from
the music that you still plan to listen to.

A release is flagged as new when it is first added to the library. The flag is toggled manually
afterwards. A new release is listed in the `1. Releases - New` top-level directory, and with the
default release template, its virtual directory name is suffixed with ` [NEW]`. The flag has no
other effects.

# "Favorite" Releases

Releases can be marked as "favorite." This gives you quick access to the releases that you value
most.

Releases are not favorites by default. The status is toggled manually, on the command line or in the
text-based release editor. A favorite release is listed in the `1. Releases - Favorites` top-level
directory, and with the default release template, its virtual directory name is suffixed with
` [FAVORITE]`. The status has no other effects.

# Release Ratings

Releases can be rated. A rating is an integer between 1 and 100 (inclusive). Releases are unrated by
default.

The rating is stored in the release's `.rose.{uuid}.toml` datafile, not in the audio tags. It is
available in the following places:

- The release's JSON output, as the `rating` key, which is `null` if the release is unrated.
- Path templates, as the `rating` variable.
- The rules engine, as the `rating` tag, which can be both matched and modified.
- The text-based release editor, as the `rating` field, where `-1` means unrated.

# Printing Metadata

Release and track metadata can be printed as JSON from the command line, for use in scripts and for
composing your own commands. There are four commands:

```
$ music releases print 'UUID/Path'
$ music releases print-all [matcher?]
$ music tracks print 'UUID/Path'
$ music tracks print-all [matcher?]
```

The `print` commands print a single JSON object that represents one release or track. A release
object contains the tracks of the release. The `print-all` commands print an array of JSON objects,
one per release or track.

The `print-all` commands accept an optional matcher, written in the language of the rules engine
(see [Improving Your Music Metadata](./METADATA_TOOLS.md)). If a matcher is given, only the releases
or tracks that match it are printed. The matcher of `releases print-all` may only use release tags
(so no `tracktitle`, `tracknumber`, etc.).

# Operations

Releases are managed through the command line and the virtual filesystem. The rest of this document
demonstrates the supported operations.

> [!NOTE]
> Commands accept a release or track as either its UUID or its path. A path may be in the source
> directory or in any view of the virtual filesystem.

## Toggle Release "new"-ness

This operation is only supported on the command line.

```bash
$ cd $vfs_mount_dir

$ music releases toggle-new "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
[21:47:52] INFO: Toggled "new"-ness of release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match to True
[21:47:52] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
[21:47:52] INFO: Updating release descriptions for Long Flight
[21:47:52] INFO: Updating cache for collage Long Flight

$ tree "1. Releases - New/"
1. Releases - New/
├── LOOΠΔ - 2017. Kim Lip - Single [NEW]/...
└── LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP [NEW]/...

$ music releases toggle-new "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP [NEW]"
[21:49:36] INFO: Toggled "new"-ness of release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match to False
[21:49:36] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
[21:49:36] INFO: Updating release descriptions for Long Flight
[21:49:36] INFO: Updating cache for collage Long Flight

$ tree "1. Releases - New/"
1. Releases - New/
└── LOOΠΔ - 2017. Kim Lip - Single [NEW]/...
```

## Toggle Release "favorite" Status

This operation is only supported on the command line.

```bash
$ cd $vfs_mount_dir

$ music releases toggle-favorite "1. Releases/NewJeans - 2022. Ditto - Single"
[21:47:52] INFO: Toggled "favorite"-ness of release NewJeans - 2022. Ditto to True
[21:47:52] INFO: Updating cache for release NewJeans - 2022. Ditto

$ tree "1. Releases - Favorites/"
1. Releases - Favorites/
└── NewJeans - 2022. Ditto - Single [FAVORITE]/...

$ music releases toggle-favorite "1. Releases/NewJeans - 2022. Ditto - Single [FAVORITE]"
[21:49:36] INFO: Toggled "favorite"-ness of release NewJeans - 2022. Ditto to False
[21:49:36] INFO: Updating cache for release NewJeans - 2022. Ditto

$ tree "1. Releases - Favorites/"
1. Releases - Favorites/
```

## Set Release Rating

This operation is only supported on the command line.

```bash
$ cd $vfs_mount_dir

$ music releases set-rating "1. Releases/NewJeans - 2022. Ditto - Single" 90

$ music releases print "1. Releases/NewJeans - 2022. Ditto - Single" | jq .rating
90

$ music releases set-rating "1. Releases/NewJeans - 2022. Ditto - Single" --clear

$ music releases print "1. Releases/NewJeans - 2022. Ditto - Single" | jq .rating
null
```

The rating must be between 1 and 100. Pass `--clear` instead of a rating to make the release unrated
again.

## Set Release Cover Art

_The cover art always appears as `cover.{ext}` in the virtual filesystem, regardless of its filename
in the source directory._

Command line:

```bash
$ cd $vfs_mount_dir

$ music releases set-cover "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP" ./cover.jpg
[20:43:50] INFO: Set the cover of release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match to cover.jpg
[20:43:50] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match

$ tree "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/"
1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/
├── 01. LOOΠΔ ODD EYE CIRCLE - ODD.opus
├── 02. LOOΠΔ ODD EYE CIRCLE - Girl Front.opus
├── 03. LOOΠΔ ODD EYE CIRCLE - LOONATIC.opus
├── 04. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
├── 05. LOOΠΔ ODD EYE CIRCLE - Starlight.opus
└── cover.jpg
```

Virtual filesystem:

_The name of the file created in the release directory must be a valid cover art filename. The
valid filenames are set by the `cover_art_stems` and `valid_art_exts` options, which are documented
in [Configuration](./CONFIGURATION.md)._

```bash
$ cd $vfs_mount_dir

$ mv ~/downloads/cover.jpg "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/cover.jpg"

$ tree "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/"
1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/
├── 01. LOOΠΔ ODD EYE CIRCLE - ODD.opus
├── 02. LOOΠΔ ODD EYE CIRCLE - Girl Front.opus
├── 03. LOOΠΔ ODD EYE CIRCLE - LOONATIC.opus
├── 04. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
├── 05. LOOΠΔ ODD EYE CIRCLE - Starlight.opus
└── cover.jpg
```

## Delete Release Cover Art

This operation is only supported on the command line.

```bash
$ cd $vfs_mount_dir

$ music releases delete-cover "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
[02:13:17] INFO: Deleted cover arts of release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
[02:13:17] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match

$ tree "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/"
1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP/
├── 01. LOOΠΔ ODD EYE CIRCLE - ODD.opus
├── 02. LOOΠΔ ODD EYE CIRCLE - Girl Front.opus
├── 03. LOOΠΔ ODD EYE CIRCLE - LOONATIC.opus
├── 04. LOOΠΔ ODD EYE CIRCLE - Chaotic.opus
└── 05. LOOΠΔ ODD EYE CIRCLE - Starlight.opus
```

## Delete a Release

_Deleting a release moves it to the trash bin, following the [freedesktop
spec](https://freedesktop.org/wiki/Specifications/trash-spec/). The release can be restored from
there if the deletion was accidental._

Command line:

```bash
$ cd $vfs_mount_dir

$ music releases delete "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
[21:56:25] INFO: Trashed release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP
[21:56:25] INFO: Evicted release /home/blissful/demo/source/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match from cache
[21:56:25] INFO: Marking missing release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP as missing in collage Long Flight
[21:56:25] INFO: Updating release descriptions for Long Flight
[21:56:25] INFO: Updating cache for collage Long Flight

$ tree "1. Releases/"
1. Releases/
├── BLACKPINK - 2016. SQUARE ONE - Single/...
├── BLACKPINK - 2016. SQUARE TWO - Single/...
├── NewJeans - 2022. Ditto - Single/...
└── LOOΠΔ - 2017. Kim Lip - Single [NEW]/...
```

Virtual filesystem:

```bash
$ cd $vfs_mount_dir

$ rmdir "1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"

$ tree "1. Releases/"
1. Releases/
├── BLACKPINK - 2016. SQUARE ONE - Single/...
├── BLACKPINK - 2016. SQUARE TWO - Single/...
├── NewJeans - 2022. Ditto - Single/...
└── LOOΠΔ - 2017. Kim Lip - Single [NEW]/...
```

## Edit Release Metadata

The `music releases edit` command opens a release's metadata as a text file in your `$EDITOR`. See
[Text-Based Release Editing](./METADATA_TOOLS.md#text-based-release-editing).

If an edit fails to apply, the edited TOML is saved to the cache directory and can be reopened with
`music releases edit --resume PATH RELEASE` (or `-r`). See
[Resuming a Failed Edit](./METADATA_TOOLS.md#resuming-a-failed-edit).

## Run Rule Engine Action on Release

The `music releases run-rule` command runs one or more actions of the rules engine on a single
release. The command takes no matcher: the release and all of its tracks are matched.

See [Improving Your Music Metadata](./METADATA_TOOLS.md) for documentation on the rules engine.

```bash
$ music releases run-rule 'The Strokes - 2001. Is This It' 'genre/add:Indie Rock'
The Strokes - 2001. Is This It
      genre: [] -> ['Indie Rock']

Write changes to 11 tracks? [Y/n] y

[16:26:42] INFO: Writing tag changes for actions genre/add
[16:26:42] INFO: Wrote tag changes to The Strokes - 2001. Is This It/01. Is This It.opus
[16:26:42] INFO: Wrote tag changes to The Strokes - 2001. Is This It/02. The Modern Age.opus
...
[16:26:42] INFO: Wrote tag changes to The Strokes - 2001. Is This It/11. Take It or Leave It.opus
[16:26:42] INFO: Applied tag changes to 11 tracks!
[16:26:42] INFO: Updating cache for release The Strokes - 2001. Is This It
```

## Run Rule Engine Action on Track

Likewise, the `music tracks run-rule` command runs one or more actions on a single track.

```bash
$ music tracks run-rule '018b6514-6fb7-7cc6-9d23-8eaf0b1beee8' 'tracktitle/replace:Certified Banger'
LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match/04. Chaotic.opus
      tracktitle: Chaotic -> Certified Banger

Write changes to 1 tracks? [Y/n] y

[16:40:16] INFO: Writing tag changes for actions 'tracktitle/replace:Certified Banger'
[16:40:16] INFO: Wrote tag changes to LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match/04. Chaotic.opus
[16:40:16] INFO: Applied tag changes to 1 tracks!
[16:40:16] INFO: Updating cache for release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
```

## Reflush Tags and Rename Source Files

The cache update only ever writes the release and track IDs to your audio files, and it never moves
or renames anything in the source directory. The `music reflush` command is the on-demand
way to rewrite every tag in the canonical format (see
[Tagging Conventions](./TAGGING_CONVENTIONS.md)) and to rename the source directories and files.

The command updates the read cache first, and then rewrites the tags of the tracks in the release
that are not already in the canonical format. Tracks that are already canonical are not opened or
rewritten, so running the command on a library that is mostly canonical is fast and leaves the
modification times of those files alone. Fields without a value are not written as tags, and a file
is not rewritten only to remove an empty tag or to add a missing one. If the `rename_source_files`
configuration option is true, it then renames the release directory and track files per the
`path_templates.source.release` and `path_templates.source.track` templates. Pass `--rename` or
`--no-rename` to override the configuration option. Without a release argument, the command runs on
every release in the library.

```bash
$ music reflush "$music_source_dir/LOONA - 2017. Kim Lip"

$ music reflush --rename
```

### Extract Embedded Cover Art

This project only reads cover art from external files in the release directory, not from the images
embedded in the audio files. If the `extract_embedded_cover_arts` configuration option is true, the
reflush also moves embedded cover art into an external cover art file. Pass `--extract-covers` or
`--no-extract-covers` to override the configuration option. Cover art is never extracted at any
other time: cache updates do not extract cover art.

For each release:

- If the release has no external cover art, the embedded cover art of the first track (ordered by
  file path) that has an extractable one is written to `cover.{ext}`. A track's embedded cover art
  is its front cover image, or its first embedded image if none is marked as the front cover.
- Embedded cover arts that are identical to the external cover art are then removed from the tracks.
- Embedded cover arts that differ from the external cover art are left alone. Neither the track
  nor the external cover art is modified.
- If the release has multiple external cover arts that differ from each other, its cover arts are
  left alone.
- The cover art file is never written through a symbolic link: if `cover.{ext}` already exists as a
  broken symbolic link, the release's cover arts are left alone with a warning.

Cover art files in the release's subdirectories count as external cover arts, as they do for the
cache.

Images are compared byte-for-byte. A resized or re-encoded copy of the external cover art counts as
a different image. Only JPEG and PNG images are extracted, and only if the `cover_art_stems` and
`valid_art_exts` [configuration](./CONFIGURATION.md) allows a cover art file to be written for them;
other embedded images are left alone.

The cache remembers the hashes of the embedded and external cover arts, so a release whose embedded
cover arts are all left alone is skipped without reading its files.

```bash
$ music reflush --extract-covers "$music_source_dir/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match"
[02:13:17] INFO: Extracted the embedded cover art of release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match to cover.jpg
[02:13:17] INFO: Removed the embedded cover art from 01. LOOΠΔ ODD EYE CIRCLE - ODD.opus in release LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match
...
```

## Create "Phony" Single Release

Suppose that you did not enjoy a release and want to delete it from your library, but you want to
keep its one standout track.

The `music releases create-single` command creates a new "phony" single release for that track
alone, so that you can delete the release and keep the track:

```bash
$ cd $vfs_mount_dir

$ music releases create-single "1. Releases/ITZY - 2022. CHECKMATE/01. SNEAKERS.opus"
[12:16:06] INFO: Created phony single release ITZY - 2022. SNEAKERS
[12:16:06] INFO: Updating cache for release ITZY - 2022. SNEAKERS
[12:16:06] INFO: Toggled "new"-ness of release /home/blissful/.music-source/ITZY - 2022. SNEAKERS to False
[12:16:06] INFO: Updating cache for release ITZY - 2022. SNEAKERS

$ tree "1. Releases/ITZY - 2022. SNEAKERS - Single/"
1. Releases/ITZY - 2022. SNEAKERS - Single/
├── 01. ITZY - SNEAKERS.opus
└── cover.jpg
```

The command does not modify the original track: the new release contains a copy of the track with
some of its tags changed. If the original release has cover art, the cover art is copied to the new
release as well. The new release is not flagged as new.

The tags of the copied track are changed as follows:

```
releasetitle = $tracktitle
releasetype = "single"
releaseartists = $trackartists
tracknumber = 1
discnumber = 1
```

The command accepts two optional flags:

- `--loose-track/-l`: Set the release type of the new release to `loosetrack` instead of `single`.
  Loose tracks are hidden from the standard release views and are listed in the Loose Tracks view
  instead. See [Browsing the Virtual Filesystem](./VIRTUAL_FILESYSTEM.md).
- `--update-references/-u`: Update every playlist that contains the original track to point to the
  new copy of the track instead. This is useful if you plan to delete the original release, as the
  playlists would otherwise lose the track.

```bash
$ music releases create-single --loose-track --update-references "1. Releases/ITZY - 2022. CHECKMATE/01. SNEAKERS.opus"
```
