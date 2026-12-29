"""The dataclasses that the functions of the Rust library exchange, and the re-exports of those
functions. This module has no logic of its own: the library is the `music` crate.
"""

from __future__ import annotations

import dataclasses
import functools
import logging
import logging.handlers
import os
import re
import sys
import tomllib
from collections.abc import Callable, Iterator, Sequence
from copy import deepcopy
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Literal

import appdirs
import tomli_w

from music import _rust
from music._rust import (
    IMMEDIATE_CHILD_GENRES as IMMEDIATE_CHILD_GENRES,
    TRANSITIVE_CHILD_GENRES as TRANSITIVE_CHILD_GENRES,
    TRANSITIVE_PARENT_GENRES as TRANSITIVE_PARENT_GENRES,
    VERSION as VERSION,
    ArtistDoesNotExistError as ArtistDoesNotExistError,
    CollageAlreadyExistsError as CollageAlreadyExistsError,
    CollageDoesNotExistError as CollageDoesNotExistError,
    CollageModifiedDuringEditError as CollageModifiedDuringEditError,
    ConfigDecodeError as ConfigDecodeError,
    ConfigNotFoundError as ConfigNotFoundError,
    DescriptionMismatchError as DescriptionMismatchError,
    DescriptorDoesNotExistError as DescriptorDoesNotExistError,
    GenreDoesNotExistError as GenreDoesNotExistError,
    InvalidConfigValueError as InvalidConfigValueError,
    InvalidCoverArtFileError as InvalidCoverArtFileError,
    InvalidPathTemplateError as InvalidPathTemplateError,
    InvalidRatingValueError as InvalidRatingValueError,
    InvalidReleaseEditResumeFileError as InvalidReleaseEditResumeFileError,
    InvalidReplacementValueError as InvalidReplacementValueError,
    InvalidRuleError as InvalidRuleError,
    LabelDoesNotExistError as LabelDoesNotExistError,
    MissingConfigKeyError as MissingConfigKeyError,
    MissingConfirmerError as MissingConfirmerError,
    MusicDate as MusicDate,
    MusicDateRange as MusicDateRange,
    MusicError as MusicError,
    MusicExpectedError as MusicExpectedError,
    PathTemplate as PathTemplate,
    PlaylistAlreadyExistsError as PlaylistAlreadyExistsError,
    PlaylistDoesNotExistError as PlaylistDoesNotExistError,
    PlaylistModifiedDuringEditError as PlaylistModifiedDuringEditError,
    ReleaseDoesNotExistError as ReleaseDoesNotExistError,
    ReleaseEditFailedError as ReleaseEditFailedError,
    TrackDoesNotExistError as TrackDoesNotExistError,
    TrackTagNotAllowedError as TrackTagNotAllowedError,
    UnknownArtistRoleError as UnknownArtistRoleError,
    UnsupportedFiletypeError as UnsupportedFiletypeError,
    UnsupportedTagValueTypeError as UnsupportedTagValueTypeError,
    add_release_to_collage as add_release_to_collage,
    add_track_to_playlist as add_track_to_playlist,
    artist_exists as artist_exists,
    collage_path as collage_path,
    create_collage as create_collage,
    create_playlist as create_playlist,
    create_single_release as create_single_release,
    delete_collage as delete_collage,
    delete_playlist as delete_playlist,
    delete_playlist_cover_art as delete_playlist_cover_art,
    delete_release as delete_release,
    delete_release_cover_art as delete_release_cover_art,
    descriptor_exists as descriptor_exists,
    evaluate_release_template as evaluate_release_template,
    evaluate_track_template as evaluate_track_template,
    execute_metadata_rule as execute_metadata_rule,
    execute_stored_metadata_rules as execute_stored_metadata_rules,
    expand_case_insensitive_matcher as expand_case_insensitive_matcher,
    filter_releases as filter_releases,
    filter_tracks as filter_tracks,
    find_release_datafile as find_release_datafile,
    find_releases_matching_rule as find_releases_matching_rule,
    find_releases_with_matching_track as find_releases_with_matching_track,
    find_tracks_matching_rule as find_tracks_matching_rule,
    format_artist_string as format_artist_string,
    genre_exists as genre_exists,
    get_collage as get_collage,
    get_collage_releases as get_collage_releases,
    get_playlist as get_playlist,
    get_playlist_tracks as get_playlist_tracks,
    get_release as get_release,
    get_release_logtext as get_release_logtext,
    get_sample_music as get_sample_music,
    get_track as get_track,
    get_track_logtext as get_track_logtext,
    get_tracks_of_release as get_tracks_of_release,
    get_tracks_of_releases as get_tracks_of_releases,
    label_exists as label_exists,
    list_artists as list_artists,
    list_case_variants as list_case_variants,
    list_collages as list_collages,
    list_descriptors as list_descriptors,
    list_genres as list_genres,
    list_labels as list_labels,
    list_matchers as list_matchers,
    list_playlists as list_playlists,
    list_reflushable_track_ids as list_reflushable_track_ids,
    list_release_ids_in_collages as list_release_ids_in_collages,
    list_releases as list_releases,
    list_releases_of_tracks as list_releases_of_tracks,
    list_tag_entities_of_releases as list_tag_entities_of_releases,
    list_track_ids_in_playlists as list_track_ids_in_playlists,
    list_tracks as list_tracks,
    make_release_logtext as make_release_logtext,
    make_track_logtext as make_track_logtext,
    matches_pattern as matches_pattern,
    maybe_invalidate_cache_database as maybe_invalidate_cache_database,
    normalize_unicode as normalize_unicode,
    parse_artist_string as parse_artist_string,
    playlist_path as playlist_path,
    read_audio_file_state as read_audio_file_state,
    read_embedded_arts as read_embedded_arts,
    reflush_releases as reflush_releases,
    release_within_collage as release_within_collage,
    remove_embedded_arts as remove_embedded_arts,
    remove_release_from_collage as remove_release_from_collage,
    remove_track_from_playlist as remove_track_from_playlist,
    rename_collage as rename_collage,
    rename_playlist as rename_playlist,
    run_actions_on_release as run_actions_on_release,
    run_actions_on_track as run_actions_on_track,
    sanitize_dirname as sanitize_dirname,
    sanitize_filename as sanitize_filename,
    serialize_collage as serialize_collage,
    serialize_playlist as serialize_playlist,
    serialize_release_metadata as serialize_release_metadata,
    set_playlist_cover_art as set_playlist_cover_art,
    set_release_cover_art as set_release_cover_art,
    set_release_rating as set_release_rating,
    toggle_release_favorite as toggle_release_favorite,
    toggle_release_new as toggle_release_new,
    track_within_playlist as track_within_playlist,
    track_within_release as track_within_release,
    update_cache as update_cache,
    update_cache_evict_nonexistent_collages as update_cache_evict_nonexistent_collages,
    update_cache_evict_nonexistent_playlists as update_cache_evict_nonexistent_playlists,
    update_cache_evict_nonexistent_releases as update_cache_evict_nonexistent_releases,
    update_cache_for_collages as update_cache_for_collages,
    update_cache_for_playlists as update_cache_for_playlists,
    update_cache_for_releases as update_cache_for_releases,
    upsert_collage as upsert_collage,
    upsert_playlist as upsert_playlist,
    upsert_release_metadata as upsert_release_metadata,
    write_lock as write_lock,
)

# common


@dataclasses.dataclass
class Artist:
    name: str
    alias: bool = False

    def __hash__(self) -> int:
        return hash((self.name, self.alias))


@dataclasses.dataclass
class ArtistMapping:
    main: list[Artist] = dataclasses.field(default_factory=list)
    guest: list[Artist] = dataclasses.field(default_factory=list)
    remixer: list[Artist] = dataclasses.field(default_factory=list)
    producer: list[Artist] = dataclasses.field(default_factory=list)
    composer: list[Artist] = dataclasses.field(default_factory=list)
    conductor: list[Artist] = dataclasses.field(default_factory=list)
    djmixer: list[Artist] = dataclasses.field(default_factory=list)

    @property
    def all(self) -> list[Artist]:
        return uniq(
            self.main + self.guest + self.remixer + self.producer + self.composer + self.conductor + self.djmixer
        )

    def dump(self) -> dict[str, Any]:
        return dataclasses.asdict(self)

    def items(self) -> Iterator[tuple[str, list[Artist]]]:
        yield "main", self.main
        yield "guest", self.guest
        yield "remixer", self.remixer
        yield "producer", self.producer
        yield "composer", self.composer
        yield "conductor", self.conductor
        yield "djmixer", self.djmixer


def uniq[T](xs: list[T]) -> list[T]:
    rv: list[T] = []
    seen: set[T] = set()
    for x in xs:
        if x not in seen:
            rv.append(x)
            seen.add(x)
    return rv


__logging_initialized: set[str | None] = set()


def initialize_logging(logger_name: str | None = None, output: Literal["stderr", "file"] = "stderr") -> None:
    if logger_name in __logging_initialized:
        return
    __logging_initialized.add(logger_name)

    logger = logging.getLogger(logger_name)

    # appdirs by default has Unix log to $XDG_CACHE_HOME, but I'd rather write logs to $XDG_STATE_HOME.
    log_home = Path(appdirs.user_state_dir("music"))
    if appdirs.system == "darwin":
        log_home = Path(appdirs.user_log_dir("music"))

    log_home.mkdir(parents=True, exist_ok=True)
    log_file = log_home / "music.log"

    # Useful for debugging problems with the virtual FS, since pytest doesn't capture that debug logging
    # output.
    log_despite_testing = os.environ.get("LOG_TEST", False)

    # Add a logging handler for stdout unless we are testing. Pytest
    # captures logging output on its own, so by default, we do not attach our own.
    if "pytest" not in sys.modules or log_despite_testing:  # pragma: no cover
        simple_formatter = logging.Formatter(
            "[%(asctime)s] %(levelname)s: %(message)s",
            datefmt="%H:%M:%S",
        )
        verbose_formatter = logging.Formatter(
            "[ts=%(asctime)s.%(msecs)03d] [pid=%(process)d] [src=%(name)s:%(lineno)s] %(levelname)s: %(message)s",
            datefmt="%Y-%m-%d %H:%M:%S",
        )

        if output == "stderr":
            stream_handler = logging.StreamHandler(sys.stderr)
            stream_handler.setFormatter(simple_formatter if not log_despite_testing else verbose_formatter)
            logger.addHandler(stream_handler)

        if output == "file":
            file_handler = logging.handlers.RotatingFileHandler(
                log_file,
                maxBytes=20 * 1024 * 1024,
                backupCount=10,
            )
            file_handler.setFormatter(verbose_formatter)
            file_handler.setLevel(logging.INFO)
            logger.addHandler(file_handler)


# genre_hierarchy

# rule_parser


class RuleSyntaxError(InvalidRuleError):
    def __init__(self, *, rule_name: str, rule: str, index: int, feedback: str) -> None:
        self.rule_name = rule_name
        self.rule = rule
        self.index = index
        self.feedback = feedback
        super().__init__(str(self))

    def __str__(self) -> str:
        return self._format(caret="^", feedback=self.feedback)

    @property
    def str_click(self) -> str:
        """The same error message as `str(self)`, but styled for display in a terminal."""
        return self._format(
            caret="\x1b[31m^\x1b[0m",
            feedback=f"\x1b[1m{self.feedback}\x1b[0m",
        )

    def _format(self, *, caret: str, feedback: str) -> str:
        return f"""\
Failed to parse {self.rule_name}, invalid syntax:

    {self.rule}
    {" " * self.index}{caret}
    {" " * self.index}{feedback}
"""


Tag = Literal[
    "tracktitle",
    "trackartist[main]",
    "trackartist[guest]",
    "trackartist[remixer]",
    "trackartist[producer]",
    "trackartist[composer]",
    "trackartist[conductor]",
    "trackartist[djmixer]",
    "tracknumber",
    "tracktotal",
    "discnumber",
    "disctotal",
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "catalognumber",
    "media",
    "edition",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "new",
    "favorite",
    "rating",
    "collage",
    "playlist",
]

ExpandableTag = Tag | Literal["artist", "trackartist", "releaseartist"]

# Map of a tag to its "resolved" tags. Most tags simply resolve to themselves; however, we let
# certain tags be aliases for multiple other tags, purely for convenience.
ALL_TAGS: dict[ExpandableTag, list[Tag]] = {
    "tracktitle": ["tracktitle"],
    "trackartist": [
        "trackartist[main]",
        "trackartist[guest]",
        "trackartist[remixer]",
        "trackartist[producer]",
        "trackartist[composer]",
        "trackartist[conductor]",
        "trackartist[djmixer]",
    ],
    "trackartist[main]": ["trackartist[main]"],
    "trackartist[guest]": ["trackartist[guest]"],
    "trackartist[remixer]": ["trackartist[remixer]"],
    "trackartist[producer]": ["trackartist[producer]"],
    "trackartist[composer]": ["trackartist[composer]"],
    "trackartist[conductor]": ["trackartist[conductor]"],
    "trackartist[djmixer]": ["trackartist[djmixer]"],
    "tracknumber": ["tracknumber"],
    "tracktotal": ["tracktotal"],
    "discnumber": ["discnumber"],
    "disctotal": ["disctotal"],
    "releasetitle": ["releasetitle"],
    "releaseartist": [
        "releaseartist[main]",
        "releaseartist[guest]",
        "releaseartist[remixer]",
        "releaseartist[producer]",
        "releaseartist[composer]",
        "releaseartist[conductor]",
        "releaseartist[djmixer]",
    ],
    "releaseartist[main]": ["releaseartist[main]"],
    "releaseartist[guest]": ["releaseartist[guest]"],
    "releaseartist[remixer]": ["releaseartist[remixer]"],
    "releaseartist[producer]": ["releaseartist[producer]"],
    "releaseartist[composer]": ["releaseartist[composer]"],
    "releaseartist[conductor]": ["releaseartist[conductor]"],
    "releaseartist[djmixer]": ["releaseartist[djmixer]"],
    "releasetype": ["releasetype"],
    "releasedate": ["releasedate"],
    "originaldate": ["originaldate"],
    "compositiondate": ["compositiondate"],
    "recordingdate": ["recordingdate"],
    "edition": ["edition"],
    "catalognumber": ["catalognumber"],
    "media": ["media"],
    "genre": ["genre"],
    "secondarygenre": ["secondarygenre"],
    "descriptor": ["descriptor"],
    "label": ["label"],
    "new": ["new"],
    "favorite": ["favorite"],
    "rating": ["rating"],
    "collage": ["collage"],
    "playlist": ["playlist"],
    "artist": [
        "trackartist[main]",
        "trackartist[guest]",
        "trackartist[remixer]",
        "trackartist[producer]",
        "trackartist[composer]",
        "trackartist[conductor]",
        "trackartist[djmixer]",
        "releaseartist[main]",
        "releaseartist[guest]",
        "releaseartist[remixer]",
        "releaseartist[producer]",
        "releaseartist[composer]",
        "releaseartist[conductor]",
        "releaseartist[djmixer]",
    ],
}

MODIFIABLE_TAGS: list[Tag] = [
    "tracktitle",
    "trackartist[main]",
    "trackartist[guest]",
    "trackartist[remixer]",
    "trackartist[producer]",
    "trackartist[composer]",
    "trackartist[conductor]",
    "trackartist[djmixer]",
    "tracknumber",
    "discnumber",
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "new",
    "favorite",
    "rating",
]

SINGLE_VALUE_TAGS: list[Tag] = [
    "tracktitle",
    "tracknumber",
    "tracktotal",
    "discnumber",
    "disctotal",
    "releasetitle",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "new",
    "favorite",
    "rating",
]

RELEASE_TAGS: list[Tag] = [
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "disctotal",
    "new",
    "favorite",
    "rating",
    "collage",
]

# The collages that a release is in and the playlists that a track is in. They are stored in the
# collages and playlists rather than on the release or track, so they can only be matched on.
COLLECTION_TAGS: list[Tag] = ["collage", "playlist"]


@dataclasses.dataclass
class ReplaceAction:
    """
    Replaces the matched tag with `replacement`. For multi-valued tags, `;` is treated as a
    delimiter between multiple replacement values.
    """

    replacement: str


@dataclasses.dataclass
class SedAction:
    """
    Executes a regex substitution on a tag value.
    """

    src: re.Pattern[str]
    dst: str


@dataclasses.dataclass
class SplitAction:
    """
    Splits a tag into multiple tags on the provided delimiter. This action is only allowed on
    multi-value tags.
    """

    delimiter: str


@dataclasses.dataclass
class AddAction:
    """
    Adds a value to the tag. This action is only allowed on multi-value tags. If the value already
    exists, this action No-Ops.
    """

    value: str


@dataclasses.dataclass
class DeleteAction:
    """
    Deletes the tag value.
    """


@dataclasses.dataclass
class CopyAction:
    """
    Copies the value of the `source` tag into the tag(s) being acted upon. Optionally applies a sed
    substitution to the copied value before writing it to the destination tag(s).

    Unlike other actions, the copy action overwrites the destination tag(s) wholesale with the
    source tag's value. When a pattern is set on the action, it filters the source values (the
    values being copied), since the destination is fully overwritten.
    """

    source: Tag
    sed: SedAction | None = None


# All concrete (non-alias) tags. These are the tags that may be used as a copy action's source. We
# allow all of the tags that are stored on the release or track, including non-modifiable tags such
# as `tracktotal`, since we only read from the source tag.
COPYABLE_TAGS: list[Tag] = uniq([rt for resolved in ALL_TAGS.values() for rt in resolved if rt not in COLLECTION_TAGS])


@dataclasses.dataclass(slots=True)
class Pattern:
    # Substring match with support for `^$` strict start / strict end matching.
    needle: str
    strict_start: bool = False
    strict_end: bool = False
    case_insensitive: bool = False

    def __init__(
        self,
        # The starting `^` and the trailing `$` are parsed to set strict_start/strict_end if they
        # are not passed explicitly. If they are passed explicitly, the needle is untouched. They
        # can be escaped with backslashes.
        needle: str,
        # Sets both strict_start and strict_end to true.
        strict: bool = False,
        strict_start: bool = False,
        strict_end: bool = False,
        case_insensitive: bool = False,
    ):
        self.needle = needle
        self.strict_start = strict_start or strict
        self.strict_end = strict_end or strict
        if not self.strict_start:
            if self.needle.startswith("^"):
                self.strict_start = True
                self.needle = self.needle[1:]
            elif self.needle.startswith(r"\^"):
                self.needle = self.needle[1:]
        if not self.strict_end:
            if self.needle.endswith(r"\$"):
                self.needle = self.needle[:-2] + "$"
            elif self.needle.endswith("$"):
                self.strict_end = True
                self.needle = self.needle[:-1]
        self.case_insensitive = case_insensitive

    def __str__(self) -> str:
        return _rust.pattern_str(self)


@dataclasses.dataclass(slots=True)
class Matcher:
    # Tags to test against the pattern. If any tags match the pattern, the action will be ran
    # against the track.
    tags: list[Tag]
    # The pattern to test the tag against.
    pattern: Pattern

    def __init__(self, tags: Sequence[ExpandableTag], pattern: Pattern) -> None:
        _tags: list[Tag] = []
        for t in tags:
            _tags.extend(ALL_TAGS[t])
        self.tags = uniq(_tags)
        self.pattern = pattern

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)

    @classmethod
    def parse(cls, raw: str, *, rule_name: str = "matcher") -> MatcherExpression:
        """
        Parse a matcher expression: one or more `tags:pattern` matchers, combined with the `and`,
        `or`, and `not` operators and grouped with parentheses. See `_MatcherExpressionParser`.
        """
        return _rust.matcher_parse(cls, raw, rule_name=rule_name)


@dataclasses.dataclass(slots=True)
class MatcherAnd:
    """Matches if every operand matches."""

    operands: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


@dataclasses.dataclass(slots=True)
class MatcherOr:
    """Matches if any operand matches."""

    operands: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


@dataclasses.dataclass(slots=True)
class MatcherNot:
    """Matches if the operand does not match."""

    operand: MatcherExpression

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


# A boolean expression of matchers. A lone `Matcher` is the simplest expression.
MatcherExpression = Matcher | MatcherAnd | MatcherOr | MatcherNot


@dataclasses.dataclass(slots=True)
class Action:
    # The tags to apply the action on. Defaults to the tag that the pattern matched.
    tags: list[Tag]
    # The behavior of the action, along with behavior-specific parameters.
    behavior: ReplaceAction | SedAction | SplitAction | AddAction | DeleteAction | CopyAction
    # Only apply the action on values that match this pattern. None means that all values are acted
    # upon.
    pattern: Pattern | None = None

    def __init__(
        self,
        tags: Sequence[ExpandableTag],
        behavior: ReplaceAction | SedAction | SplitAction | AddAction | DeleteAction | CopyAction,
        pattern: Pattern | None = None,
    ) -> None:
        _tags: list[Tag] = []
        for t in tags:
            _tags.extend(ALL_TAGS[t])
        self.tags = uniq(_tags)
        self.behavior = behavior
        self.pattern = pattern

    def __str__(self) -> str:
        return _rust.action_str(self)

    @classmethod
    def parse(
        cls,
        raw: str,
        action_number: int | None = None,
        # If there is a matcher for the action, pass it here to set the defaults. Only a single
        # matcher has tags and a pattern to default to: an action of a rule whose matcher combines
        # several matchers must specify its own tags.
        matcher: MatcherExpression | None = None,
    ) -> Action:
        return _rust.action_parse(cls, raw, action_number, matcher)


@dataclasses.dataclass
class Rule:
    matcher: MatcherExpression
    actions: list[Action]
    ignore: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.rule_str(self)

    @classmethod
    def parse(
        cls,
        matcher: str,
        actions: list[str],
        ignore: list[str] | None = None,
    ) -> Rule:
        return _rust.rule_parse(cls, matcher, actions, ignore)


# templates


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


# audiotags


SUPPORTED_AUDIO_EXTENSIONS = [
    ".mp3",
    ".m4a",
    ".ogg",
    ".opus",
    ".flac",
]

SUPPORTED_RELEASE_TYPES = [
    "album",
    "single",
    "ep",
    "compilation",
    "anthology",
    "soundtrack",
    "live",
    "remix",
    "djmix",
    "mixtape",
    "other",
    "bootleg",
    "loosetrack",
    "demo",
    "unknown",
]


@dataclass
class AudioTags:
    id: str | None
    release_id: str | None

    tracktitle: str | None
    tracknumber: str | None
    tracktotal: int | None
    discnumber: str | None
    disctotal: int | None
    trackartists: ArtistMapping

    releasetitle: str | None
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    genre: list[str]
    secondarygenre: list[str]
    descriptor: list[str]
    edition: str | None
    label: list[str]
    catalognumber: str | None
    media: str | None
    releaseartists: ArtistMapping

    duration_sec: int
    path: Path

    @classmethod
    def from_file(cls, p: Path) -> AudioTags:
        """Read the tags of an audio file on disk."""
        return _rust.audio_tags_from_file(cls, p)

    def flush(self, c: Config, *, validate: bool = True) -> None:
        """
        Flush the current tags to the file on disk. The file is left untouched, and keeps its mtime,
        if it already stores exactly these tags in the canonical format.
        """
        _rust.audio_tags_flush(self, c, validate=validate)


@dataclass
class AudioFileState:
    """What the read cache remembers about an audio file so that a reflush can skip it."""

    tags: AudioTags
    # Whether flushing the tags back unmodified would change the file, meaning that the file does not
    # yet store its tags in the canonical format.
    needs_tag_flush: bool
    has_embedded_art: bool


# config


VirtualViewEntity = Literal["release", "track", "artist", "genre", "descriptor", "label", "collage", "playlist"]

# The path templates that can be set on a view. Tracks and playlists are flat lists of tracks.
VIEW_TEMPLATE_KEYS: dict[VirtualViewEntity, list[str]] = {
    "release": ["release", "track", "all_tracks"],
    "track": ["track"],
    "artist": ["release", "track", "all_tracks"],
    "genre": ["release", "track", "all_tracks"],
    "descriptor": ["release", "track", "all_tracks"],
    "label": ["release", "track", "all_tracks"],
    "collage": ["release", "track", "all_tracks"],
    "playlist": ["track"],
}


@dataclass(frozen=True)
class VirtualViewConfig:
    """
    A top-level directory of the virtual filesystem.

    A view lists every entity of one kind. If it has a matcher, it only lists the releases and tracks
    that match, and the entities that have at least one of them. Collage and playlist views cannot
    have a matcher.
    """

    # The name of the directory.
    name: str
    entity: VirtualViewEntity
    # Views are part of the virtual filesystem's cache keys, so they must be hashable. Names are
    # unique, so we can exclude the unhashable fields.
    matcher: MatcherExpression | None = field(hash=False)
    # Views without release directories only use the `track` template. See VIEW_TEMPLATE_KEYS.
    path_templates: PathTemplateTriad = field(hash=False, repr=False)

    @classmethod
    def defaults(cls, t: PathTemplateConfig) -> list[VirtualViewConfig]:
        """The views to use when none are configured. They are documented in VIRTUAL_FILESYSTEM.md."""

        def strict(tag: Literal["new", "favorite", "releasetype"], value: str) -> Matcher:
            return Matcher([tag], Pattern(value, strict=True))

        return [
            cls("1. Releases", "release", None, t.releases),
            cls("1. Releases - New", "release", strict("new", "true"), t.releases_new),
            cls("1. Releases - Favorites", "release", strict("favorite", "true"), t.releases_favorite),
            cls("1. Releases - Added On", "release", None, t.releases_added_on),
            cls("1. Releases - Released On", "release", None, t.releases_released_on),
            cls("2. Artists", "artist", None, t.artists),
            cls("3. Genres", "genre", None, t.genres),
            cls("4. Descriptors", "descriptor", None, t.descriptors),
            cls("5. Labels", "label", None, t.labels),
            cls("6. Loose Tracks", "release", strict("releasetype", "loosetrack"), t.loose_tracks),
            cls("7. Collages", "collage", None, t.collages),
            cls("8. Playlists", "playlist", None, cls.default_templates("playlist", t)),
        ]

    @staticmethod
    def default_templates(entity: VirtualViewEntity, t: PathTemplateConfig) -> PathTemplateTriad:
        """The templates of a configured view that does not set its own."""
        if entity == "track":
            return PathTemplateTriad(t.releases.release, t.releases.all_tracks, t.releases.all_tracks)
        if entity == "playlist":
            return PathTemplateTriad(t.collages.release, t.playlists, t.playlists)
        return {
            "release": t.releases,
            "artist": t.artists,
            "genre": t.genres,
            "descriptor": t.descriptors,
            "label": t.labels,
            "collage": t.collages,
        }[entity]


@dataclass(frozen=True)
class VirtualFSConfig:
    mount_dir: Path

    # The top-level directories, in order.
    views: list[VirtualViewConfig]

    artists_whitelist: list[str] | None
    genres_whitelist: list[str] | None
    descriptors_whitelist: list[str] | None
    labels_whitelist: list[str] | None
    artists_blacklist: list[str] | None
    genres_blacklist: list[str] | None
    descriptors_blacklist: list[str] | None
    labels_blacklist: list[str] | None
    # Names prefixed with `pinned_prefix` in their virtual filesystem views so that they sort first.
    artists_pinned: list[str]
    genres_pinned: list[str]
    descriptors_pinned: list[str]
    labels_pinned: list[str]
    pinned_prefix: str

    hide_genres_with_only_new_releases: bool
    hide_descriptors_with_only_new_releases: bool
    hide_labels_with_only_new_releases: bool


@dataclass(frozen=True)
class Config:
    music_source_dir: Path
    cache_dir: Path
    # Maximum parallel threads for cache updates and tag writes. Defaults to nproc.
    max_proc: int
    ignore_release_directories: list[str]

    rename_source_files: bool
    extract_embedded_cover_arts: bool
    max_filename_bytes: int
    cover_art_stems: list[str]
    valid_art_exts: list[str]
    write_parent_genres: bool

    # A map from parent artist -> subartists.
    artist_aliases_map: dict[str, list[str]]
    # A map from subartist -> parent artists.
    artist_aliases_parents_map: dict[str, list[str]]

    # A map from parent label -> sublabels.
    label_aliases_map: dict[str, list[str]]
    # A map from sublabel -> parent labels.
    label_aliases_parents_map: dict[str, list[str]]

    path_templates: PathTemplateConfig
    stored_metadata_rules: list[Rule]

    vfs: VirtualFSConfig

    @classmethod
    def parse(cls, config_path_override: Path | None = None) -> Config:
        # As we parse, delete consumed values from the data dictionary. If any are left over at the
        # end of the config, warn that unknown config keys were found.
        return _rust.config_parse(cls, config_path_override)

    @functools.cached_property
    def valid_cover_arts(self) -> list[str]:
        return [s + "." + e for s in self.cover_art_stems for e in self.valid_art_exts]

    @functools.cached_property
    def cache_database_path(self) -> Path:
        return self.cache_dir / "cache.sqlite3"

    @functools.cached_property
    def watchdog_pid_path(self) -> Path:
        return self.cache_dir / "watchdog.pid"

    @functools.cached_property
    def vfs_pids_dir(self) -> Path:
        # One file per mounted virtual filesystem, named after the PID of its process.
        return self.cache_dir / "vfs-pids"

    def validate_path_templates_expensive(self) -> None:
        """
        Validate all the path templates. This is expensive, so we don't do it when reading the
        configuration, only on demand.
        """
        try:
            self.path_templates.parse()
        except InvalidPathTemplateError as e:
            raise InvalidConfigValueError(f"Invalid path template in for template {e.key}: {e}") from e
        for i, view in enumerate(self.vfs.views):
            try:
                view.path_templates.parse()
            except InvalidPathTemplateError as e:
                raise InvalidConfigValueError(
                    f"Invalid path template in vfs.views: view {i + 1} ({view.name}): template {e.key}: {e}"
                ) from e


# cache


@dataclasses.dataclass(slots=True)
class Release:
    id: str
    source_path: Path
    cover_image_path: Path | None
    added_at: str  # ISO8601 timestamp
    datafile_mtime: str
    releasetitle: str
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    edition: str | None
    catalognumber: str | None
    media: str | None
    new: bool
    favorite: bool
    rating: int | None
    disctotal: int
    genres: list[str]
    parent_genres: list[str]
    secondary_genres: list[str]
    parent_secondary_genres: list[str]
    descriptors: list[str]
    labels: list[str]
    releaseartists: ArtistMapping
    metahash: str


@dataclasses.dataclass(slots=True)
class Track:
    id: str
    source_path: Path
    source_mtime: str
    tracktitle: str
    tracknumber: str
    tracktotal: int
    discnumber: str
    duration_seconds: int
    trackartists: ArtistMapping
    metahash: str

    release: Release


@dataclasses.dataclass(slots=True)
class Collage:
    name: str
    source_mtime: str


@dataclasses.dataclass(slots=True)
class Playlist:
    name: str
    source_mtime: str
    cover_path: Path | None


@dataclasses.dataclass(slots=True, frozen=True)
class GenreEntry:
    genre: str
    only_new_releases: bool


@dataclasses.dataclass(slots=True, frozen=True)
class DescriptorEntry:
    descriptor: str
    only_new_releases: bool


@dataclasses.dataclass(slots=True, frozen=True)
class LabelEntry:
    label: str
    only_new_releases: bool


# collages

# releases


# playlists
# tracks


@dataclass
class MetadataArtist:
    name: str
    role: str

    @staticmethod
    def from_mapping(mapping: ArtistMapping) -> list[MetadataArtist]:
        return [
            MetadataArtist(name=art.name, role=role)
            for role, artists in mapping.items()
            for art in artists
            if not art.alias
        ]

    @staticmethod
    def to_mapping(artists: list[MetadataArtist]) -> ArtistMapping:
        m = ArtistMapping()
        for a in artists:
            try:
                getattr(m, a.role.lower()).append(Artist(name=a.name))
            except AttributeError as e:
                raise UnknownArtistRoleError(f"Failed to write tags: Unknown role for artist {a.name}: {a.role}") from e
        return m


@dataclass
class MetadataTrack:
    discnumber: str
    tracknumber: str
    title: str
    artists: list[MetadataArtist]


@dataclass
class MetadataRelease:
    title: str
    new: bool
    favorite: bool
    rating: int | None
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    artists: list[MetadataArtist]
    edition: str | None
    catalognumber: str | None
    media: str | None
    labels: list[str]
    genres: list[str]
    secondary_genres: list[str]
    descriptors: list[str]
    tracks: dict[str, MetadataTrack]

    @classmethod
    def from_audiotags(cls, release: Release, tracks: list[Track], audiotags: list[AudioTags]) -> MetadataRelease:
        """
        Build the editable metadata from the audio tags on disk. Release-level tags are read from
        the first audio file in source path order, which is the file that the cache update reads
        them from. `tracks` is ordered by disc and track number, so its first element may be a
        different file. `new`, `favorite`, and `rating` live in the datafile rather than in the
        tags, so they are taken from `release`.
        """
        _, first_tags = min(zip(tracks, audiotags, strict=True), key=lambda x: x[0].source_path)
        return MetadataRelease(
            title=first_tags.releasetitle or "",
            new=release.new,
            favorite=release.favorite,
            rating=release.rating,
            releasetype=first_tags.releasetype,
            releasedate=first_tags.releasedate,
            originaldate=first_tags.originaldate,
            compositiondate=first_tags.compositiondate,
            recordingdate=first_tags.recordingdate,
            edition=first_tags.edition,
            catalognumber=first_tags.catalognumber,
            media=first_tags.media,
            labels=first_tags.label,
            genres=first_tags.genre,
            secondary_genres=first_tags.secondarygenre,
            descriptors=first_tags.descriptor,
            artists=MetadataArtist.from_mapping(first_tags.releaseartists),
            tracks={
                t.id: MetadataTrack(
                    discnumber=tags.discnumber or "1",
                    tracknumber=tags.tracknumber or "1",
                    title=tags.tracktitle or "",
                    artists=MetadataArtist.from_mapping(tags.trackartists),
                )
                for t, tags in zip(tracks, audiotags, strict=True)
            },
        )

    def serialize(self) -> str:
        # TOML does not have a Null Type.
        data = asdict(self)
        data["releasedate"] = str(self.releasedate) if self.releasedate else ""
        data["originaldate"] = str(self.originaldate) if self.originaldate else ""
        data["compositiondate"] = str(self.compositiondate) if self.compositiondate else ""
        data["recordingdate"] = str(self.recordingdate) if self.recordingdate else ""
        data["edition"] = self.edition or ""
        data["catalognumber"] = self.catalognumber or ""
        data["media"] = self.media or ""
        data["rating"] = self.rating if self.rating is not None else -1
        return tomli_w.dumps(data)

    @classmethod
    def from_toml(cls, toml: str, *, current_media: str | None = None) -> MetadataRelease:
        d = tomllib.loads(toml)
        return MetadataRelease(
            title=d["title"],
            new=d["new"],
            favorite=d["favorite"],
            rating=d["rating"] if d.get("rating", -1) != -1 else None,
            releasetype=d["releasetype"],
            originaldate=MusicDate.parse(d["originaldate"]),
            releasedate=MusicDate.parse(d["releasedate"]),
            compositiondate=MusicDateRange.parse(d["compositiondate"]),
            recordingdate=MusicDateRange.parse(d["recordingdate"]),
            genres=d["genres"],
            secondary_genres=d["secondary_genres"],
            descriptors=d["descriptors"],
            labels=d["labels"],
            catalognumber=d["catalognumber"] or None,
            # Resume files written before the media field existed do not have this key. A missing key
            # leaves the release's media as it is; only an explicit empty string clears it.
            media=(d["media"] or None) if "media" in d else current_media,
            edition=d["edition"] or None,
            artists=[MetadataArtist(name=a["name"], role=a["role"]) for a in d["artists"]],
            tracks={
                tid: MetadataTrack(
                    tracknumber=t["tracknumber"],
                    discnumber=t["discnumber"],
                    title=t["title"],
                    artists=[MetadataArtist(name=a["name"], role=a["role"]) for a in t["artists"]],
                )
                for tid, t in d["tracks"].items()
            },
        )


TagEntity = Literal["artist", "genre", "descriptor", "label"]


# rules


type TagValue = str | int | bool | MusicDate | MusicDateRange | None
# The value of a multi-value tag is a list of strings.
type AnyTagValue = TagValue | list[str]
type Changes = tuple[str, AnyTagValue, AnyTagValue]


@dataclasses.dataclass(slots=True)
class RuleRelease:
    """
    A release, as the rules engine operates on it.

    The rules engine matches and acts on tracks, but the tags in `RELEASE_TAGS` belong to the
    release rather than to any one track. They are stored in the release's datafile or redundantly
    in every audio file of the release. This class makes them a single unit: a release tag is read
    once per release (from the release's first track by path, which is the track that the read
    cache treats as the source of truth) and written to every track of the release.
    """

    id: str
    source_path: Path
    # The tracks of the release, as a map of track ID to path, ordered by path.
    track_paths: dict[str, Path]
    # The number of discs is computed by the read cache from the tracks of the release. The
    # `disctotal` embedded in the audio files is not a source of truth.
    disctotal: int


@dataclasses.dataclass(slots=True)
class PlannedReleaseChanges:
    release: RuleRelease
    # Changes to the release tags, including the ones in the datafile.
    release_changes: list[Changes]
    # Changes to the track tags of each track.
    track_changes: list[tuple[AudioTags, list[Changes]]]
    # The tracks to flush to disk: the tracks whose track tags changed, and, if the release tags
    # changed, every track of the release that does not already have the new release tags.
    tracks_to_write: list[AudioTags]
    write_datafile: bool


@dataclasses.dataclass
class MetadataMutationPlan:
    """The set of computed-but-not-yet-written metadata changes produced by the rules engine."""

    releases: list[PlannedReleaseChanges]

    @property
    def num_tracks(self) -> int:
        return sum(len(plan.tracks_to_write) for plan in self.releases)

    @property
    def num_changes(self) -> int:
        return self.num_tracks + sum(plan.write_datafile for plan in self.releases)

    def describe(self, c: Config) -> list[tuple[str, list[Changes]]]:
        """
        Produce a per-path list of (display path, changes) tuples suitable for presentation: the
        release changes under the release directory, followed by the track changes under each track.
        """
        todisplay: list[tuple[str, list[Changes]]] = []
        for plan in self.releases:
            if plan.release_changes:
                todisplay.append((_pathtext(c, plan.release.source_path), plan.release_changes))
            for tags, tag_changes in plan.track_changes:
                todisplay.append((_pathtext(c, tags.path), tag_changes))
        return todisplay


def _pathtext(c: Config, path: Path) -> str:
    text = str(path).removeprefix(str(c.music_source_dir) + "/")
    if len(text) >= 120:
        text = text[:59] + ".." + text[-59:]
    return text


# Presents the computed change plan to the user (e.g. a colored diff). Called before confirmation.
ChangesPreviewer = Callable[[Config, MetadataMutationPlan], None]
# Asks the user to confirm writing `num_changes` changes; returns whether to proceed.
ChangesConfirmer = Callable[[int], bool]


# Factor out the logic for executing an action on a single-value tag and a multi-value tag.


# The following functions are for leveraging the rules engine as a performant query engine.


# Tags whose cached value is normalized on the way into the cache (defaulted when missing, dots
# stripped), so the cached value cannot stand in for the on-disk value when emulating an action.
# Titles are only defaulted when missing: the cached value is trustworthy unless it is the default.
# Tags whose duplicate values are dropped on the way into the cache. The actions deduplicate the
# values they touch, so an action that touches one of these tags may rewrite duplicated on-disk
# values even if the cached values come out unchanged.
