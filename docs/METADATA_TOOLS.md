# Improving Your Music Metadata

The virtual filesystem is organized entirely by the metadata embedded in your music files, so the
library is only as useful as its tags are good.

This project therefore comes with two tools for improving the tags of your library: a text-based
editor for modifying the metadata of one release by hand, and a rules engine for updating metadata
in bulk.

> [!NOTE]
> Metadata is stored in audio tags following a set of opinionated conventions. See
> [Tagging Conventions](./TAGGING_CONVENTIONS.md) for documentation.

# Text-Based Release Editing

The `music releases edit` command edits a release's metadata as a text file. The command accepts a
release's UUID or its path, in either the source directory or the virtual filesystem.

For example:

```bash
$ music releases edit "$vfs_mount_dir/1. Releases/LOOΠΔ ODD EYE CIRCLE - 2017. Mix & Match - EP"
$ music releases edit "018b4ff1-acdf-7ff1-bcd6-67757aea0fed"
```

The command opens a TOML representation of the release's metadata in your `$EDITOR`. When you save
and exit, the metadata in the TOML is written to the audio tags and the release's datafile.

> [!NOTE]
> The artist `role` and the `releasetype` fields must be one of the supported values, which are
> listed in [Tagging Conventions](./TAGGING_CONVENTIONS.md).

An example of the release's TOML representation:

```toml
title = "Mix & Match"
new = false
favorite = true
rating = 90
releasetype = "ep"
releasedate = "2017"
originaldate = "2017"
compositiondate = ""
recordingdate = ""
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]
edition = ""
catalognumber = "WMED0709"
media = "CD"
labels = [
    "BlockBerryCreative",
]
genres = [
    "K-Pop",
    "Dance-Pop",
    "Future Bass",
]
secondary_genres = [
    "Electropop",
    "Alternative R&B",
    "Synthpop",
]
descriptors = [
    "melodic",
    "energetic",
    "female vocalist",
    "sensual",
    "love",
    "playful",
    "romantic",
    "eclectic",
    "lush",
    "rhythmic",
    "optimistic",
    "warm",
    "urban",
    "uplifting",
]

[tracks.018b6514-6fb8-729f-bf86-7590187ff377]
discnumber = "1"
tracknumber = "1"
title = "ODD"
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]

[tracks.018b6514-6fba-7508-8576-c8e82ad4b7bc]
discnumber = "1"
tracknumber = "2"
title = "Girl Front"
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]

[tracks.018b6514-6fb9-73f1-a139-18ecefcf55da]
discnumber = "1"
tracknumber = "3"
title = "LOONATIC"
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]

[tracks.018b6514-6fb7-7cc6-9d23-8eaf0b1beee8]
discnumber = "1"
tracknumber = "4"
title = "Chaotic"
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]

[tracks.018b6514-6fb6-766f-8430-c6ea3f48966d]
discnumber = "1"
tracknumber = "5"
title = "Starlight"
artists = [
    { name = "LOOΠΔ ODD EYE CIRCLE", role = "main" },
]
```

The date fields (`releasedate`, `originaldate`, `compositiondate`, and `recordingdate`) are strings formatted as
either `YYYY` or `YYYY-MM-DD`. An empty string means that the date is not set; likewise for `edition`
and `catalognumber`.

`compositiondate` and `recordingdate` can also be a range, for a work that was composed or recorded over several years. A range
between two years is formatted as `YYYY-YYYY` (e.g. `1804-1808`). If either end is a full date, the
two dates are separated by a slash (e.g. `1804-03-01/1808`). In the rules engine, the range is
matched and edited as that string: `compositiondate:^1804` matches a release composed in
`1804-1808`. The slash is the delimiter of an action, so it is doubled in an action:
`compositiondate/replace:1804-03-01//1808`. `releasedate` and `originaldate` do not accept a range.

`recordingdate` is the date that the release was recorded, which sets apart the recordings of one
work: `recordingdate:^1955` matches a release recorded in `1955-06-10/1955-06-16`.

`rating` is an integer between 1 and 100, and `-1` means that the release is
unrated. See [Managing Releases](./RELEASES.md) for more on ratings.

## Resuming a Failed Edit

If the edited TOML cannot be applied (for example, because of a syntax error or an invalid value),
your edits are not discarded. The submitted TOML is saved to
`$cache_dir/failed-release-edit.{release_id}.toml`, and the error message prints a command to resume
the edit:

```bash
$ music releases edit --resume ~/.cache/music/failed-release-edit.018b4ff1-acdf-7ff1-bcd6-67757aea0fed.toml 018b4ff1-acdf-7ff1-bcd6-67757aea0fed
```

The `--resume/-r` flag reopens the saved file in your `$EDITOR` instead of the release's current
metadata, so that you can fix the mistake and try again. The resume file must belong to the release
being edited, and it is deleted once the edit succeeds.

If the release is changed by another command while the editor is open (for example, its rating is
set), the edit fails in the same way instead of undoing that change. Resume the edit to submit it
anyway.

## Without an Editor

Scripts and agent harnesses that cannot drive an interactive `$EDITOR` can do the same edit in two
steps. `--print` writes the release's TOML to stdout, and `--apply` submits an edited
TOML from a file (or from stdin with `-`).

```bash
$ music releases edit --print "018b4ff1-acdf-7ff1-bcd6-67757aea0fed" > release.toml
# Modify release.toml, and then:
$ music releases edit --apply release.toml "018b4ff1-acdf-7ff1-bcd6-67757aea0fed"
```

An `--apply` is submitted as is: the release becomes what the TOML says, even if the release was
changed after the `--print`.

The rules engine commands also prompt for confirmation; pass `--yes` to skip the prompt.

# Rules Engine

The rules engine updates metadata in bulk across your library.

A rule consists of a _track matcher_, which selects tracks in your library, and one or more
_actions_, which modify the metadata of the matched tracks. The six available actions let you
_replace_ values, apply a regex substitution (_sed_), _split_ one value into multiple values,
_delete_ values, _add_ new values, and _copy_ values from one tag to another.

Run an ad hoc rule from the command line with:

```bash
# Accepts one or more actions.
$ music rules run [trackmatcher] [action]...
```

Rules can also be stored in the configuration file, so that they can be run again as music is added
to the library. Add one of the following blocks to the configuration file for each rule:

```toml
[[stored_metadata_rules]]
matcher = "genre:^Kpop$"  # An example track matcher.
actions = ["replace:K-Pop"]  # Example actions.
```

The `music rules run-stored` command runs all stored rules. Rules and actions run in the order that
they are defined in. If multiple rules modify the same track, the earliest rule is applied first,
and each later rule is applied to the output of the rules before it.

## Demo

Before diving into the mechanics and language of the rules engine, let's begin with a quick demo.

Let's say that I am a LOOΠΔ fan (I mean, who isn't?). My library has two of Chuu's releases, but the
first is tagged as `CHUU`, and the second as `Chuu`. I want to normalize the former to `Chuu`. The
following rule expresses this change:

```bash
$ music rules run 'artist:^CHUU$' 'replace:Chuu'

CHUU - 2023. Howl
      releaseartist[main]: ['CHUU'] -> ['Chuu']
CHUU - 2023. Howl/01. Howl.opus
      trackartist[main]: ['CHUU'] -> ['Chuu']
CHUU - 2023. Howl/02. Underwater.opus
      trackartist[main]: ['CHUU'] -> ['Chuu']
CHUU - 2023. Howl/03. My Palace.opus
      trackartist[main]: ['CHUU'] -> ['Chuu']
CHUU - 2023. Howl/04. Aliens.opus
      trackartist[main]: ['CHUU'] -> ['Chuu']
CHUU - 2023. Howl/05. Hitchhiker.opus
      trackartist[main]: ['CHUU'] -> ['Chuu']

Write changes to 5 tracks? [Y/n] y

[01:10:58] INFO: Writing tag changes for actions 'artist:^CHUU$/replace:Chuu'
[01:10:58] INFO: Wrote tag changes to CHUU - 2023. Howl/01. Howl.opus
[01:10:58] INFO: Wrote tag changes to CHUU - 2023. Howl/02. Underwater.opus
[01:10:58] INFO: Wrote tag changes to CHUU - 2023. Howl/03. My Palace.opus
[01:10:58] INFO: Wrote tag changes to CHUU - 2023. Howl/04. Aliens.opus
[01:10:58] INFO: Wrote tag changes to CHUU - 2023. Howl/05. Hitchhiker.opus
[01:10:58] INFO: Applied tag changes to 5 tracks!
[01:10:58] INFO: Updating cache for release CHUU - 2023. Howl
```

There is now only one Chuu in the library! Notice that the release artist, which is a tag of the
release, was changed once for the release and written to all of its tracks, while the track artist
was changed on each track.

Next, I want all of Chuu's releases to have the K-Pop genre. The following rule expresses that: for
all releases with the release artist `Chuu`, add the `K-Pop` genre.

```bash
$ music rules run 'releaseartist:^Chuu$' 'genre/add:K-Pop'

CHUU - 2023. Howl
      genre: [] -> ['K-Pop']
LOOΠΔ - 2017. Chuu
      genre: ['Kpop'] -> ['Kpop', 'K-Pop']

Write changes to 7 tracks? [Y/n] y

[01:14:57] INFO: Writing tag changes for actions genre/add
[01:14:57] INFO: Wrote tag changes to CHUU - 2023. Howl/01. Howl.opus
[01:14:57] INFO: Wrote tag changes to CHUU - 2023. Howl/02. Underwater.opus
[01:14:57] INFO: Wrote tag changes to CHUU - 2023. Howl/03. My Palace.opus
[01:14:57] INFO: Wrote tag changes to CHUU - 2023. Howl/04. Aliens.opus
[01:14:57] INFO: Wrote tag changes to CHUU - 2023. Howl/05. Hitchhiker.opus
[01:14:57] INFO: Wrote tag changes to LOOΠΔ - 2017. Chuu/01. Heart Attack.opus
[01:14:57] INFO: Wrote tag changes to LOOΠΔ - 2017. Chuu/02. Girl's Talk.opus
[01:14:57] INFO: Applied tag changes to 7 tracks!
[01:14:57] INFO: Updating cache for release CHUU - 2023. Howl
[01:14:57] INFO: Updating cache for release LOOΠΔ - 2017. Chuu
```

Success! However, one of Chuu's releases also has the genre `Kpop`. Let's convert every `Kpop` genre
to `K-Pop`, across the whole library.

```bash
$ music rules run 'genre:^Kpop$' 'replace:K-Pop'

G‐Dragon - 2012. ONE OF A KIND
      genre: ['Kpop'] -> ['K-Pop']
LOOΠΔ - 2017. Chuu
      genre: ['Kpop', 'K-Pop'] -> ['K-Pop']

Write changes to 9 tracks? [Y/n] y

[14:47:26] INFO: Writing tag changes for actions 'genre:^Kpop$/replace:K-Pop'
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/01. One Of A Kind.opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/02. 크레용 (Crayon).opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/03. 결국.opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/04. 그 XX.opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/05. Missing You.opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/06. Today.opus
[14:47:26] INFO: Wrote tag changes to G‐Dragon - 2012. ONE OF A KIND/07. 불 붙여봐라.opus
[14:47:26] INFO: Wrote tag changes to LOOΠΔ - 2017. Chuu/01. Heart Attack.opus
[14:47:26] INFO: Wrote tag changes to LOOΠΔ - 2017. Chuu/02. Girl's Talk.opus
[14:47:26] INFO: Applied tag changes to 9 tracks!
[14:47:26] INFO: Updating cache for release G‐Dragon - 2012. ONE OF A KIND
[14:47:26] INFO: Updating cache for release LOOΠΔ - 2017. Chuu
```

A G-Dragon release was normalized along the way!

These rules are worth keeping, so that I can run them again when new music is added to the library.
To store them, I add the following text to my configuration file:

```toml
[[stored_metadata_rules]]
matcher = "artist:^CHUU$"
actions = ["replace:Chuu"]
[[stored_metadata_rules]]
matcher = "releaseartist:^Chuu$"
actions = ["genre/add:K-Pop"]
[[stored_metadata_rules]]
matcher = "genre:^Kpop$"
actions = ["replace:K-Pop"]
```

The `music rules run-stored` command now runs these three rules, along with any other rules in my
configuration file, on the entire library.

## Mechanics

Now that we have seen some of what the rules engine can do, let's explore its mechanics.

The rules engine runs a rule in two steps: it first _matches_ tracks, and then runs the _actions_ on
the matched tracks. Each rule has exactly one track matcher and one or more actions. Multiple
actions run in the order that they are specified in.

Tags belong either to a track or to a release. The _release tags_ are the `releasetitle`,
`releaseartist[*]`, `releasetype`, `releasedate`, `originaldate`, `compositiondate`, `recordingdate`, `edition`,
`catalognumber`, `media`, `genre`, `secondarygenre`, `descriptor`, `label`, `disctotal`, `new`,
`favorite`, `rating`, and `collage` tags. All other tags are _track tags_. The rules engine treats the two
differently:

- A release tag is matched once per release. If a release matches, all of its tracks match.
- An action on a release tag runs once per release, for every release that has at least one matched
  track. The change is written to every track of that release, including tracks that did not match.
- A track tag is matched on each track, and an action on a track tag runs on each matched track.

For example, `tracktitle:^Intro$ genre/add:Ambient` adds the `Ambient` genre to every track of the
releases that contain a track titled `Intro`, because a genre is a property of the release.

Audio files store a release's tags redundantly in each track. The value of a release tag is read
from the first track of the release, ordered by file path.

### Tags

The rules engine supports matching and acting on the following tags:

- `tracktitle`
- `trackartist[main]`
- `trackartist[guest]`
- `trackartist[remixer]`
- `trackartist[producer]`
- `trackartist[composer]`
- `trackartist[conductor]`
- `trackartist[djmixer]`
- `tracknumber`
- `tracktotal` (match only, actions not supported)
- `discnumber`
- `disctotal` (match only, actions not supported)
- `releasetitle`
- `releaseartist[main]`
- `releaseartist[guest]`
- `releaseartist[remixer]`
- `releaseartist[producer]`
- `releaseartist[composer]`
- `releaseartist[conductor]`
- `releaseartist[djmixer]`
- `releasetype`
- `releasedate`
- `originaldate`
- `compositiondate`
- `recordingdate`
- `genre`
- `secondarygenre`
- `descriptor`
- `label`
- `catalognumber`
- `edition`
- `media`
- `new`
- `favorite`
- `rating`
- `collage` (match only, actions not supported)
- `playlist` (match only, actions not supported)

The `trackartist[*]`, `releaseartist[*]`, `genre`, `secondarygenre`, `descriptor`, and `label` tags
are _multi-value_ tags. Some actions behave slightly differently on multi-value tags than on
single-value tags; see [Multi-Value Tags](#multi-value-tags).

The value of the `new` and `favorite` tags is always the string `true` or `false`.

The `rating` tag is the release's rating as a string (e.g. `90`), or the empty string if the release
is unrated. Ratings are matched as strings, not compared as numbers: `rating:^90$` matches releases
rated exactly 90. Setting the rating to an empty value or deleting it clears the rating.

The `collage` tag is the names of the collages that the release is in, and the `playlist` tag is the
names of the playlists that the track is in. For example, `collage:^Road Trip$` matches all tracks of
the releases in the `Road Trip` collage, and `playlist:^Gym$` matches the tracks in the `Gym`
playlist.

For convenience, _tag aliases_ can be used in place of the above tags. An alias expands to multiple
tags. The supported aliases are:

- `trackartist`: Expands to all the `trackartist[*]` tags.
- `releaseartist`: Expands to all the `releaseartist[*]` tags.
- `artist`: Expands to all `trackartist[*]` and `releaseartist[*]` tags.

The role-specific tags, such as `trackartist[guest]`, are only needed to match on a specific role.
The aliases are a more convenient shorthand for most rules.

### Track Matchers

A track matcher is a tuple of `(tags, pattern, flags)`.

`tags` is a list of [supported tags](#tags), and `pattern` is a string. A track _matches_ the track
matcher if the `pattern` is a substring of at least one value of the given `tags`. Matching is case
sensitive. The pattern is a plain string, not a regex.

The pattern supports strict prefix and suffix matching with the `^` and `$` characters,
respectively. If the pattern starts with `^`, the tag value must start with the pattern in order to
match. If the pattern ends with `$`, the tag value must end with the pattern in order to match.

Use both `^` and `$` for a string equality match. Favor strict equality patterns where possible, as
they are less likely to match unrelated values. For example, the pattern `Chuu` also matches the
value `Chuu's Friends`, while the pattern `^Chuu$` matches only the value `Chuu`.

If your pattern really does start with `^` or end with `$`, escape the character with a backslash.
For example, the pattern `\^.\$` matches the value `=^.$=`.

`flags` modifies the matching logic. The only available flag is `i`, which makes the match case
insensitive.

### Boolean Logic

Track matchers can be combined into a _matcher expression_ with the `and`, `or`, and `not`
operators:

- `genre:^K-Pop$ and label:^BlockBerry$` matches the tracks that match both matchers.
- `genre:^K-Pop$ or genre:^J-Pop$` matches the tracks that match at least one of the matchers.
- `not genre:^K-Pop$` matches the tracks that do not match the matcher.

`not` binds tighter than `and`, which binds tighter than `or`. Use parentheses to group differently.
For example, `genre:^K-Pop$ or genre:^J-Pop$ and not new:^true$` matches all K-Pop tracks, while
`(genre:^K-Pop$ or genre:^J-Pop$) and not new:^true$` leaves out the new ones.

The operators and parentheses are separated from the matchers by whitespace. Because of that, **a
matcher that contains whitespace or parentheses must be quoted**, with either single or double
quotes. Quotes work like they do in a Unix shell: they can open and close anywhere inside of a
matcher, and everything inside of them is literal. The following three matchers are the same:

- `"genre:Dream Pop"`
- `genre:"Dream Pop"`
- `genre:Dream" Pop"`

To match a literal quote, either wrap it in the other kind of quote, as in `"tracktitle:Don't"`, or
double it inside of a quoted section, as in `'tracktitle:Don''t'`. There are no backslash escapes.
Operators that are quoted, or that are part of a matcher, are not operators: `tracktitle:and` and
`tracktitle:"not"` are plain matchers.

A matcher expression can be used anywhere a matcher can: in `music rules run`, in stored rules, in
[ignore matchers](#ignoring-tracks), in the `print-all` commands, and in the
[views of the virtual filesystem](./VIRTUAL_FILESYSTEM.md#matchers).

Each matcher of an expression is tested against the whole track: `genre:^K-Pop$ and genre:^Dance$`
matches the tracks that have both genres. A release tag matches all tracks of its release, so
`not collage:^Road Trip$` matches the tracks of every release outside of the collage.

> [!NOTE]
> On the command line, the shell strips one layer of quotes before Music sees the matcher. Wrap the
> whole expression in one kind of quote, and quote the matchers inside of it with the other kind:
> `music rules run 'genre:"Dream Pop" and not label:"4AD"' 'genre/replace:Shoegaze'`.

### Actions

An action is a tuple of `(tags, pattern, flags, kind, *kind_specific_args)`.

`tags`, `pattern`, and `flags` together make up the _tag matcher_. The tag matcher determines which
tags and values of a matched track are modified, and has the same semantics as the track matcher.
The tag matcher may differ from the track matcher. For example, you can match tracks on
`label:^SUNSEASKY$`, and modify their `genre` tags.

By default, `tags` is `matched`, which means "act on the tags of the track matcher," and `pattern`
and `flags` are those of the track matcher. This default only exists if the track matcher is a single
matcher: the actions of a rule that combines matchers with [boolean logic](#boolean-logic) must
specify their `tags`. An action with the default tag matcher therefore only
modifies the values that the track matcher matched. If `tags` is set to anything other than
`matched`, the `pattern` no longer defaults to the track matcher's pattern. It defaults to null,
which matches all values.

`kind` determines what is done to the values that the tag matcher matched. There are six kinds of
actions, each of which has _kind-specific args_:

- `replace`: Replaces the tag value. Has one argument: `replacement`.
- `sed`: Executes a regex substitution on the tag value, with the syntax and the `\1` and
  `\g<name>` group references of Python's `re.sub`. Has two arguments: `pattern` and `replacement`.
- `split`: Splits a tag value into multiple values. Has one argument: `delimiter`, which is used to
  split the value. This action is only applicable to multi-value tags.
- `add`: Adds a value to the tag. Has one argument: `value`. This action is only applicable to
  multi-value tags.
- `delete`: Deletes the matched tag value. Takes no arguments.
- `copy`: Copies the value of another tag into the tag(s) being acted upon. Has one required
  argument, `source`, which is the tag to copy from, and an optional `sed` transform applied to the
  copied value. See [The Copy Action](#the-copy-action) for the full semantics.

### The Copy Action

The `copy` action duplicates the value of a `source` tag into the tag(s) being acted upon (the
destination). It is written as `copy:{source}` or, with an optional sed transform applied to the
copied value, `copy:{source}:sed:{pattern}:{replacement}`. For example:

- `edition/copy:catalognumber` sets the `edition` tag to the value of the `catalognumber` tag.
- `edition/copy:releasetitle:sed:Deluxe:Standard` copies `releasetitle` into `edition`, replacing
  `Deluxe` with `Standard` along the way.

The `source` may be any tag except `collage` and `playlist`, including tags that are not otherwise modifiable (such as `tracktotal`),
since the source tag is only ever read from.

Unlike the other actions, the copy action overwrites the destination tag(s) _wholesale_ with the
source value rather than transforming the destination's existing value. This means it also works
when the destination is empty (e.g. copying `genre` into an empty `descriptor` tag).

The copy action handles multi-value tags as follows:

- A single-value source copied into a single-value destination copies the string.
- A multi-value source copied into a multi-value destination copies the list of values.
- A single-value source copied into a multi-value destination becomes a single-element list.
- A multi-value source copied into a single-value destination is rejected as an error, since it
  would corrupt the single-value tag.

Because the destination is overwritten wholesale, the action's `pattern` filters the _source_
values (the values being copied) rather than the destination values. For example,
`descriptor:^Pop$/copy:genre` copies only the `genre` values that exactly equal `Pop` into
`descriptor`. The `sed` transform, if present, is applied to each copied value using the same
semantics as the standalone `sed` action (including `;`-splitting and empty-value removal for
multi-value destinations).

When a track tag is copied into a release tag (e.g. `releasetitle/copy:tracktitle`), the release has
many candidate sources, so the source is read from the first matched track of the release, ordered
by file path.

### Multi-Value Tags

Single-value tags are straightforward: if the tag value matches the pattern, the value is replaced,
substituted, or deleted.

Multi-value tags are more complicated. In a multi-value tag, only the values that match the pattern
are acted upon. For example, given the genres `[K-Pop, Dance-Pop, Contemporary R&B]` and the action
`genre:Pop/sed:p:b`, the result is `[K-Pob, Dance-Pob, Contemporary R&B]`: `Contemporary R&B` does
not contain `Pop` and is left untouched.

To act on all the values, set the pattern to null. The action then runs over every value in the
tag. This can be used to replace a tag entirely. For example, given the above three genres, the
action `genre:/replace:Hi;High` results in `[Hi, High]`.

Three more mechanics apply to multi-value tags:

- If a new value contains a `;`, it is split into multiple values, with `;` as the delimiter. This
  is how one value became the two values `[Hi, High]` above.
- If a new value is an empty string, it is removed from the result. Use this with the `sed` action
  to remove values based on a regex.
- The values in the tag are deduplicated. Without this, the previous example would have resulted in
  `[Hi, High, Hi, High, Hi, High]` instead of `[Hi, High]`.

## Rule Language

Rules are written in a small Domain Specific Language (DSL). The DSL is the only way to specify a
rule.

A matcher is written as `tags:pattern` or `tags:pattern:flags`. `tags` is a comma-delimited list of
tags, and `pattern` is a string. For example:

- `tracktitle:Hello`
- `tracktitle,releasetitle:^Hello`
- `tracktitle:Hello:i`
- `"tracktitle:Hello World"` _(matchers with whitespace or parentheses are quoted)_

Matchers are combined with `and`, `or`, `not`, and parentheses. For example:

- `tracktitle:Hello and not releasetitle:World`
- `(genre:^K-Pop$ or genre:^J-Pop$) and label:"Hello World"`

An action is written as `tags:pattern/kind:{kind_args}`. `tags` and `pattern` are optional, as they
default to the `tags` and `pattern` of the matcher. `kind` is one of the six action kinds, and
`kind_args` are the colon-delimited arguments of that kind of action. For example:

- `replace:Hi`
- `sed:.*:hi`
- `split: / `
- `add:Loony`
- `delete`
- `copy:catalognumber`
- `copy:releasetitle:sed:Deluxe:Standard`
- `genre/replace:K-Pop;Dance-Pop` _(pattern is optional)_
- `matched:new-pattern/replace:Hi` _(but tags must be specified if pattern is specified)_
- `matched:new-pattern:i/replace:Hi`
- `label:/delete` _(null pattern)_

Colons and slashes that are not delimiters must be escaped by doubling them. For example,
`sed:::://` replaces the `:` character with `/`. Quotes inside of a quoted section of a matcher are
escaped in the same way: `"tracktitle:say ""hi"""`. Actions are not quoted.

> [!NOTE]
> When writing `sed` actions in the shell or in TOML, escape your backslashes carefully. You may
> need to escape them twice: once for the shell or TOML, and once more for the regex.

The formal syntax is defined by the following grammar:

```
<trackmatcher> ::= <or-expr>
<or-expr>      ::= <and-expr> | <and-expr> 'or' <or-expr>
<and-expr>     ::= <not-expr> | <not-expr> 'and' <and-expr>
<not-expr>     ::= 'not' <not-expr> | '(' <or-expr> ')' | <matcher>
<matcher>      ::= <tags> ':' <pattern> | <tags> ':' <pattern> ':' <flags>
<tags>         ::= string | string ',' <tags>
<pattern>      ::= string | '^' string | string '$' | '^' string '$'
<flags>        ::= 'i' | ''

<action>            ::= <action-tagmatcher> '/' <subaction>  | <subaction>
<action-tagmatcher> ::= <tags> | <tags> ':' <pattern> | <tags> ':' <pattern> ':' <flags>
<subaction>         ::= <replace-action> | <sed-action> | <split-action> | <add-action> | <delete-action> | <copy-action>
<replace-action>    ::= 'replace' ':' string
<sed-action>        ::= 'sed' ':' string ':' string
<split-action>      ::= 'split' ':' string
<add-action>        ::= 'add' ':' string
<delete-action>     ::= 'delete'
<copy-action>       ::= 'copy' ':' <tag> | 'copy' ':' <tag> ':' 'sed' ':' string ':' string
```

## Ignoring Tracks

Tracks can be excluded from a rule with an _ignore matcher_. A track that matches an ignore matcher
is excluded from the rule even if it matches the track matcher.

On the command line, ignore matchers are specified with the `--ignore/-i` option:

```bash
$ music rules run '"artist: & "' 'split: & ' --ignore '"artist:^Eli & Fur$"'
# Multiple matchers may be specified by passing multiple --ignore/-i arguments.
$ music rules run '"artist: & "' 'split: & ' --ignore '"artist:^Eli & Fur$"' --ignore '"artist:^Above & Beyond$"'
```

In stored rules, ignore matchers are specified with the `ignore` key:

```toml
[[stored_metadata_rules]]
matcher = "'artist: & '"
actions = ["split: & "]
ignore = ["'artist:^Eli & Fur$'"]
```

## Dry Runs

Preview the changes of a rule without writing them with the `--dry-run/-d` flag. For example:

```bash
$ music rules run --dry-run 'releaseartist:^Chuu$' 'genre/add:K-Pop'

CHUU - 2023. Howl
      genre: [] -> ['K-Pop']
LOOΠΔ - 2017. Chuu
      genre: ['Kpop'] -> ['Kpop', 'K-Pop']
[01:14:57] INFO: This is a dry run, aborting. 7 tracks would have been modified.
```

Without `--dry-run`, the rules engine commands print the same preview and then ask for confirmation
before writing anything. Pass `--yes/-y` to skip the confirmation.

## Examples

The following rules show the rules engine applied to common cleanup tasks. Each is written as the
arguments of `music rules run`: a matcher followed by one or more actions.

Replace a genre, but only on the releases of two labels that are not in a collage:

```bash
$ music rules run '(label:^Kranky$ or label:"^Ghostly International$") and genre:^Electronic$ and not collage:^Keep$' 'genre:^Electronic$/replace:Ambient'
```

Rename a genre everywhere:

```bash
$ music rules run 'genre:^Hip-Hop$' 'replace:Hip Hop'
```

Replace one genre with multiple genres. A `;` in the replacement splits it into multiple values:

```bash
$ music rules run '"genre:^Alternative Pop/Rock$"' 'replace:Alternative Rock;Pop Rock'
```

Remove a placeholder label from every release that has it. Only the matched value is deleted; other
labels on the release are kept:

```bash
$ music rules run '"label:^[no label]$"' 'delete'
```

Remove all labels from the releases of one artist. The null pattern in `label:` selects every label:

```bash
$ music rules run 'releaseartist:^Chuu$' 'label:/delete'
```

Split artists that were tagged as a single name, except for the duos that really are one artist:

```bash
$ music rules run '"artist: & "' 'split: & ' --ignore '"artist:^Above & Beyond$"'
```

Set the release type of every release by "Various Artists". The matcher and the action use
different tags:

```bash
$ music rules run '"releaseartist:^Various Artists$"' 'releasetype/replace:compilation'
```

Strip a suffix from track titles with a regex. The `i` flag makes the matcher case insensitive, and
`(?i)` does the same for the regex:

```bash
$ music rules run '"tracktitle: - remastered$:i"' 'sed:(?i) - remastered$:'
```

Move edition information from the release title into the `edition` tag. The two actions run in
order on the same matched releases:

```bash
$ music rules run '"releasetitle: (Deluxe Edition)$"' 'sed: \(Deluxe Edition\)$:' 'edition/replace:Deluxe'
```

Tag every release that you have not listened to yet:

```bash
$ music rules run 'new:^true$' 'descriptor/add:unheard'
```

Mark every release rated 100 as a favorite:

```bash
$ music rules run 'rating:^100$' 'favorite/replace:true'
```
