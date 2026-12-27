# Tagging Conventions

This document describes how tags are read from and written to audio files. The tags that this
project writes follow a rigid set of conventions. When reading tags, it accepts a more relaxed
version of those conventions.

# Managed Tags

The following tags are managed:

- Release Tags:
  - Title
  - Release Artists
  - Release Year
  - Original Year
  - Composition Year (for Classical)
  - Recording Date (for Classical)
  - Release Type (e.g. Album, EP, Single)
  - Genre
  - Secondary Genre
  - Descriptor
  - Label
  - Catalog Number
  - Edition
  - Media
  - Release ID
- Track Tags:
  - Title
  - Artists
  - Track Number
  - Disc Number
  - Track ID

All other tags are ignored and left untouched.

The release tags are stored redundantly in every track of the release. Release state that does not
belong in the audio tags, such as the rating, is stored in the release's datafile instead. See
[Managing Releases](./RELEASES.md).

For the specific field names used in each tag container format, see
[Tag Field Mappings](#tag-field-mappings).

# Unicode Normalization

Unicode can encode the same text in multiple ways. For example, `é` can be a single character (NFC)
or an `e` followed by a combining accent (NFD). Every tag is normalized to NFC when it is read, so
that an artist whose name is encoded differently across files is still one artist. Files are written
in NFC the next time their tags are written; `music reflush` rewrites them all at once.

Rules, collage and playlist names, and the artist, genre, descriptor, and label names in the
configuration file, are normalized the same way. The virtual filesystem lists every name in NFC and
accepts either form, because macOS programs such as Finder open files by their NFD names.

If two collage files (or two playlist files) have names that differ only in normalization, which is
possible on Linux, only one is used and a warning is logged. Rename the other to use both.

# Multi-Valued Tags

The artist, genre, secondary genre, descriptor, and label tags can have multiple values. The values
are written into a single tag field, concatenated with a `;` delimiter. For example,
`genre=Deep House;Techno`. They are not written as multiple frames (one frame per value), because
other useful programs support multiple frames inconsistently.

Reading is more relaxed about delimiters. A multi-valued tag is split into its values on any of the
following delimiters: <code>\\\\</code>, <code>&nbsp;/&nbsp;</code>, <code>;</code>, and
<code>&nbsp;vs.&nbsp;</code>.

## Parent Genres

If the `write_parent_genres` configuration option is enabled (it is disabled by default; see
[Configuration](./CONFIGURATION.md)), the transitive parent genres of a release's genres are also
written into the Genre and Secondary Genre tags. The parent genres are sorted and appended after a
`\\PARENTS:\\` marker. For example, a release tagged with the genre `Deep House` is written as:

```
genre=Deep House\\PARENTS:\\Dance;Electronic;Electronic Dance Music;House
```

This makes the parent genres visible to other programs that read the tags. Everything after the
`\\PARENTS:\\` marker is discarded when the tags are read, so the parent genres are never treated
as genres that were explicitly assigned to the release.

# Artist Tags

The role of each artist is preserved in the artist tag with specialized delimiters. An example
artist tag is: `Pyotr Ilyich Tchaikovsky performed by André Previn;London Symphony Orchestra feat.
Barack Obama`.

The artist tag is described by the following grammar:

```
<artist-tag> ::= [<composer>] [<djmixer>] <main> [<conductor>] [<guest>] [<remixer>] [<producer>]
<composer>   ::= <name> ' performed by '
<djmixer>    ::= <name> ' pres. '
<main>       ::= <name>
<conductor>  ::= ' under. ' <name>
<guest>      ::= ' feat. ' <name>
<remixer>    ::= ' remixed by ' <name>
<producer>   ::= ' produced by ' <name>
<name>       ::= string ';' <name> | string
```

The supported artist roles are:

- `main`
- `guest`
- `producer`
- `composer`
- `conductor`
- `remixer`
- `djmixer`

All artists are written into a single value in the _Track Artists_ and _Release Artists_ tags.
Though some conventions exist for writing each role into its own tag, they are not followed when
writing, because other useful programs support them inconsistently (or mostly not at all). Those
per-role tags are still read, as listed in [Tag Field Mappings](#tag-field-mappings).

# Release Type Tags

Each release has a release _type_. The supported values are:

- `album`
- `single`
- `ep`
- `compilation`
- `anthology`
- `soundtrack`
- `live`
- `remix`
- `djmix`
- `mixtape`
- `other`
- `bootleg`
- `demo`
- `loosetrack`
- `unknown`

# Tag Field Mappings

Three tag container formats are supported:

- ID3: `.mp3` files
- MP4: `.m4a` files
- Vorbis: `.ogg`, `.opus`, and `.flac` files

This section lists the field names that are read and written in each container format. Each tag is
written to a single field. For tags that have multiple conventions in the wild, additional fields
are read as well; these are listed in the third column.

The dates are written as `YYYY` or `YYYY-MM-DD`. The composition date and the recording date can also be a range, for a work
that was composed or recorded over several years. A range is written to the same field as `YYYY-YYYY` (e.g.
`1804-1808`), or as the two dates separated by a slash if either is a full date (e.g.
`1804-03-01/1808`). A date that is not set is not written.

The recording date field is only rewritten when the recording date changes. A field that another
tagger wrote in a different format (e.g. with a time after the date) is read as its date and left as
is, and a field that cannot be read as a date or a range is ignored and left as is, until a
recording date is set.

## MP3

| Tag              | Field Name             | Also Read From                                                                                                         |
| ---------------- | ---------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| Release Title    | `TALB`                 |                                                                                                                        |
| Release Artists  | `TPE2`                 |                                                                                                                        |
| Release Type     | `TXXX:RELEASETYPE`     | `TXXX:MusicBrainz Album Type`                                                                                          |
| Release Year     | `TDRC`                 | `TYER`, `TDAT`                                                                                                         |
| Original Year    | `TDOR`                 | `TORY`                                                                                                                 |
| Composition Year | `TXXX:COMPOSITIONDATE` |                                                                                                                        |
| Recording Date   | `TXXX:RECORDINGDATE`   |                                                                                                                        |
| Genre            | `TCON`                 |                                                                                                                        |
| Secondary Genre  | `TXXX:SECONDARYGENRE`  |                                                                                                                        |
| Descriptor       | `TXXX:DESCRIPTOR`      |                                                                                                                        |
| Label            | `TPUB`                 |                                                                                                                        |
| Catalog Number   | `TXXX:CATALOGNUMBER`   |                                                                                                                        |
| Edition          | `TXXX:EDITION`         |                                                                                                                        |
| Media            | `TMED`                 |                                                                                                                        |
| Track Title      | `TIT2`                 |                                                                                                                        |
| Track Artists    | `TPE1`                 | `TPE4` (Remixer), `TCOM` (Composer), `TPE3` (Conductor), `TIPL,IPLS/producer` (producer), `TIPL,IPLS/DJ-mix` (djmixer) |
| Track Number     | `TRCK`                 |                                                                                                                        |
| Disc Number      | `TPOS`                 |                                                                                                                        |
| Track ID         | `TXXX:ROSEID`          |                                                                                                                        |
| Release ID       | `TXXX:ROSERELEASEID`   |                                                                                                                        |

## MP4

| Tag              | Field Name                                 | Also Read From                                                                                                                                                                                         |
| ---------------- | ------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Release Title    | `\xa9alb`                                  |                                                                                                                                                                                                        |
| Release Artists  | `aART`                                     |                                                                                                                                                                                                        |
| Release Type     | `----:com.apple.iTunes:RELEASETYPE`        | `----:com.apple.iTunes:MusicBrainz Album Type`                                                                                                                                                         |
| Release Year     | `\xa9day`                                  |                                                                                                                                                                                                        |
| Original Year    | `----:net.sunsetglow.rose:ORIGINALDATE`    | `----:com.apple.iTunes:ORIGINALDATE`, `----:com.apple.iTunes:ORIGINALYEAR`                                                                                                                             |
| Composition Year | `----:net.sunsetglow.rose:COMPOSITIONDATE` |                                                                                                                                                                                                        |
| Recording Date   | `----:net.sunsetglow.rose:RECORDINGDATE`   |                                                                                                                                                                                                        |
| Genre            | `\xa9gen`                                  |                                                                                                                                                                                                        |
| Secondary Genre  | `----:net.sunsetglow.rose:SECONDARYGENRE`  |                                                                                                                                                                                                        |
| Descriptor       | `----:net.sunsetglow.rose:DESCRIPTOR`      |                                                                                                                                                                                                        |
| Label            | `----:com.apple.iTunes:LABEL`              |                                                                                                                                                                                                        |
| Catalog Number   | `----:com.apple.iTunes:CATALOGNUMBER`      |                                                                                                                                                                                                        |
| Edition          | `----:net.sunsetglow.rose:EDITION`         |                                                                                                                                                                                                        |
| Media            | `----:com.apple.iTunes:MEDIA`              |                                                                                                                                                                                                        |
| Track Title      | `\xa9nam`                                  |                                                                                                                                                                                                        |
| Track Artists    | `\xa9ART`                                  | `----:com.apple.iTunes:REMIXER` (Remixer), `\xa9wrt` (Composer), `----:com.apple.iTunes:CONDUCTOR` (Conductor), `----:com.apple.iTunes:PRODUCER` (producer), `----:com.apple.iTunes:DJMIXER` (djmixer) |
| Track Number     | `trkn`                                     |                                                                                                                                                                                                        |
| Disc Number      | `disk`                                     |                                                                                                                                                                                                        |
| Track ID         | `----:net.sunsetglow.rose:ID`              |                                                                                                                                                                                                        |
| Release ID       | `----:net.sunsetglow.rose:RELEASEID`       |                                                                                                                                                                                                        |

## Vorbis

| Tag              | Field Name        | Also Read From                                                                                                  |
| ---------------- | ----------------- | --------------------------------------------------------------------------------------------------------------- |
| Release Title    | `album`           |                                                                                                                 |
| Release Artists  | `albumartist`     |                                                                                                                 |
| Release Type     | `releasetype`     |                                                                                                                 |
| Release Year     | `date`            | `year`                                                                                                          |
| Original Year    | `originaldate`    | `originalyear`                                                                                                  |
| Composition Year | `compositiondate` |                                                                                                                 |
| Recording Date   | `recordingdate`   |                                                                                                                 |
| Genre            | `genre`           |                                                                                                                 |
| Secondary Genre  | `secondarygenre`  |                                                                                                                 |
| Descriptor       | `descriptor`      |                                                                                                                 |
| Label            | `label`           | `organization`, `recordlabel`                                                                                   |
| Catalog Number   | `catalognumber`   |                                                                                                                 |
| Edition          | `edition`         |                                                                                                                 |
| Media            | `media`           |                                                                                                                 |
| Track Title      | `title`           |                                                                                                                 |
| Track Artists    | `artist`          | `remixer` (Remixer), `composer` (Composer), `conductor` (Conductor), `producer` (producer), `djmixer` (djmixer) |
| Track Number     | `tracknumber`     |                                                                                                                 |
| Disc Number      | `discnumber`      |                                                                                                                 |
| Track ID         | `roseid`          |                                                                                                                 |
| Release ID       | `rosereleaseid`   |                                                                                                                 |
