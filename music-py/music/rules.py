"""
The rules module implements the Rules Engine, which provides performant substring tag querying and
bulk metadata updating.

The first part of this file implements the Rule Engine pipeline, which:

1. Fetches a superset of possible tracks from the Read Cache.
2. Filters out false positives via tags.
3. Executes actions to update metadata.

Release tags are matched and acted on once per release; track tags once per track.

The second part of this file provides performant release/track querying entirely from the read
cache, which is used by other modules to provide release/track filtering capabilities.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Callable
from pathlib import Path

from music._rust import (
    InvalidReplacementValueError as InvalidReplacementValueError,
    MissingConfirmerError as MissingConfirmerError,
    TrackTagNotAllowedError as TrackTagNotAllowedError,
    execute_metadata_rule as execute_metadata_rule,
    execute_stored_metadata_rules as execute_stored_metadata_rules,
    matches_pattern as matches_pattern,
)
from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.config import Config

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
