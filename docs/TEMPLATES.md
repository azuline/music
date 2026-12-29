# Directory and Filename Templates

The directory and file names of releases and tracks are generated from templates. Each view of the
virtual filesystem has its own templates, as does the source directory, and all of them can be
customized.

> [!NOTE]
> The source directory templates are only applied to the source directory by the
> `music reflush` command, and by default only if the `rename_source_files` configuration
> option is true. See [Managing Releases](./RELEASES.md#reflush-tags-and-rename-source-files) for
> more details.

To customize a template, define it in your configuration file. The configuration keys for the
templates are:

```toml
[path_templates]
default.release = "..."
default.track = "..."
default.all_tracks = "..."
source.release = "..."
source.track = "..."
source.all_tracks = "..."
releases.release = "..."
releases.track = "..."
releases.all_tracks = "..."
releases_favorite.release = "..."
releases_favorite.track = "..."
releases_favorite.all_tracks = "..."
releases_new.release = "..."
releases_new.track = "..."
releases_new.all_tracks = "..."
releases_added_on.release = "..."
releases_added_on.track = "..."
releases_added_on.all_tracks = "..."
releases_released_on.release = "..."
releases_released_on.track = "..."
releases_released_on.all_tracks = "..."
artists.release = "..."
artists.track = "..."
artists.all_tracks = "..."
genres.release = "..."
genres.track = "..."
genres.all_tracks = "..."
descriptors.release = "..."
descriptors.track = "..."
descriptors.all_tracks = "..."
labels.release = "..."
labels.track = "..."
labels.all_tracks = "..."
loose_tracks.release = "..."
loose_tracks.track = "..."
loose_tracks.all_tracks = "..."
collages.release = "..."
collages.track = "..."
collages.all_tracks = "..."
playlists = "..."
```

Each view has a `release` template for release directory names, a `track` template for track
filenames, and an `all_tracks` template for the track filenames inside the flat `!All Tracks`
directories of the virtual filesystem (see
[Browsing the Virtual Filesystem](./VIRTUAL_FILESYSTEM.md)). Playlists have a single template for
the track filenames. Do not include the file extension in a track template; it is appended
automatically.

Every template that is not set falls back to the corresponding `default.xxx` template (except
`playlists`). If the `default.xxx` templates are not set either, they are:

```jinja2
{# "Default Default" Release Template #}

{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
{% if favorite %} [FAVORITE]{% endif %}{% if new %} [NEW]{% endif %}

{# "Default Default" Track Template #}

{% if disctotal > 1 %}{{ discnumber | rjust(2, '0') }}-{% endif %}{{ tracknumber | rjust(2, '0') }}.
{{ tracktitle }}
{% if trackartists.guest %}(feat. {{ trackartists.guest | artistsarrayfmt }}){% endif %}

{# "Default Default" All Tracks Template #}

{{ trackartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }} -
{{ tracktitle }}
```

A few views add a prefix to the default release template, so that their releases sort in a useful
order:

- `releases_added_on.release` is prefixed with `[{{ added_at[:10] }}] `.
- `releases_released_on.release` is prefixed with
  `[{{ originaldate or releasedate or '0000-00-00' }}] `.
- `collages.release` is prefixed with `{{ position }}. `.

And the `playlists` template defaults to:

```jinja2
{{ position }}.
{{ trackartists | artistsfmt }} -
{{ tracktitle }}
```

If you define [custom views](./VIRTUAL_FILESYSTEM.md#custom-views), each view can set its own
templates with its `path_templates.release`, `path_templates.track`, and `path_templates.all_tracks`
options. The templates that a view does not set fall back to the templates in `[path_templates]` for
its `entity`: a `release` view uses `releases.xxx`, an `artist` view uses `artists.xxx`, a `collage`
view uses `collages.xxx`, and so on. A `playlist` view only has a `track` template, which falls back to
`playlists`, and a `track` view only has a `track` template, which falls back to `releases.all_tracks`.
The `releases_new`, `releases_favorite`, `releases_added_on`, `releases_released_on`, and
`loose_tracks` templates are only used by the default views.

# Template Language

Templates are written in the Jinja templating language. See [Jinja's Template Designer
Documentation](https://jinja.palletsprojects.com/en/3.1.x/templates/).

Templates are rendered by [MiniJinja](https://docs.rs/minijinja/latest/minijinja/), an implementation
of Jinja in Rust. It supports the syntax of Jinja and renders values in the same format, with these
differences:

- The methods of Python values are not available. Use a filter instead:
  `{{ tracknumber | rjust(2, '0') }}` rather than `{{ tracknumber.rjust(2, '0') }}`, and
  `{{ releasetitle | upper }}` rather than `{{ releasetitle.upper() }}`.
- The `%` string formatting operator is not available: `{{ '%02d' % x }}` is an error. Use the
  `rjust` filter to pad a value.
- The builtin filters and tests are [those of
  MiniJinja](https://docs.rs/minijinja/latest/minijinja/filters/index.html#functions). Some of the
  less common filters of Jinja, such as `truncate` and `wordcount`, do not exist.

A template that uses one of these fails to render, and `music config preview-templates` reports it.
The default templates only use what MiniJinja supports.

After a template is evaluated, every run of whitespace characters (spaces, tabs, newlines, etc.) is
replaced with a single space. This lets you freely use multiple lines and comments when defining
your templates, like so:

```toml
[path_templates]
default.release = """
  {{ releaseartists | artistsfmt }} -
  {% if releasedate %}{{ releasedate.year }}.{% endif %}    {# Hi! This is a comment! #}
  {{ releasetitle }}
  {% if new %}[NEW]{% endif %}
"""
```

The following template variables are available for releases:

```python
added_at: str                        # ISO8601 timestamp of when the release was added to the library.
releasetitle: str
releasetype: str                     # The type of the release (e.g. single, ep, etc). One of the enums as defined in TAGGING_CONVENTIONS.md.
releasedate: str | None              # The date of this edition of the release.
originaldate: str | None             # The date of the first edition of the release.
compositiondate: str | None          # The date that the release was composed. Mainly of interest in classical music.
recordingdate: str | None            # The date that the release was recorded. Mainly of interest in classical music.
new: bool                            # The "new"-ness of the release. See RELEASES.md for documentation on this feature.
favorite: bool                       # The "favorite" status of the release. See RELEASES.md for documentation on this feature.
rating: int | None                   # The rating of the release (1-100), or None if unrated. See RELEASES.md for documentation on this feature.
disctotal: int                       # The number of discs in the release.
genres: list[str]
parentgenres: list[str]              # The parent genres of `genres`, excluding `genres`.
secondarygenres: list[str]           # The secondary/minor genres.
parentsecondarygenres: list[str]     # The parent genres of `secondarygenres`, excluding `secondarygenres`.
descriptors: list[str]
labels: list[str]
catalognumber: str | None
edition: str | None                  # The title of this edition of the release.
media: str | None                    # The media of this release, e.g. CD, Vinyl, Digital Media.
releaseartists: ArtistMapping        # All release artists: an object with 7 properties, each corresponding to one role.
releaseartists.main: list[Artist]    # The Artist object has a `name` property with the artist name.
releaseartists.guest: list[Artist]
releaseartists.remixer: list[Artist]
releaseartists.producer: list[Artist]
releaseartists.composer: list[Artist]
releaseartists.conductor: list[Artist]
releaseartists.djmixer: list[Artist]
position: str                        # If in a collage context, the zero-padded position of the release in the collage.
context.genre: str                   # The current genre being viewed in the Virtual Filesystem.
context.descriptor: str              # The current descriptor being viewed in the Virtual Filesystem.
context.label: str                   # The current label being viewed in the Virtual Filesystem.
context.artist: str                  # The current artist being viewed in the Virtual Filesystem.
context.collage: str                 # The current collage being viewed in the Virtual Filesystem.
context.playlist: str                # The current playlist being viewed in the Virtual Filesystem.
```

And the following template variables are available for tracks:

```python
added_at: str                        # ISO8601 timestamp of when the track's parent release was added to the library.
tracktitle: str
tracknumber: str
tracktotal: int                      # The number of tracks on this disc.
discnumber: str
disctotal: int                       # The number of discs in the release.
duration_seconds: int
trackartists: ArtistMapping          # All track artists: an object with 7 properties, each corresponding to one role.
trackartists.main: list[Artist]      # The Artist object has a `name` property with the artist name.
trackartists.guest: list[Artist]
trackartists.remixer: list[Artist]
trackartists.producer: list[Artist]
trackartists.composer: list[Artist]
trackartists.conductor: list[Artist]
trackartists.djmixer: list[Artist]
releasetitle: str
releasetype: str                     # The type of the track's release (e.g. single, ep, etc).
releasedate: str | None              # The date of this edition of the release.
originaldate: str | None             # The date of the first edition of the release.
compositiondate: str | None          # The date that the release was composed. Mainly of interest in classical music.
recordingdate: str | None            # The date that the release was recorded. Mainly of interest in classical music.
new: bool                            # The "new"-ness of the track's release.
favorite: bool                       # The "favorite" status of the track's release.
rating: int | None                   # The rating of the track's release (1-100), or None if unrated.
genres: list[str]
parentgenres: list[str]              # The parent genres of `genres`, excluding `genres`.
secondarygenres: list[str]           # The secondary/minor genres.
parentsecondarygenres: list[str]     # The parent genres of `secondarygenres`, excluding `secondarygenres`.
descriptors: list[str]
labels: list[str]
catalognumber: str | None
edition: str | None                  # The title of this edition of the release.
media: str | None                    # The media of this release, e.g. CD, Vinyl, Digital Media.
releaseartists: ArtistMapping        # All release artists: an object with 7 properties, each corresponding to one role.
releaseartists.main: list[Artist]    # The Artist object has a `name` property with the artist name.
releaseartists.guest: list[Artist]
releaseartists.remixer: list[Artist]
releaseartists.producer: list[Artist]
releaseartists.composer: list[Artist]
releaseartists.conductor: list[Artist]
releaseartists.djmixer: list[Artist]
position: str                        # If in a playlist context, the zero-padded position of the track in the playlist.
context.genre: str                   # The current genre being viewed in the Virtual Filesystem.
context.descriptor: str              # The current descriptor being viewed in the Virtual Filesystem.
context.label: str                   # The current label being viewed in the Virtual Filesystem.
context.artist: str                  # The current artist being viewed in the Virtual Filesystem.
context.collage: str                 # The current collage being viewed in the Virtual Filesystem.
context.playlist: str                # The current playlist being viewed in the Virtual Filesystem.
```

The date variables render as `YYYY-MM-DD`, or as `YYYY` if only the year is known (e.g. `2017-05-23`
or `2017`). Each date also exposes its `year`, `month`, and `day` parts, so `{{ releasedate.year }}`
always renders only the year.

`compositiondate` and `recordingdate` can be a range, which renders as `YYYY-YYYY` (e.g. `1804-1808`), or as the two
dates separated by a slash if either is a full date. Its `start` and `end` are the two dates of the
range, and its `year`, `month`, and `day` are those of the start, so `{{ compositiondate.year }}`
works for both a date and a range. A single date has no `start` and `end`; test for one to tell the
two apart:

```jinja2
{% if compositiondate.end %}{{ compositiondate.start.year }} to {{ compositiondate.end.year }}{% else %}{{ compositiondate.year }}{% endif %}
```

> [!NOTE]
> The template variables are named differently from the JSON keys printed by the `print` commands.
> For example, the templates use `parentgenres` and `secondarygenres`, while the JSON output uses
> `parent_genres` and `secondary_genres`. An undefined variable renders as an empty string, so a
> misspelled variable silently drops that piece of the name.

The following custom filters are also available:

```python
arrayfmt: (list[str]) -> str            # Formats an array of strings as x, y & z.
artistsarrayfmt: (list[Artist]) -> str  # Formats an array of Artist objects as x, y & z.
artistsfmt: ArtistMapping -> str        # Formats an ArtistMapping; puts guests in (feat. x) and producers in (prod. x).
releasetypefmt: str -> str              # Correctly capitalizes the all-lowercase release type enum value.
sortorder: str -> str                   # Formats an artist name as Lastname, Firstname.
lastname: str -> str                    # Formats an artist name as Lastname.
rjust: (value, width, fillchar=" ") -> str  # Pads the value on the left up to width, e.g. {{ tracknumber | rjust(2, '0') }}.
```

# Previewing Templates

The `music config preview-templates` command evaluates all of your templates with sample data, so
that you can check them before using them:

```bash
$ music config preview-templates
Source Directory - Release:
  Sample 1: Kim Lip - 2017. Kim Lip - Single [NEW]
  Sample 2: BTS - 2016. Young Forever (花樣年華)
  Sample 3: Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images
Source Directory - Track:
  Sample 1: 01. Eclipse.opus
  Sample 2: 02-05. House of Cards.opus
  Sample 3: 01-01. Gigues: Modéré.opus

1. Releases - Release:
  Sample 1: Kim Lip - 2017. Kim Lip - Single [NEW]
  Sample 2: BTS - 2016. Young Forever (花樣年華)
  Sample 3: Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images
1. Releases - Track:
  Sample 1: 01. Eclipse.opus
  Sample 2: 02-05. House of Cards.opus
  Sample 3: 01-01. Gigues: Modéré.opus
...
```

# Examples

For a complete example, see the templates in
[my configuration file](https://github.com/azuline/nixos/blob/master/home/rose/config.toml).
