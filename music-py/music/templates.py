"""
The templates module provides the ability to customize paths in the source directory and virtual
filesystem as MiniJinja templates. Users can specify different templates for different views in the
virtual filesystem.
"""

from __future__ import annotations

import dataclasses
from copy import deepcopy

from music import _rust
from music._rust import (
    InvalidPathTemplateError as InvalidPathTemplateError,
    PathTemplate as PathTemplate,
    evaluate_release_template as evaluate_release_template,
    evaluate_track_template as evaluate_track_template,
    get_sample_music as get_sample_music,
)


@dataclasses.dataclass
class PathTemplateTriad:
    release: PathTemplate
    track: PathTemplate
    all_tracks: PathTemplate

    def parse(self) -> None:
        """
        Attempt to compile the templates. This will raise an InvalidPathTemplateError if a template is
        invalid.
        """
        _rust.path_template_triad_parse(self)


DEFAULT_RELEASE_TEMPLATE = PathTemplate(
    """
{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
{% if favorite %} [FAVORITE]{% endif %}{% if new %} [NEW]{% endif %}
"""
)

DEFAULT_TRACK_TEMPLATE = PathTemplate(
    """
{% if disctotal > 1 %}{{ discnumber | rjust(2, '0') }}-{% endif %}{{ tracknumber | rjust(2, '0') }}.
{{ tracktitle }}
{% if trackartists.guest %}(feat. {{ trackartists.guest | artistsarrayfmt }}){% endif %}
"""
)

DEFAULT_ALL_TRACKS_TEMPLATE = PathTemplate(
    """
{{ trackartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }} -
{{ tracktitle }}
"""
)

DEFAULT_TEMPLATE_PAIR = PathTemplateTriad(
    release=DEFAULT_RELEASE_TEMPLATE,
    track=DEFAULT_TRACK_TEMPLATE,
    all_tracks=DEFAULT_ALL_TRACKS_TEMPLATE,
)


@dataclasses.dataclass
class PathTemplateConfig:
    source: PathTemplateTriad
    releases: PathTemplateTriad
    releases_favorite: PathTemplateTriad
    releases_new: PathTemplateTriad
    releases_added_on: PathTemplateTriad
    releases_released_on: PathTemplateTriad
    artists: PathTemplateTriad
    genres: PathTemplateTriad
    descriptors: PathTemplateTriad
    labels: PathTemplateTriad
    loose_tracks: PathTemplateTriad
    collages: PathTemplateTriad
    playlists: PathTemplate

    @classmethod
    def with_defaults(
        cls,
        default_triad: PathTemplateTriad = DEFAULT_TEMPLATE_PAIR,
    ) -> PathTemplateConfig:
        return PathTemplateConfig(
            source=deepcopy(default_triad),
            releases=deepcopy(default_triad),
            releases_favorite=deepcopy(default_triad),
            releases_new=deepcopy(default_triad),
            releases_added_on=PathTemplateTriad(
                release=PathTemplate("[{{ added_at[:10] }}] " + default_triad.release.text),
                track=deepcopy(default_triad.track),
                all_tracks=deepcopy(default_triad.all_tracks),
            ),
            releases_released_on=PathTemplateTriad(
                release=PathTemplate(
                    "[{{ originaldate or releasedate or '0000-00-00' }}] " + default_triad.release.text
                ),
                track=deepcopy(default_triad.track),
                all_tracks=deepcopy(default_triad.all_tracks),
            ),
            artists=deepcopy(default_triad),
            genres=deepcopy(default_triad),
            descriptors=deepcopy(default_triad),
            labels=deepcopy(default_triad),
            loose_tracks=deepcopy(default_triad),
            collages=PathTemplateTriad(
                release=PathTemplate("{{ position }}. " + default_triad.release.text),
                track=deepcopy(default_triad.track),
                all_tracks=deepcopy(default_triad.all_tracks),
            ),
            playlists=PathTemplate(
                """
{{ position }}.
{{ trackartists | artistsfmt }} -
{{ tracktitle }}
"""
            ),
        )

    def parse(self) -> None:
        """
        Attempt to compile all the templates. This will raise an InvalidPathTemplateError if a template
        is invalid.
        """
        _rust.path_template_config_parse(self)


@dataclasses.dataclass
class PathContext:
    genre: str | None
    artist: str | None
    label: str | None
    descriptor: str | None
    collage: str | None
    playlist: str | None
