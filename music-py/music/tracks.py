"""
The releases module encapsulates all mutations that can occur on release and track entities.
"""

from __future__ import annotations

import logging
from typing import Literal

from music.audiotags import AudioTags
from music.cache import (
    Track,
    filter_tracks,
    get_track,
    list_case_variants,
    list_tracks,
)
from music.common import MusicExpectedError, ported, uniq
from music.config import Config
from music.rule_parser import ALL_TAGS, Action, Matcher, MatcherAnd, MatcherExpression, MatcherNot, Pattern
from music.rules import (
    ChangesConfirmer,
    ChangesPreviewer,
    execute_metadata_actions,
    fast_search_for_matching_tracks,
    filter_track_false_positives_using_read_cache,
)

logger = logging.getLogger(__name__)


@ported
class TrackDoesNotExistError(MusicExpectedError):
    pass


@ported
def expand_case_insensitive_matcher(c: Config, matcher: Matcher) -> list[Matcher]:
    """
    Expand an exact case insensitive matcher into one case sensitive matcher per capitalization. Exact
    matchers on artists, genres, and labels also match through aliases and child genres, which only the
    case sensitive cache filters support. Returns an empty list if there is nothing to expand.
    """
    pattern = matcher.pattern
    if not (pattern.strict_start and pattern.strict_end and pattern.needle and pattern.case_insensitive):
        return []
    entity: Literal["artist", "genre", "label"]
    if matcher.tags in [ALL_TAGS["artist"], ALL_TAGS["trackartist"], ALL_TAGS["releaseartist"]]:
        entity = "artist"
    elif matcher.tags == ["genre"]:
        entity = "genre"
    elif matcher.tags == ["label"]:
        entity = "label"
    else:
        return []
    return [Matcher(matcher.tags, Pattern(x, strict=True)) for x in list_case_variants(c, entity, pattern.needle)]


@ported
def find_tracks_matching_rule(
    c: Config,
    matcher: MatcherExpression,
    *,
    # Leave as None to search all tracks.
    track_ids: list[str] | None = None,
) -> list[Track]:
    if not isinstance(matcher, Matcher):
        return list_tracks(c, list(_find_track_ids_matching_expression(c, matcher, track_ids)))

    # Implement optimizations for common lookups. Only applies to strict lookups. The cache filters
    # are case sensitive, and ignore an empty needle (`^$`).
    # TODO: Morning
    pattern = matcher.pattern
    if pattern.strict_start and pattern.strict_end and pattern.needle and not pattern.case_insensitive:
        if matcher.tags == ALL_TAGS["artist"]:
            return filter_tracks(c, all_artist_filter=matcher.pattern.needle, track_ids=track_ids)
        if matcher.tags == ALL_TAGS["trackartist"]:
            return filter_tracks(c, track_artist_filter=matcher.pattern.needle, track_ids=track_ids)
        if matcher.tags == ALL_TAGS["releaseartist"]:
            return filter_tracks(c, release_artist_filter=matcher.pattern.needle, track_ids=track_ids)
        if matcher.tags == ["genre"]:
            return filter_tracks(c, genre_filter=matcher.pattern.needle, track_ids=track_ids)
        if matcher.tags == ["label"]:
            return filter_tracks(c, label_filter=matcher.pattern.needle, track_ids=track_ids)
        if matcher.tags == ["descriptor"]:
            return filter_tracks(c, descriptor_filter=matcher.pattern.needle, track_ids=track_ids)

    exact_matchers = expand_case_insensitive_matcher(c, matcher)
    if exact_matchers:
        found = [t.id for m in exact_matchers for t in find_tracks_matching_rule(c, m, track_ids=track_ids)]
        return list_tracks(c, uniq(found))

    track_ids = [t.id for t in fast_search_for_matching_tracks(c, matcher, track_ids=track_ids)]
    tracks = list_tracks(c, track_ids)
    return filter_track_false_positives_using_read_cache(c, matcher, tracks)


def _find_track_ids_matching_expression(
    c: Config,
    matcher: MatcherExpression,
    track_ids: list[str] | None,
) -> set[str]:
    """
    Find the tracks that match a boolean expression of matchers by combining the tracks that each
    matcher finds. That way, a matcher finds the same tracks inside of an expression as it does on
    its own, including the tracks that it only finds through aliases and child genres.
    """
    if isinstance(matcher, Matcher):
        return {t.id for t in find_tracks_matching_rule(c, matcher, track_ids=track_ids)}
    if isinstance(matcher, MatcherNot):
        searched = track_ids if track_ids is not None else [t.id for t in list_tracks(c)]
        return set(searched) - _find_track_ids_matching_expression(c, matcher.operand, track_ids)
    if isinstance(matcher, MatcherAnd):
        # Each operand only searches the tracks that the previous operands found.
        for operand in matcher.operands:
            found = _find_track_ids_matching_expression(c, operand, track_ids)
            if not found:
                return set()
            track_ids = list(found)
        return found
    return {i for operand in matcher.operands for i in _find_track_ids_matching_expression(c, operand, track_ids)}


@ported
def run_actions_on_track(
    c: Config,
    track_id: str,
    actions: list[Action],
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None:
    """Run rule engine actions on a track."""
    track = get_track(c, track_id)
    if track is None:
        raise TrackDoesNotExistError(f"Track {track_id} does not exist")
    audiotag = AudioTags.from_file(track.source_path)
    execute_metadata_actions(
        c, actions, [audiotag], dry_run=dry_run, confirm_yes=confirm_yes, preview=preview, confirm=confirm
    )
