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

import copy
import dataclasses
import logging
import re
import shlex
import time
import tomllib
from collections.abc import Callable
from pathlib import Path

import tomli_w

from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.cache import (
    Release,
    StoredDataFile,
    Track,
    connect,
    find_release_datafile,
    list_collages,
    list_playlists,
    list_release_ids_in_collages,
    list_releases_of_tracks,
    list_track_ids_in_playlists,
    list_tracks,
    lock,
    release_lock_name,
    update_cache_for_releases,
)
from music.common import Artist, MusicError, MusicExpectedError, uniq
from music.config import Config
from music.rule_parser import (
    COLLECTION_TAGS,
    RELEASE_TAGS,
    SINGLE_VALUE_TAGS,
    Action,
    AddAction,
    CopyAction,
    DeleteAction,
    Matcher,
    MatcherAnd,
    MatcherExpression,
    MatcherNot,
    Pattern,
    ReplaceAction,
    Rule,
    SedAction,
    SplitAction,
    Tag,
    evaluate_matcher,
    list_matchers,
)

logger = logging.getLogger(__name__)


class TrackTagNotAllowedError(MusicExpectedError):
    pass


class MissingConfirmerError(MusicError):
    pass


class InvalidReplacementValueError(MusicExpectedError):
    pass


def execute_stored_metadata_rules(
    c: Config,
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: "ChangesPreviewer | None" = None,
    confirm: "ChangesConfirmer | None" = None,
) -> None:
    for rule in c.stored_metadata_rules:
        logger.info(f"Executing stored metadata rule {rule}")
        execute_metadata_rule(c, rule, dry_run=dry_run, confirm_yes=confirm_yes, preview=preview, confirm=confirm)


def execute_metadata_rule(
    c: Config,
    rule: Rule,
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: "ChangesPreviewer | None" = None,
    confirm: "ChangesConfirmer | None" = None,
) -> None:
    """
    This function executes a metadata update rule. It runs in five parts:

    1. Run a search query on our Full Text Search index. This is far more performant than the SQL
       LIKE operation; however, it is also less precise. It produces false positives, but should not
       produce false negatives. So we then run:
    2. Read the files returned from the search query and remove all false positives.
    3. We then run the actions on each valid matched file and store all the intended changes
       in-memory. No changes are written to disk.
    4. We then prompt the user to confirm the changes, assuming confirm_yes is True. Presentation
       and confirmation are delegated to the frontend via the `preview` and `confirm` callbacks.
    5. We then flush the intended changes to disk.

    Tags are either release tags or track tags. Release tags are matched and acted on once per
    release, and a change to a release tag is written to every track of the release. Track tags are
    matched and acted on once per track. See `RuleRelease`.
    """
    fast_search_results = fast_search_for_matching_tracks(c, rule.matcher)
    if not fast_search_results:
        logger.info("No matching tracks found")
        return
    # If there are more than 400 tracks matched, first filter the matched tracks using the cache,
    # has a sublinear time complexity (but higher baseline). Only then run the tag filter, which has
    # linear time complexity. We also emulate the actions on the cached values and drop the tracks
    # that the actions would not change, so that a broad matcher with a specific action does not
    # read every matched file from disk. This assumes that the cache is up to date; the tracks that
    # remain are still verified against their on-disk tags before anything is written.
    if len(fast_search_results) > READ_CACHE_FILTER_THRESHOLD:
        time_start = time.time()
        tracks = list_tracks(c, [t.id for t in fast_search_results])
        logger.debug(f"Fetched tracks from cache for filtering in {time.time() - time_start} seconds")
        # The cached values are normalized, so a cached match may not be a match on the tags. That
        # is a false positive for the tag filter to drop, but a negated matcher turns it into a
        # track that is wrongly dropped here. So leave negated matchers to the tag filter.
        if len(list_matchers(rule.matcher, include_negated=False)) == len(list_matchers(rule.matcher)):
            tracks = filter_track_false_positives_using_read_cache(c, rule.matcher, tracks)
        tracks = filter_track_noops_using_read_cache(rule.actions, tracks)
        track_ids = {x.id for x in tracks}
        fast_search_results = [t for t in fast_search_results if t.id in track_ids]
    if not fast_search_results:
        logger.info("No matching tracks found")
        return

    matcher_audiotags = filter_track_false_positives_using_tags(
        c,
        rule.matcher,
        fast_search_results,
        rule.ignore,
    )
    if not matcher_audiotags:
        logger.info("No matching tracks found")
        return

    execute_metadata_actions(
        c,
        rule.actions,
        matcher_audiotags,
        dry_run=dry_run,
        confirm_yes=confirm_yes,
        preview=preview,
        confirm=confirm,
    )


TAG_ROLE_REGEX = re.compile(r"\[[^\]]+\]$")

# The number of matched tracks above which the read cache is used to filter out false positives and
# no-ops before reading tags from disk.
READ_CACHE_FILTER_THRESHOLD = 400


@dataclasses.dataclass(slots=True)
class FastSearchResult:
    id: str
    path: Path


@dataclasses.dataclass(slots=True)
class CollectionMembers:
    """
    The members of the collages and playlists that a matcher matches. Empty if the matcher does not
    have the `collage` or `playlist` tag. Unlike the other tags, these are not stored on the release
    or track, so they are always looked up in the read cache.
    """

    release_ids: set[str]
    track_ids: set[str]


def _find_matching_collections(c: Config, matcher: Matcher) -> tuple[list[str], list[str]]:
    """Find the names of the collages and of the playlists that a matcher matches."""
    collages = list_collages(c) if "collage" in matcher.tags else []
    playlists = list_playlists(c) if "playlist" in matcher.tags else []
    return (
        [x for x in collages if matches_pattern(matcher.pattern, x)],
        [x for x in playlists if matches_pattern(matcher.pattern, x)],
    )


def _find_collection_members(
    c: Config,
    matcher: Matcher,
    *,
    # Leave as None to find all members.
    release_ids: list[str] | None = None,
    track_ids: list[str] | None = None,
) -> CollectionMembers:
    collages, playlists = _find_matching_collections(c, matcher)
    return CollectionMembers(
        release_ids=list_release_ids_in_collages(c, collages, release_ids=release_ids) if collages else set(),
        track_ids=list_track_ids_in_playlists(c, playlists, track_ids=track_ids) if playlists else set(),
    )


def _find_collection_members_of_matchers(
    c: Config,
    expressions: list[MatcherExpression],
    *,
    # Leave as None to find all members.
    release_ids: list[str] | None = None,
    track_ids: list[str] | None = None,
) -> dict[int, CollectionMembers]:
    """
    Find the collection members of every matcher in the expressions. Matchers are not hashable, so
    the members are keyed by the `id` of their matcher.
    """
    return {
        id(m): _find_collection_members(c, m, release_ids=release_ids, track_ids=track_ids)
        for e in expressions
        for m in list_matchers(e)
    }


def _build_fast_search_condition(
    c: Config,
    matcher: MatcherExpression,
    *,
    few_tracks: bool = False,
    negated: bool = False,
) -> tuple[str, list[str]]:
    """
    Build the SQL condition, and its arguments, that selects a superset of the matching tracks from
    the tracks table `t`. Set `few_tracks` if the query is already restricted to specific tracks.

    The condition of a single matcher has false positives, so its negation would have false
    negatives. Negations are therefore pushed down to the single matchers (`not (a and b)` is
    `not a or not b`), and a negated single matcher selects every track.
    """
    if isinstance(matcher, MatcherNot):
        return _build_fast_search_condition(c, matcher.operand, few_tracks=few_tracks, negated=not negated)
    if isinstance(matcher, Matcher):
        return ("true", []) if negated else _build_matcher_fast_search_condition(c, matcher, few_tracks=few_tracks)
    operands = [_build_fast_search_condition(c, x, few_tracks=few_tracks, negated=negated) for x in matcher.operands]
    operator = " AND " if isinstance(matcher, MatcherAnd) != negated else " OR "
    return f"({operator.join(sql for sql, _ in operands)})", [a for _, args in operands for a in args]


def _build_matcher_fast_search_condition(c: Config, matcher: Matcher, *, few_tracks: bool) -> tuple[str, list[str]]:
    conditions: list[str] = []
    args: list[str] = []

    # Note that we directly use string interpolation here instead of prepared queries, because we are
    # constructing a complex match string and everything is escaped and spaced-out with a random
    # paragraph character, so there's no risk of SQL being interpreted.
    #
    # Remove the "artist role" from the tag, as we do not track the role information in the FTS
    # table. The false positives should be minimal enough that performance should be roughly the
    # same if we filter them out in the tag checking step.
    columns = uniq([TAG_ROLE_REGEX.sub("", t) for t in matcher.tags if t not in COLLECTION_TAGS])
    if columns and matcher.pattern.needle:
        matchsql = _convert_matcher_to_fts_query(matcher.pattern)
        logger.debug(f"Converted match {matcher=} to {matchsql=}")
        ftsquery = f"{{{' '.join(columns)}}} : {matchsql}"
        conditions.append(f"t.rowid IN (SELECT rowid FROM rules_engine_fts WHERE rules_engine_fts MATCH '{ftsquery}')")
    elif columns:
        # An empty needle (e.g. `^$`, which matches unset tags) has no tokens to search for, so the
        # FTS index cannot narrow it down. Fetch every track and let the false positive filters do
        # the work.
        conditions.append("true")

    # Collages and playlists are not in the FTS index, because they change independently of their
    # releases and tracks.
    #
    # When searching all tracks, start from the members, so that a small collection does not scan the
    # whole library. When searching a few tracks, check each one against the collection, so that a
    # large collection is not read in full for each lookup.
    collages, playlists = _find_matching_collections(c, matcher)
    for names, table, name_column, id_column, track_column in [
        (collages, "collages_releases", "collage_name", "release_id", "t.release_id"),
        (playlists, "playlists_tracks", "playlist_name", "track_id", "t.id"),
    ]:
        if names:
            conditions.append(f"""
                {track_column} IN (
                    SELECT m.{id_column} FROM {table} m
                    WHERE m.{name_column} IN ({",".join(["?"] * len(names))}) AND m.missing = false
                    {f"AND m.{id_column} = {track_column}" if few_tracks else ""}
                )
            """)
            args.extend(names)

    return f"({' OR '.join(conditions) or 'false'})", args


def fast_search_for_matching_tracks(
    c: Config,
    matcher: MatcherExpression,
    *,
    # Leave as None to search all tracks.
    track_ids: list[str] | None = None,
) -> list[FastSearchResult]:
    """
    Run a search for tracks with the matcher on the Full Text Search index. This is _fast_, but will
    produce false positives. The caller must filter out the false positives after pulling the
    results.
    """
    time_start = time.time()
    condition, args = _build_fast_search_condition(c, matcher, few_tracks=track_ids is not None)
    query = f"SELECT t.id, t.source_path FROM tracks t WHERE {condition}"
    if track_ids is not None:
        query += f" AND t.id IN ({','.join(['?'] * len(track_ids))})"
        args.extend(track_ids)
    query += " ORDER BY t.source_path"
    logger.debug(f"Constructed matching query {query}")
    # And then execute the SQL query. Note that we don't pull the tag values here. This query is
    # only used to identify the matching tracks. Afterwards, we will read each track's tags from
    # disk and apply the action on those tag values.
    results: list[FastSearchResult] = []
    with connect(c) as conn:
        for row in conn.execute(query, args):
            results.append(FastSearchResult(id=row["id"], path=Path(row["source_path"]).resolve()))
    logger.debug(f"Matched {len(results)} tracks from the read cache in {time.time() - time_start} seconds")
    return results


def _convert_matcher_to_fts_query(pattern: Pattern) -> str:
    # Convert the matcher to a SQL expression for SQLite FTS. We won't be doing the precise
    # prefix/suffix matching here: for performance, we abuse SQLite FTS by making every character
    # its own token, which grants us the ability to search for arbitrary substrings. However, FTS
    # cannot guarantee ordering, which means that a search for `BLACKPINK` will also match
    # `PINKBLACK`. So we first pull all matching results, and then we use the previously written
    # precise Python matcher to ignore the false positives and only modify the tags we care about.
    # Construct the SQL string for the matcher. Escape quotes in the match string.
    matchsql = "¬".join(pattern.needle).replace("'", "''").replace('"', '""')
    # NEAR restricts the query such that the # of tokens in between the first and last tokens of the
    # matched substring must be less than or equal to a given number. For us, that number is
    # len(matchsqlstr) - 2, as we subtract the first and last characters.
    return f'NEAR("{matchsql}", {max(0, len(pattern.needle) - 2)})'


TagValue = str | int | bool | MusicDate | MusicDateRange | None
# The value of a multi-value tag is a list of strings.
AnyTagValue = TagValue | list[str]
Changes = tuple[str, AnyTagValue, AnyTagValue]

# The release tags that are stored in the release's datafile instead of in the audio files.
DATAFILE_TAGS: list[Tag] = ["new", "favorite", "rating"]
DATE_TAGS: list[Tag] = ["releasedate", "originaldate", "compositiondate", "recordingdate"]
DATE_RANGE_TAGS: list[Tag] = ["compositiondate", "recordingdate"]
ARTIST_TAG_REGEX = re.compile(r"^(trackartist|releaseartist)\[(\w+)\]$")


def _parse_date_tag(tag: Tag, value: str | None) -> MusicDate | MusicDateRange | None:
    # Only the composition and recording dates can be ranges: works are composed and recorded over
    # several years, while a release has a single date.
    if tag in DATE_RANGE_TAGS:
        return MusicDateRange.parse(value)
    # A date parses leniently and ignores what trails it, which would take the start of a range.
    if isinstance(MusicDateRange.parse(value), MusicDateRange):
        return None
    return MusicDate.parse(value)


def _get_audiotags_value(tags: AudioTags, tag: Tag) -> AnyTagValue:
    if m := ARTIST_TAG_REGEX.match(tag):
        # NOTE: Nothing should be an alias here because we get data from tags.
        return [a.name for a in getattr(getattr(tags, f"{m[1]}s"), m[2])]
    value: AnyTagValue = getattr(tags, tag)
    return list(value) if isinstance(value, list) else value


def _set_audiotags_value(tags: AudioTags, tag: Tag, value: AnyTagValue) -> None:
    if m := ARTIST_TAG_REGEX.match(tag):
        assert isinstance(value, list)
        setattr(getattr(tags, f"{m[1]}s"), m[2], [Artist(x) for x in value])
        return
    setattr(tags, tag, list(value) if isinstance(value, list) else value)


@dataclasses.dataclass(slots=True)
class RuleRelease:
    """
    A release, as the rules engine operates on it.

    The rules engine matches and acts on tracks, but the tags in `RELEASE_TAGS` belong to the
    release rather than to any one track. They are stored in the release's datafile or redundantly
    in every audio file of the release. This class makes them a single unit: a release tag is read
    once per release (from the release's first track by path, which is the track that the read
    cache treats as the source of truth) and written to every track of the release.

    The audio files and datafile are only read on first access.
    """

    id: str
    source_path: Path
    # The tracks of the release, as a map of track ID to path, ordered by path.
    track_paths: dict[str, Path]
    # The number of discs is computed by the read cache from the tracks of the release. The
    # `disctotal` embedded in the audio files is not a source of truth.
    disctotal: int
    _tags: AudioTags | None = None
    _datafile: tuple[Path, StoredDataFile] | None = None

    @property
    def tags(self) -> AudioTags:
        """The audio tags that hold the release tags. Only the release tags on it are meaningful."""
        if self._tags is None:
            self._tags = AudioTags.from_file(next(iter(self.track_paths.values())))
        return self._tags

    @property
    def datafile(self) -> StoredDataFile:
        if self._datafile is None:
            f = find_release_datafile(self.source_path)
            if f is None:
                raise MusicError(f"Release data file not found in {self.source_path}. How is it in the library?")
            with f.open("rb") as fp:
                self._datafile = (f, StoredDataFile.parse(tomllib.load(fp)))
        return self._datafile[1]

    def write_datafile(self) -> None:
        assert self._datafile is not None
        path, datafile = self._datafile
        with path.open("wb") as fp:
            tomli_w.dump(datafile.serialize(), fp)

    def get(self, tag: Tag) -> AnyTagValue:
        assert tag in RELEASE_TAGS
        if tag in DATAFILE_TAGS:
            value: AnyTagValue = getattr(self.datafile, tag)
            return value
        if tag == "disctotal":
            return self.disctotal
        return _get_audiotags_value(self.tags, tag)

    def set(self, tag: Tag, value: AnyTagValue) -> None:
        assert tag in RELEASE_TAGS
        if tag in DATAFILE_TAGS:
            setattr(self.datafile, tag, value)
        else:
            _set_audiotags_value(self.tags, tag, value)


def _fetch_releases_of_tracks(c: Config, track_ids: list[str]) -> dict[str, RuleRelease]:
    """Fetch the releases of the given tracks from the read cache, as a map of track ID to release."""
    rval: dict[str, RuleRelease] = {}
    requested = set(track_ids)
    for release_id, source_path, disctotal, track_paths in list_releases_of_tracks(c, track_ids):
        release = RuleRelease(id=release_id, source_path=source_path, track_paths=track_paths, disctotal=disctotal)
        for track_id in track_paths:
            if track_id in requested:
                rval[track_id] = release
    return rval


def filter_track_false_positives_using_tags(
    c: Config,
    matcher: MatcherExpression,
    fast_search_results: list[FastSearchResult],
    ignore: list[MatcherExpression],
) -> list[AudioTags]:
    """
    Read the tags of the tracks returned by the fast search and return the tracks that match the
    matcher and do not match any of the ignore matchers.

    Release tags are tested once per release: a release that matches on a release tag matches with
    all of its tracks. Track tags are tested on each track.
    """
    time_start = time.time()
    releases = _fetch_releases_of_tracks(c, [x.id for x in fast_search_results])
    members = _find_collection_members_of_matchers(c, [matcher, *ignore])
    # Whether a release matches the release tags of a matcher, by release ID and matcher `id`.
    release_matches: dict[tuple[str, int], bool] = {}

    rval = []
    for fsr in fast_search_results:
        release = releases[fsr.id]
        # The track's tags are only read once a matcher needs them, which avoids reading the track
        # if the release tags have already decided the result.
        tags: AudioTags | None = None

        def test(m: Matcher, fsr: FastSearchResult = fsr, release: RuleRelease = release) -> bool:
            nonlocal tags
            try:
                matched = release_matches[release.id, id(m)]
            except KeyError:
                matched = release_matches[release.id, id(m)] = _release_matches(m, release, members[id(m)])
            if matched:
                return True
            if all(t in RELEASE_TAGS for t in m.tags):
                return False
            tags = tags or AudioTags.from_file(fsr.path)
            return _track_matches(m, tags, members[id(m)])

        if not evaluate_matcher(matcher, test):
            continue
        if any(evaluate_matcher(i, test) for i in ignore):
            continue
        rval.append(tags or AudioTags.from_file(fsr.path))
    logger.debug(
        f"Filtered {len(fast_search_results)} tracks down to {len(rval)} tracks in {time.time() - time_start} seconds"
    )
    return rval


def _release_matches(matcher: Matcher, release: RuleRelease, members: CollectionMembers) -> bool:
    """Test the release tags of the matcher."""
    return release.id in members.release_ids or any(
        _value_matches(matcher.pattern, release.get(t))
        for t in matcher.tags
        if t in RELEASE_TAGS and t not in COLLECTION_TAGS
    )


def _track_matches(matcher: Matcher, tags: AudioTags, members: CollectionMembers) -> bool:
    """Test the track tags of the matcher."""
    return tags.id in members.track_ids or any(
        _value_matches(matcher.pattern, _get_audiotags_value(tags, t))
        for t in matcher.tags
        if t not in RELEASE_TAGS and t not in COLLECTION_TAGS
    )


def _value_matches(pattern: Pattern, value: AnyTagValue) -> bool:
    if isinstance(value, list):
        return any(matches_pattern(pattern, x) for x in value)
    return matches_pattern(pattern, value)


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


def execute_metadata_actions(
    c: Config,
    actions: list[Action],
    audiotags: list[AudioTags],
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None:
    """
    This function executes steps 3-5 of the rule executor. See that function's docstring. This is
    split out to enable running actions on known releases/tracks.

    The audiotags are the matched tracks. Actions on track tags apply to each of them. Actions on
    release tags apply once to each release that has a matched track, and are written to every track
    of that release, matched or not.
    """
    if confirm_yes and confirm is None and not dry_run:
        raise MissingConfirmerError("confirm_yes requires a confirm callback: refusing to write without confirmation")

    # === Step 3: Prepare updates on in-memory tags ===

    track_ids: list[str] = []
    for tags in audiotags:
        if tags.id is None:
            raise MusicError(f"Cannot run actions on track {tags.path}: it is not in the read cache")
        track_ids.append(tags.id)
    releases = _fetch_releases_of_tracks(c, track_ids)

    # Group the matched tracks by their release.
    matched_tracks: dict[str, tuple[RuleRelease, dict[str, AudioTags]]] = {}
    for track_id, tags in zip(track_ids, audiotags, strict=True):
        try:
            release = releases[track_id]
        except KeyError as e:
            raise MusicError(f"Cannot run actions on track {tags.path}: it is not in the read cache") from e
        matched_tracks.setdefault(release.id, (release, {}))[1][track_id] = tags

    planned: list[PlannedReleaseChanges] = []
    for release, tracks in sorted(matched_tracks.values(), key=lambda x: x[0].source_path):
        # Order the matched tracks in the release's track order.
        tracks = {track_id: tracks[track_id] for track_id in release.track_paths if track_id in tracks}
        plan = _plan_release_changes(release, tracks, actions)
        if plan.tracks_to_write or plan.write_datafile:
            planned.append(plan)
        else:
            logger.debug(f"Skipping matched release {release.source_path}: no changes calculated off tags and datafile")

    if not planned:
        logger.info("No matching tracks found")
        return
    mutation_plan = MetadataMutationPlan(planned)

    # === Step 4: Display changes and ask for user confirmation ===

    # Presentation is a frontend concern; delegate rendering to the caller.
    if preview is not None:
        preview(c, mutation_plan)

    # If we're dry-running, then abort here.
    if dry_run:
        logger.info(f"This is a dry run, aborting. {mutation_plan.num_tracks} tracks would have been modified.")
        return

    # And then let's go for the confirmation.
    num_changes = mutation_plan.num_changes
    if confirm_yes and confirm is not None and not confirm(num_changes):
        logger.debug("Aborting planned tag changes after user confirmation")
        return

    # === Step 5: Flush writes to disk ===

    logger.info(f"Writing tag changes for actions {' '.join([shlex.quote(str(a)) for a in actions])}")
    for release_plan in planned:
        # The lock is short lived, so take it for each write instead of for the whole release.
        lock_name = release_lock_name(release_plan.release.id)
        for tags in release_plan.tracks_to_write:
            with lock(c, lock_name):
                tags.flush(c)
            logger.info(f"Wrote tag changes to {_pathtext(c, tags.path)}")
        if release_plan.write_datafile:
            with lock(c, lock_name):
                release_plan.release.write_datafile()
            logger.info(f"Wrote datafile changes to {_pathtext(c, release_plan.release.source_path)}")

    logger.info(f"Applied tag changes to {num_changes} tracks!")

    # == Step 6: Trigger cache update ===

    update_cache_for_releases(c, [p.release.source_path for p in planned])


def _plan_release_changes(
    release: RuleRelease,
    matched_tracks: dict[str, AudioTags],
    actions: list[Action],
) -> PlannedReleaseChanges:
    """
    Run the actions on a release and its matched tracks (a map of track ID to tags, in the release's
    track order). The actions are applied in-memory; nothing is written to disk.
    """
    release_tags = uniq([t for a in actions for t in a.tags if t in RELEASE_TAGS])
    track_tags = uniq([t for a in actions for t in a.tags if t not in RELEASE_TAGS])

    # If the first track is one of the matched tracks, spare ourselves the second read. Make a copy
    # so that the release tags are independent from the track.
    first_track_id = next(iter(release.track_paths))
    if first_track_id in matched_tracks:
        release._tags = copy.deepcopy(matched_tracks[first_track_id])

    original_release_values = {t: release.get(t) for t in release_tags}
    original_track_values = {
        track_id: {t: _get_audiotags_value(tags, t) for t in track_tags} for track_id, tags in matched_tracks.items()
    }

    for act in actions:
        # A copy action reads its source tag once, before any of its destination tags are written,
        # so that a destination that is also the source does not feed into the other destinations.
        # A release tag cannot be copied from several tracks at once, so when a track tag is copied
        # to a release tag, the source is read from the first matched track.
        copy_sources: dict[str, str | list[str] | None] = dict.fromkeys(matched_tracks)
        if isinstance(act.behavior, CopyAction):
            source_tag = act.behavior.source
            for track_id, tags in matched_tracks.items():
                value = (
                    release.get(source_tag) if source_tag in RELEASE_TAGS else _get_audiotags_value(tags, source_tag)
                )
                copy_sources[track_id] = value if isinstance(value, list) else value_to_str(value)

        for tag in act.tags:
            if tag in RELEASE_TAGS:
                source = next(iter(copy_sources.values()))
                release.set(tag, execute_action(act, tag, source, release.get(tag)))
                continue
            for track_id, tags in matched_tracks.items():
                value = execute_action(act, tag, copy_sources[track_id], _get_audiotags_value(tags, tag))
                _set_audiotags_value(tags, tag, value)

    # Compute real changes by diffing the tags.
    release_changes: list[Changes] = [
        (t, original, new) for t, original in original_release_values.items() if (new := release.get(t)) != original
    ]
    track_changes: list[tuple[AudioTags, list[Changes]]] = []
    for track_id, tags in matched_tracks.items():
        tag_changes: list[Changes] = [
            (t, original, new)
            for t, original in original_track_values[track_id].items()
            if (new := _get_audiotags_value(tags, t)) != original
        ]
        if tag_changes:
            track_changes.append((tags, tag_changes))

    # A changed release tag is written to every track of the release. Unchanged release tags are
    # left alone, even on the tracks where they differ from the release's value.
    changed_release_tags = [t for t, original in original_release_values.items() if release.get(t) != original]
    changed_audio_tags = [t for t in changed_release_tags if t not in DATAFILE_TAGS]
    tracks_to_write = [tags for tags, _ in track_changes]
    if changed_audio_tags:
        tracks_to_write = []
        for track_id, path in release.track_paths.items():
            tags = matched_tracks.get(track_id) or AudioTags.from_file(path)
            dirty = any(tags is x for x, _ in track_changes)
            for tag in changed_audio_tags:
                new = release.get(tag)
                if _get_audiotags_value(tags, tag) != new:
                    _set_audiotags_value(tags, tag, new)
                    dirty = True
            if dirty:
                tracks_to_write.append(tags)

    return PlannedReleaseChanges(
        release=release,
        release_changes=release_changes,
        track_changes=track_changes,
        tracks_to_write=tracks_to_write,
        write_datafile=any(t in DATAFILE_TAGS for t in changed_release_tags),
    )


def value_to_str(value: TagValue) -> str:
    if isinstance(value, bool):
        return str(value).lower()
    if value:
        return str(value)
    return ""


def matches_pattern(pattern: Pattern, value: TagValue) -> bool:
    value = value_to_str(value)

    needle = pattern.needle
    haystack = value
    if pattern.case_insensitive:
        needle = needle.lower()
        haystack = haystack.lower()

    if pattern.strict_start and pattern.strict_end:
        return haystack == needle
    if pattern.strict_start:
        return haystack.startswith(needle)
    if pattern.strict_end:
        return haystack.endswith(needle)
    return needle in haystack


def execute_action(
    action: Action,
    tag: Tag,
    copy_source: str | list[str] | None,
    value: AnyTagValue,
) -> AnyTagValue:
    """Execute an action on the value of a tag and return the tag's new value."""
    if tag not in SINGLE_VALUE_TAGS:
        assert isinstance(value, list)
        return execute_multi_value_action(action, copy_source, value)

    assert not isinstance(value, list)
    v = execute_single_action(action, copy_source, value)
    if tag in ("new", "favorite"):
        if v != "true" and v != "false":
            raise InvalidReplacementValueError(
                f"Failed to assign new value {v} to {tag}: value must be string `true` or `false`"
            )
        return v == "true"
    if tag == "rating":
        if v is None or v == "":
            return None
        try:
            rating = int(v)
        except ValueError as e:
            raise InvalidReplacementValueError(
                f"Failed to assign new value {v} to rating: value must be an integer 1-100 or empty to clear"
            ) from e
        if rating < 1 or rating > 100:
            raise InvalidReplacementValueError(
                f"Failed to assign new value {v} to rating: value must be between 1 and 100"
            )
        return rating
    if tag in DATE_TAGS:
        return _parse_date_tag(tag, v)
    if tag == "releasetype":
        return v or "unknown"
    return v


# Factor out the logic for executing an action on a single-value tag and a multi-value tag.
def execute_single_action(
    action: Action,
    copy_source: str | list[str] | None,
    value: TagValue,
) -> str | None:
    bhv = action.behavior

    # The copy action ignores the destination value entirely: it writes the (optionally
    # sed-transformed) source value. The pattern, if set, filters the source value.
    if isinstance(bhv, CopyAction):
        source = copy_source if isinstance(copy_source, str) else "; ".join(copy_source or [])
        if action.pattern and not matches_pattern(action.pattern, source):
            return value_to_str(value)
        if bhv.sed is not None:
            return bhv.sed.src.sub(bhv.sed.dst, source)
        return source

    if action.pattern and not matches_pattern(action.pattern, value):
        return value_to_str(value)

    strvalue = value_to_str(value)

    if isinstance(bhv, ReplaceAction):
        return bhv.replacement
    elif isinstance(bhv, SedAction):
        if strvalue is None:
            return None
        return bhv.src.sub(bhv.dst, strvalue)
    elif isinstance(bhv, DeleteAction):
        return None
    raise MusicError(f"Invalid action {type(bhv)} for single-value tag: Should have been caught in parsing")


def execute_multi_value_action(
    action: Action,
    copy_source: str | list[str] | None,
    values: list[str],
) -> list[str]:
    bhv = action.behavior

    # The copy action overwrites the destination list wholesale with the source value. A
    # single-value source becomes a single-element list; a multi-value source is copied as a list.
    # The pattern, if set, filters which source values are copied.
    if isinstance(bhv, CopyAction):
        source_values = [copy_source] if isinstance(copy_source, str) else list(copy_source or [])
        copied: list[str] = []
        for v in source_values:
            if action.pattern and not matches_pattern(action.pattern, v):
                continue
            newvals = [v]
            if bhv.sed is not None:
                newvals = bhv.sed.src.sub(bhv.sed.dst, v).split(";")
            for nv in newvals:
                nv = nv.strip()
                if nv:
                    copied.append(nv)
        return uniq(copied)

    # If match_pattern is specified, check which values match. And if none match, bail out.
    matching_idx = list(range(len(values)))
    if action.pattern:
        matching_idx = []
        for i, v in enumerate(values):
            if matches_pattern(action.pattern, v):
                matching_idx.append(i)
        if not matching_idx:
            return values

    if isinstance(bhv, AddAction):
        return uniq([*values, bhv.value])

    rval: list[str] = []
    for i, v in enumerate(values):
        if i not in matching_idx:
            rval.append(v)
            continue
        if isinstance(bhv, DeleteAction):
            continue
        newvals = [v]
        if isinstance(bhv, ReplaceAction):
            newvals = bhv.replacement.split(";")
        elif isinstance(bhv, SedAction):
            newvals = bhv.src.sub(bhv.dst, v).split(";")
        elif isinstance(bhv, SplitAction):
            newvals = v.split(bhv.delimiter)
        for nv in newvals:
            nv = nv.strip()
            if nv:
                rval.append(nv)
    return uniq(rval)


# The following functions are for leveraging the rules engine as a performant query engine.


def fast_search_for_matching_releases(
    c: Config,
    matcher: MatcherExpression,
    *,
    include_loose_tracks: bool = True,
) -> list[FastSearchResult]:
    """Basically the same thing as fast_search_for_matching_tracks but with releases."""
    time_start = time.time()
    for m in list_matchers(matcher):
        # Allow track tags if both trackartist and releaseartist are defined: means a shorthand was
        # used. Just ignore trackartist.
        track_tags = [t for t in m.tags if t not in RELEASE_TAGS]
        if track_tags and not any(t.startswith("releaseartist") for t in m.tags):
            raise TrackTagNotAllowedError(
                f"Track tags are not allowed when matching against releases: {', '.join(track_tags)}"
            )

    condition, args = _build_fast_search_condition(c, matcher)
    query = f"""
        SELECT DISTINCT r.id, r.source_path
        FROM tracks t
        JOIN releases r ON r.id = t.release_id
        WHERE {condition}
    """
    if not include_loose_tracks:
        query += " AND r.releasetype <> 'loosetrack'"
    query += " ORDER BY r.source_path"
    logger.debug(f"Constructed matching query {query}")
    results: list[FastSearchResult] = []
    with connect(c) as conn:
        for row in conn.execute(query, args):
            results.append(FastSearchResult(id=row["id"], path=Path(row["source_path"]).resolve()))
    logger.debug(f"Matched {len(results)} releases from the read cache in {time.time() - time_start} seconds")
    return results


def filter_track_false_positives_using_read_cache(
    c: Config,
    matcher: MatcherExpression,
    tracks: list[Track],
) -> list[Track]:
    time_start = time.time()
    members = _find_collection_members_of_matchers(
        c,
        [matcher],
        release_ids=uniq([t.release.id for t in tracks]),
        track_ids=[t.id for t in tracks],
    )
    rval = []
    for t in tracks:

        def test_track(m: Matcher, t: Track = t) -> bool:
            return _cached_track_matches(m, t, members[id(m)])

        if evaluate_matcher(matcher, test_track):
            rval.append(t)
    logger.debug(f"Filtered {len(tracks)} tracks down to {len(rval)} tracks in {time.time() - time_start} seconds")
    return rval


def _cached_track_matches(matcher: Matcher, t: Track, members: CollectionMembers) -> bool:
    for field in matcher.tags:
        match = False
        # fmt: off
        match = match or (field == "tracktitle" and matches_pattern(matcher.pattern, t.tracktitle))
        match = match or (field == "releasedate" and matches_pattern(matcher.pattern, t.release.releasedate))
        match = match or (field == "originaldate" and matches_pattern(matcher.pattern, t.release.originaldate))
        match = match or (field == "compositiondate" and matches_pattern(matcher.pattern, t.release.compositiondate))
        match = match or (field == "recordingdate" and matches_pattern(matcher.pattern, t.release.recordingdate))
        match = match or (field == "edition" and matches_pattern(matcher.pattern, t.release.edition))
        match = match or (field == "catalognumber" and matches_pattern(matcher.pattern, t.release.catalognumber))
        match = match or (field == "media" and matches_pattern(matcher.pattern, t.release.media))
        match = match or (field == "tracknumber" and matches_pattern(matcher.pattern, t.tracknumber))
        match = match or (field == "tracktotal" and matches_pattern(matcher.pattern, t.tracktotal))
        match = match or (field == "discnumber" and matches_pattern(matcher.pattern, t.discnumber))
        match = match or (field == "disctotal" and matches_pattern(matcher.pattern, t.release.disctotal))
        match = match or (field == "releasetitle" and matches_pattern(matcher.pattern, t.release.releasetitle))
        match = match or (field == "releasetype" and matches_pattern(matcher.pattern, t.release.releasetype))
        match = match or (field == "new" and matches_pattern(matcher.pattern, t.release.new))
        match = match or (field == "favorite" and matches_pattern(matcher.pattern, t.release.favorite))
        match = match or (field == "rating" and matches_pattern(matcher.pattern, str(t.release.rating) if t.release.rating is not None else ""))
        match = match or (field == "genre" and any(matches_pattern(matcher.pattern, x) for x in t.release.genres))
        match = match or (field == "secondarygenre" and any(matches_pattern(matcher.pattern, x) for x in t.release.secondary_genres))
        match = match or (field == "descriptor" and any(matches_pattern(matcher.pattern, x) for x in t.release.descriptors))
        match = match or (field == "label" and any(matches_pattern(matcher.pattern, x) for x in t.release.labels))
        match = match or (field == "trackartist[main]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.main))
        match = match or (field == "trackartist[guest]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.guest))
        match = match or (field == "trackartist[remixer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.remixer))
        match = match or (field == "trackartist[producer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.producer))
        match = match or (field == "trackartist[composer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.composer))
        match = match or (field == "trackartist[conductor]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.conductor))
        match = match or (field == "trackartist[djmixer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.trackartists.djmixer))
        match = match or (field == "releaseartist[main]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.main))
        match = match or (field == "releaseartist[guest]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.guest))
        match = match or (field == "releaseartist[remixer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.remixer))
        match = match or (field == "releaseartist[producer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.producer))
        match = match or (field == "releaseartist[composer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.composer))
        match = match or (field == "releaseartist[conductor]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.conductor))
        match = match or (field == "releaseartist[djmixer]" and any(matches_pattern(matcher.pattern, x.name) for x in t.release.releaseartists.djmixer))
        match = match or (field == "collage" and t.release.id in members.release_ids)
        match = match or (field == "playlist" and t.id in members.track_ids)
        # fmt: on
        if match:
            return True
    return False


def filter_release_false_positives_using_read_cache(
    c: Config,
    matcher: MatcherExpression,
    releases: list[Release],
    *,
    include_loose_tracks: bool = True,
) -> list[Release]:
    time_start = time.time()
    members = _find_collection_members_of_matchers(c, [matcher], release_ids=[r.id for r in releases])
    rval = []
    for r in releases:
        if not include_loose_tracks and r.releasetype == "loosetrack":
            continue

        def test_release(m: Matcher, r: Release = r) -> bool:
            return _cached_release_matches(m, r, members[id(m)])

        if evaluate_matcher(matcher, test_release):
            rval.append(r)
    logger.debug(
        f"Filtered {len(releases)} releases down to {len(rval)} releases in {time.time() - time_start} seconds"
    )
    return rval


def _cached_release_matches(matcher: Matcher, r: Release, members: CollectionMembers) -> bool:
    for field in matcher.tags:
        match = False
        # Only attempt to match the release tags; ignore track tags.
        # fmt: off
        match = match or (field == "releasedate" and matches_pattern(matcher.pattern, r.releasedate))
        match = match or (field == "originaldate" and matches_pattern(matcher.pattern, r.originaldate))
        match = match or (field == "compositiondate" and matches_pattern(matcher.pattern, r.compositiondate))
        match = match or (field == "recordingdate" and matches_pattern(matcher.pattern, r.recordingdate))
        match = match or (field == "edition" and matches_pattern(matcher.pattern, r.edition))
        match = match or (field == "catalognumber" and matches_pattern(matcher.pattern, r.catalognumber))
        match = match or (field == "media" and matches_pattern(matcher.pattern, r.media))
        match = match or (field == "disctotal" and matches_pattern(matcher.pattern, r.disctotal))
        match = match or (field == "releasetitle" and matches_pattern(matcher.pattern, r.releasetitle))
        match = match or (field == "releasetype" and matches_pattern(matcher.pattern, r.releasetype))
        match = match or (field == "new" and matches_pattern(matcher.pattern, r.new))
        match = match or (field == "favorite" and matches_pattern(matcher.pattern, r.favorite))
        match = match or (field == "rating" and matches_pattern(matcher.pattern, str(r.rating) if r.rating is not None else ""))
        match = match or (field == "genre" and any(matches_pattern(matcher.pattern, x) for x in r.genres))
        match = match or (field == "secondarygenre" and any(matches_pattern(matcher.pattern, x) for x in r.secondary_genres))
        match = match or (field == "descriptor" and any(matches_pattern(matcher.pattern, x) for x in r.descriptors))
        match = match or (field == "label" and any(matches_pattern(matcher.pattern, x) for x in r.labels))
        match = match or (field == "releaseartist[main]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.main))
        match = match or (field == "releaseartist[guest]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.guest))
        match = match or (field == "releaseartist[remixer]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.remixer))
        match = match or (field == "releaseartist[conductor]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.conductor))
        match = match or (field == "releaseartist[producer]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.producer))
        match = match or (field == "releaseartist[composer]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.composer))
        match = match or (field == "releaseartist[djmixer]" and any(matches_pattern(matcher.pattern, x.name) for x in r.releaseartists.djmixer))
        match = match or (field == "collage" and r.id in members.release_ids)
        # fmt: on
        if match:
            return True
    return False


# Tags whose cached value is normalized on the way into the cache (defaulted when missing, dots
# stripped), so the cached value cannot stand in for the on-disk value when emulating an action.
_CACHE_NORMALIZED_TAGS: set[Tag] = {"tracknumber", "tracktotal", "discnumber", "disctotal"}
# Titles are only defaulted when missing: the cached value is trustworthy unless it is the default.
_CACHE_DEFAULT_TITLES: dict[Tag, str] = {"tracktitle": "Unknown Title", "releasetitle": "Unknown Release"}
# Tags whose duplicate values are dropped on the way into the cache. The actions deduplicate the
# values they touch, so an action that touches one of these tags may rewrite duplicated on-disk
# values even if the cached values come out unchanged.
_CACHE_DEDUPLICATED_TAGS: set[Tag] = {"genre", "secondarygenre", "descriptor", "label"}


def filter_track_noops_using_read_cache(
    actions: list[Action],
    tracks: list[Track],
) -> list[Track]:
    """
    Emulate the actions on the cached values of each track and drop the tracks that the actions
    would leave unchanged. This assumes that the read cache is up to date. Tracks whose outcome
    cannot be determined from the cache are kept.
    """
    time_start = time.time()
    rval = [t for t in tracks if _actions_may_change_cached_track(actions, t)]
    logger.debug(
        f"Filtered {len(tracks)} tracks down to {len(rval)} tracks with changes in {time.time() - time_start} seconds"
    )
    return rval


def _cached_tag_values(t: Track) -> dict[Tag, str | list[str]]:
    def names(xs: list[Artist]) -> list[str]:
        return [x.name for x in xs if not x.alias]

    r = t.release
    return {
        "tracktitle": t.tracktitle,
        "tracknumber": t.tracknumber,
        "tracktotal": value_to_str(t.tracktotal),
        "discnumber": t.discnumber,
        "disctotal": value_to_str(r.disctotal),
        "releasetitle": r.releasetitle,
        "releasetype": r.releasetype,
        "releasedate": value_to_str(r.releasedate),
        "originaldate": value_to_str(r.originaldate),
        "compositiondate": value_to_str(r.compositiondate),
        "recordingdate": value_to_str(r.recordingdate),
        "edition": value_to_str(r.edition),
        "catalognumber": value_to_str(r.catalognumber),
        "media": value_to_str(r.media),
        "new": value_to_str(r.new),
        "favorite": value_to_str(r.favorite),
        "rating": str(r.rating) if r.rating is not None else "",
        "genre": list(r.genres),
        "secondarygenre": list(r.secondary_genres),
        "descriptor": list(r.descriptors),
        "label": list(r.labels),
        "trackartist[main]": names(t.trackartists.main),
        "trackartist[guest]": names(t.trackartists.guest),
        "trackartist[remixer]": names(t.trackartists.remixer),
        "trackartist[producer]": names(t.trackartists.producer),
        "trackartist[composer]": names(t.trackartists.composer),
        "trackartist[conductor]": names(t.trackartists.conductor),
        "trackartist[djmixer]": names(t.trackartists.djmixer),
        "releaseartist[main]": names(r.releaseartists.main),
        "releaseartist[guest]": names(r.releaseartists.guest),
        "releaseartist[remixer]": names(r.releaseartists.remixer),
        "releaseartist[producer]": names(r.releaseartists.producer),
        "releaseartist[composer]": names(r.releaseartists.composer),
        "releaseartist[conductor]": names(r.releaseartists.conductor),
        "releaseartist[djmixer]": names(r.releaseartists.djmixer),
    }


def _actions_may_change_cached_track(actions: list[Action], t: Track) -> bool:
    """
    Mirror execute_metadata_actions on the cached values. Returns False only if the actions are
    known to leave every tag unchanged.
    """
    values = _cached_tag_values(t)

    def trustworthy(field: Tag) -> bool:
        return field not in _CACHE_NORMALIZED_TAGS and values[field] != _CACHE_DEFAULT_TITLES.get(field)

    for act in actions:
        copy_source: str | list[str] | None = None
        if isinstance(act.behavior, CopyAction):
            if not trustworthy(act.behavior.source):
                return True
            copy_source = values[act.behavior.source]
        for field in act.tags:
            if not trustworthy(field):
                return True
            # These live in the release's datafile, which the tracks of a release share. A copy
            # writes each track's own value into it and the last track wins, so dropping a track
            # can change the outcome.
            if copy_source is not None and field in ("new", "favorite", "rating"):
                return True
            # A release tag copied from a track tag takes the value of the release's first matched
            # track, so dropping a track can change which track that is.
            if (
                isinstance(act.behavior, CopyAction)
                and field in RELEASE_TAGS
                and act.behavior.source not in RELEASE_TAGS
            ):
                return True
            old = values[field]
            new: str | list[str]
            if isinstance(old, list):
                # Unless execute_multi_value_action returns the values as they are, it deduplicates
                # them, which may change the on-disk values even if the cached values do not change.
                if field in _CACHE_DEDUPLICATED_TAGS and (
                    isinstance(act.behavior, CopyAction)
                    or not act.pattern
                    or any(matches_pattern(act.pattern, v) for v in old)
                ):
                    return True
                new = execute_multi_value_action(act, copy_source, old)
            else:
                v = execute_single_action(act, copy_source, old)
                if field in ("new", "favorite"):
                    # An invalid value fails the rule: keep the track so that the executor raises.
                    if v != "true" and v != "false":
                        return True
                elif field == "rating":
                    if v and not (v.isdecimal() and 1 <= int(v) <= 100):
                        return True
                elif field in DATE_TAGS:
                    v = value_to_str(_parse_date_tag(field, v))
                elif field == "releasetype":
                    v = v or "unknown"
                new = v or ""
            if new != old:
                return True
    return False
