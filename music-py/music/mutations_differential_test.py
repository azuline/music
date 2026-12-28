"""
A side-by-side comparison of the two implementations of everything that changes a library: the rule
parser, the rules engine, and the release, track, collage, and playlist modules.

An implementation is selected when `music` is imported, so the two cannot run in one process. Each
one walks the same scenario over the same library in a process of its own. After every step of the
scenario, it reports what the step returned or raised, the tags of every track, every row of the
cache, and the files of the library. The tests compare the reports step by step.

The library is the one of the cache comparison, with IDs on disk, so that the two implementations
operate on the same releases and tracks. Both work at the same path, one after the other, because
the cache stores absolute paths.
"""

import dataclasses
import fcntl
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import unicodedata
from collections.abc import Callable
from pathlib import Path
from typing import Any

import mutagen.flac
import mutagen.mp4
import pytest

from music.audiotags import SUPPORTED_AUDIO_EXTENSIONS, AudioTags, MusicDate, MusicDateRange
from music.cache import (
    get_playlist,
    get_release,
    list_releases,
    list_tracks,
    update_cache,
)
from music.cache_differential_test import COVER, IMPLEMENTATIONS, _config, _make_corpus, _report
from music.collages import (
    add_release_to_collage,
    create_collage,
    delete_collage,
    remove_release_from_collage,
    rename_collage,
    serialize_collage,
    upsert_collage,
)
from music.common import IMPLEMENTATION, sanitize_dirname, sanitize_filename
from music.config import Config
from music.playlists import (
    add_track_to_playlist,
    create_playlist,
    delete_playlist,
    delete_playlist_cover_art,
    remove_track_from_playlist,
    rename_playlist,
    serialize_playlist,
    set_playlist_cover_art,
    upsert_playlist,
)
from music.releases import (
    create_single_release,
    delete_release,
    delete_release_cover_art,
    find_releases_matching_rule,
    find_releases_with_matching_track,
    list_tag_entities_of_releases,
    reflush_releases,
    run_actions_on_release,
    serialize_release_metadata,
    set_release_cover_art,
    set_release_rating,
    toggle_release_favorite,
    toggle_release_new,
    upsert_release_metadata,
)
from music.rule_parser import Action, Matcher, MatcherExpression, Pattern, Rule, RuleSyntaxError, list_matchers
from music.rules import (
    MetadataMutationPlan,
    execute_metadata_rule,
    execute_stored_metadata_rules,
    matches_pattern,
)
from music.tracks import expand_case_insensitive_matcher, find_tracks_matching_rule, run_actions_on_track

UUID_REGEX = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")

MATCHERS = [
    "tracktitle:Track",
    "tracktitle:^Track 1$",
    "artist:^alias artist$:i",
    "trackartist[main],releaseartist[guest]:Guest",
    "genre:K-Pop and not tracktitle:1-2",
    "genre:K-Pop or genre:House and label:Label",
    "(genre:K-Pop or genre:House) and label:Label",
    "not (genre:K-Pop or media:CD)",
    "not not genre:K-Pop",
    "genre:K-Pop and (not label:Nope) and (tracktitle:1-1 or tracktitle:2-1)",
    "((tracktitle:Track))",
    # Quoting, with the quote doubled to escape it.
    "tracktitle:'Track 1'",
    "'tracktitle:Track 1'",
    'tracktitle:"Track 1" and releasetitle:"I Love"',
    "tracktitle:'it''s'",
    'tracktitle:"say ""hi"""',
    # The colon and the slash are doubled to escape them.
    "tracktitle:a::b",
    "tracktitle:a::b:i",
    "releasetitle:AC//DC",
    r"tracktitle:\^Track\$",
    # Text that is not ASCII, composed and decomposed.
    "tracktitle:Café",
    "tracktitle:Cafe\u0301 and releasetitle:Pokémon",
    "releasetitle:^Pokémon$:i or artist:BEYONCÉ:i",
    "tracktitle:日本語 and not genre:ポップ",
    # A keyword is only a keyword where one may appear.
    "genre:and",
    "genre:Rock and Roll",
    "tracktitle:not",
    "new:true and releasetype:ep",
    "tracknumber:^1$ and discnumber:^2$",
    "releasedate:1990 or originaldate:1999 or compositiondate:1780",
    # Errors.
    "",
    "   ",
    "tracktitle",
    "tracktitle:",
    "nope:Track",
    "tracktitle:Track:x",
    "tracktitle:Track:i:i",
    "genre:a and",
    "genre:a or",
    "and genre:a",
    "not",
    "genre:a not genre:b",
    "genre:a genre:b",
    "(genre:a",
    "genre:a)",
    "()",
    "genre:a and (genre:b or)",
    'genre:"abc',
    "genre:'abc",
    "tracktitle:é and",
    "tracktitle:日本語 and (genre:ポップ",
]

# Each action is parsed without a matcher and with this one.
ACTION_MATCHER = "tracktitle:Track"
ACTIONS = [
    "replace:lalala",
    "tracktitle/replace:lalala",
    "tracktitle:^x$:i/replace:lalala",
    "matched:^x/replace:lalala",
    "genre,label/replace:a;b",
    r"sed:(\w+) (\w+):\2 \1",
    r"tracktitle/sed:(?P<head>\w+) (?P<tail>\w+):\g<tail> \g<head>",
    r"tracktitle/sed:^(.)(?=.):\1::",
    "tracktitle/sed:a//b:c::d",
    "genre/split:;",
    "genre/split:::",
    "genre/add:New Genre",
    "tracktitle/delete",
    "genre:K-Pop/delete",
    "edition/copy:releasetitle",
    r"genre/copy:label:sed:(.+) Label:\1",
    "media/replace:Vinyl",
    "tracktitle/copy:media",
    "artist/replace:Someone",
    "trackartist[main],releaseartist[main]/add:Someone",
    "tracktitle/replace:日本語",
    "tracktitle:Café/sed:é:e",
    # Errors.
    "",
    "replace",
    "replace:",
    "tracktitle/",
    "tracktitle/nope:x",
    "nope/replace:x",
    "tracktitle/replace:a:b",
    "tracktitle/delete:x",
    "tracktitle/sed:a",
    "tracktitle/sed:a:b:c",
    "tracktitle/split:x",
    "tracktitle/add:x",
    "tracknumber/split:x",
    "genre/split:",
    "genre/add:",
    "edition/copy:",
    "edition/copy:nope",
    "edition/copy:genre",
    "genre/copy:tracktitle:nope:a:b",
    "genre/copy:tracktitle:sed:a",
    "new/replace:true",
    "tracktitle:Track:x/replace:a",
]

PATTERNS: list[tuple[Pattern, Any]] = [
    (Pattern("Track"), "A Track"),
    (Pattern("track"), "A Track"),
    (Pattern("track", case_insensitive=True), "A Track"),
    (Pattern("Track", strict_start=True), "A Track"),
    (Pattern("A", strict_start=True), "A Track"),
    (Pattern("Track", strict_end=True), "A Track"),
    (Pattern("A Track", strict_start=True, strict_end=True), "A Track"),
    (Pattern("a track", strict_start=True, strict_end=True, case_insensitive=True), "A Track"),
    (Pattern("STRASSE", case_insensitive=True), "straße"),
    (Pattern("é"), "Cafe\u0301"),
    (Pattern("CAFÉ", case_insensitive=True), "café"),
    (Pattern("1", strict_start=True, strict_end=True), 1),
    (Pattern("1"), 10),
    (Pattern("true"), True),
    (Pattern("false"), True),
    (Pattern("True"), True),
    (Pattern("1990"), MusicDate(1990, 2, 5)),
    (Pattern("1990-02", strict_start=True), MusicDate(1990, 2, 5)),
    (Pattern("1780/1790", strict_start=True), MusicDateRange(MusicDate(1780), MusicDate(1790, 3))),
    (Pattern("x"), None),
    (Pattern(""), None),
    (Pattern(""), ""),
    (Pattern("", strict_start=True, strict_end=True), "x"),
]

SANITIZED_NAMES = [
    "Plain",
    'a:b?c<d>e"f|g*h/i\\j',
    ".hidden",
    "trailing. ",
    "Café Pokémon",
    "Cafe\u0301",
    "日本語" * 100,
    "é" * 200 + ".flac",
    "a" * 300 + ".m4a",
    "a" * 300 + ".toolongextension",
    "",
]


def _attempt(fn: Callable[[], Any]) -> Any:
    """What a call returned, or the error that it raised."""
    try:
        return {"returned": fn()}
    except RuleSyntaxError as e:
        # The reason that a regex is invalid is worded by the regex engine, which the two
        # implementations do not share.
        feedback = re.sub(r"(invalid pattern: ).*", r"\1<reason>", e.feedback)
        return {"raised": [type(e).__name__, e.rule_name, e.rule, e.index, feedback]}
    except Exception as e:
        return {"raised": [type(e).__name__, str(e)]}


def _parse_matcher(raw: str) -> Any:
    matcher = Matcher.parse(raw)
    return {
        "repr": repr(matcher),
        "str": str(matcher),
        "roundtrips": Matcher.parse(str(matcher)) == matcher,
        "matchers": [repr(m) for m in list_matchers(matcher)],
        "positive matchers": [repr(m) for m in list_matchers(matcher, include_negated=False)],
    }


def _parse_action(raw: str, matcher: MatcherExpression | None) -> Any:
    action = Action.parse(raw, 1, matcher)
    return {"repr": repr(action), "str": str(action)}


def _report_parser() -> dict[str, Any]:
    """What the functions that do not touch a library return."""
    action_matcher = Matcher.parse(ACTION_MATCHER)
    rules = [
        Rule.parse("tracktitle:Track", ["replace:lalala"]),
        Rule.parse("genre:K-Pop and not label:x", ["genre/add:Pop", r"tracktitle/sed:(\w+):\1!"], ["new:true"]),
        Rule.parse("tracktitle:'a b'", ["tracktitle/replace:a::b//c"], ["tracktitle:'c d' or genre:e"]),
    ]
    return {
        "matchers": {raw: _attempt(lambda raw=raw: _parse_matcher(raw)) for raw in MATCHERS},  # type: ignore[misc]
        "actions": {
            raw: [
                _attempt(lambda raw=raw: _parse_action(raw, None)),  # type: ignore[misc]
                _attempt(lambda raw=raw: _parse_action(raw, action_matcher)),  # type: ignore[misc]
            ]
            for raw in ACTIONS
        },
        "rules": [{"repr": repr(rule), "str": str(rule)} for rule in rules],
        "invalid rules": [
            _attempt(lambda: repr(Rule.parse("tracktitle:Track and", ["replace:x"]))),
            _attempt(lambda: repr(Rule.parse("tracktitle:Track", ["replace:x", "nope"]))),
            _attempt(lambda: repr(Rule.parse("tracktitle:Track", ["replace:x"], ["nope"]))),
            _attempt(lambda: repr(Rule.parse("tracktitle:Track", []))),
        ],
        "patterns": [[repr(pattern), repr(value), matches_pattern(pattern, value)] for pattern, value in PATTERNS],
    }


def _release_id(c: Config, dirname: str) -> str:
    """The ID of the release in a directory of the source directory, as the scenario found it."""
    renamed = c.cache_dir / "renamed.json"
    if renamed.exists():
        dirname = json.loads(renamed.read_text()).get(unicodedata.normalize("NFC", dirname), dirname)
    [release] = [
        r
        for r in list_releases(c)
        if unicodedata.normalize("NFC", r.source_path.name) == unicodedata.normalize("NFC", dirname)
    ]
    return release.id


def _track_id(c: Config, dirname: str, index: int) -> str:
    """The ID of a track of a release, by its position among the IDs of the tracks of the release."""
    release_id = _release_id(c, dirname)
    return sorted(t.id for t in list_tracks(c) if t.release.id == release_id)[index]


def _track_path(c: Config, dirname: str, index: int) -> Path:
    track_id = _track_id(c, dirname, index)
    [track] = [t for t in list_tracks(c) if t.id == track_id]
    return track.source_path


def _find_releases(c: Config, matcher: MatcherExpression) -> Any:
    releases = find_releases_matching_rule(c, matcher)
    return {
        "releases": sorted(r.id for r in releases),
        "releases but loose tracks": sorted(
            r.id for r in find_releases_matching_rule(c, matcher, include_loose_tracks=False)
        ),
        "entities": {
            entity: sorted(list_tag_entities_of_releases(c, entity, releases))  # type: ignore[arg-type]
            for entity in ["artist", "genre", "label", "descriptor"]
        },
    }


def _find(c: Config) -> Any:
    found: dict[str, Any] = {}
    some_track_ids = sorted(t.id for t in list_tracks(c))[::3]
    for raw in MATCHERS:
        try:
            matcher = Matcher.parse(raw)
        except RuleSyntaxError:
            continue
        found[raw] = {
            "tracks": sorted(t.id for t in find_tracks_matching_rule(c, matcher)),
            "tracks of some": sorted(t.id for t in find_tracks_matching_rule(c, matcher, track_ids=some_track_ids)),
            # Track tags cannot be matched against releases.
            "releases": _attempt(lambda matcher=matcher: _find_releases(c, matcher)),  # type: ignore[misc]
            "releases with track": sorted(r.id for r in find_releases_with_matching_track(c, matcher)),
        }
    for raw in [
        "artist:'alias artist':i",
        "genre:k-pop:i",
        "label:'^OTHER LABEL$':i",
        "tracktitle:track:i",
        "genre:K-Pop",
    ]:
        matcher = Matcher.parse(raw)
        assert isinstance(matcher, Matcher)
        found[f"expand {raw}"] = [repr(m) for m in expand_case_insensitive_matcher(c, matcher)]
    return found


def _run_rule(
    matcher: str,
    actions: list[str],
    ignore: list[str] | None = None,
    *,
    dry_run: bool = False,
    confirmed: bool | None = None,
) -> Callable[[Config], Any]:
    """Execute a rule, and return the plan that was previewed and the number of changes to confirm."""

    def run(c: Config) -> Any:
        seen: dict[str, Any] = {}

        def preview(_: Config, plan: MetadataMutationPlan) -> None:
            seen["plan"] = [
                {
                    "release": [
                        r.release.id,
                        str(r.release.source_path),
                        repr(r.release.track_paths),
                        r.release.disctotal,
                    ],
                    "release_changes": repr(r.release_changes),
                    "track_changes": [[tags.id, repr(changes)] for tags, changes in r.track_changes],
                    "tracks_to_write": [repr(tags) for tags in r.tracks_to_write],
                    "write_datafile": r.write_datafile,
                }
                for r in plan.releases
            ]
            seen["num_changes"] = plan.num_changes
            seen["num_tracks"] = plan.num_tracks

        def confirm(num_changes: int) -> bool:
            seen["confirmed"] = num_changes
            assert confirmed is not None
            return confirmed

        execute_metadata_rule(
            c,
            Rule.parse(matcher, actions, ignore),
            dry_run=dry_run,
            confirm_yes=confirmed is not None,
            preview=preview,
            confirm=confirm if confirmed is not None else None,
        )
        return seen

    return run


def _run_stored_rules(c: Config) -> None:
    c = dataclasses.replace(
        c,
        stored_metadata_rules=[
            Rule.parse("genre:'^Deep House$'", ["replace:Stored House"]),
            Rule.parse("genre:'^Stored House$'", ["genre/add:Stored"], ["tracktitle:1-2"]),
        ],
    )
    execute_stored_metadata_rules(c)


def _reflush(c: Config, **kwargs: Any) -> Any:
    """Reflush, and return which files and directories it wrote, created, or removed."""

    def stat() -> dict[str, int]:
        return {str(p.relative_to(c.music_source_dir)): p.stat().st_mtime_ns for p in c.music_source_dir.rglob("*")}

    # The scenario names releases by the directories that they had at the start.
    before_dirs = {r.id: r.source_path.name for r in list_releases(c)}
    before = stat()
    reflush_releases(c, **kwargs)
    after = stat()
    renamed_path = c.cache_dir / "renamed.json"
    renamed = json.loads(renamed_path.read_text()) if renamed_path.exists() else {}
    originals = {current: original for original, current in renamed.items()}
    for release in list_releases(c):
        original = originals.get(before_dirs[release.id], before_dirs[release.id])
        renamed[unicodedata.normalize("NFC", original)] = release.source_path.name
    renamed_path.write_text(json.dumps(renamed))
    return {
        "removed": sorted(before.keys() - after.keys()),
        "created": sorted(after.keys() - before.keys()),
        "written": sorted(p for p in before.keys() & after.keys() if before[p] != after[p]),
    }


def _edit_release(c: Config) -> Any:
    release_id = _release_id(c, "Rélease")
    toml = serialize_release_metadata(c, release_id)
    edited = toml
    for old, new in [
        ('title = "', 'title = "Edited '),
        ('releasetype = "single"', 'releasetype = "album"'),
        ('edition = "', 'edition = "Second '),
        ("new = true", "new = false"),
        ("rating = -1", "rating = 7"),
        ('"ポップ"', '"J-Pop", "City Pop"'),
    ]:
        assert old in edited, (old, edited)
        edited = edited.replace(old, new)
    edited = re.sub(r'compositiondate = "[^"]*"', 'compositiondate = "1804 – 1808-02"', edited)
    edited = re.sub(r'releasedate = "[^"]*"', "releasedate = 2010", edited)
    upsert_release_metadata(c, release_id, edited, original_toml=toml)
    return {"before": toml, "after": serialize_release_metadata(c, release_id)}


def _edit_release_concurrently(c: Config) -> None:
    release_id = _release_id(c, "Dated")
    toml = serialize_release_metadata(c, release_id)
    toggle_release_favorite(c, release_id)
    upsert_release_metadata(c, release_id, toml.replace('title = "', 'title = "Lost '), original_toml=toml)


def _edit_release_from_resume_file(c: Config) -> Any:
    release_id = _release_id(c, "Dated")
    toml = serialize_release_metadata(c, release_id)
    resume_file = c.cache_dir / f"failed-release-edit.{release_id}.toml"
    resume_file.write_text(toml.replace('title = "', 'title = "Resumed '))
    resumed = serialize_release_metadata(c, release_id, resume_file=resume_file)
    upsert_release_metadata(c, release_id, resumed, resume_file=resume_file)
    return {"resumed": resumed, "resume file exists": resume_file.exists()}


def _edit_release_invalidly(c: Config) -> Any:
    release_id = _release_id(c, "Dated")
    toml = serialize_release_metadata(c, release_id)
    attempts = {
        "not toml": _attempt(lambda: upsert_release_metadata(c, release_id, "title = [")),
        "missing key": _attempt(lambda: upsert_release_metadata(c, release_id, toml.replace("new = ", "old = "))),
        "wrong type": _attempt(lambda: upsert_release_metadata(c, release_id, toml.replace("new = false", "new = 3"))),
        "bad rating": _attempt(
            lambda: upsert_release_metadata(c, release_id, re.sub(r"rating = -?\d+", "rating = 101", toml))
        ),
    }
    # A failed edit is kept in a file to resume from.
    failed = sorted(p.name for p in c.cache_dir.glob("failed-release-edit.*"))
    for p in c.cache_dir.glob("failed-release-edit.*"):
        p.unlink()
    return {"attempts": attempts, "failed edits": failed, "toml": toml}


def _edit_collage(c: Config) -> Any:
    before = serialize_collage(c, "Mixed")
    lines = before.splitlines()
    # Reverse the releases and drop what is now the last one.
    upsert_collage(c, "Mixed", "\n".join(reversed(lines[1:])), original_descriptions=before)
    return {"before": before, "after": serialize_collage(c, "Mixed")}


def _edit_playlist(c: Config) -> Any:
    before = serialize_playlist(c, "Mixed")
    lines = before.splitlines()
    upsert_playlist(c, "Mixed", "\n".join(reversed(lines[1:])), original_descriptions=before)
    return {"before": before, "after": serialize_playlist(c, "Mixed")}


def _edit_concurrently(c: Config) -> Any:
    collage = serialize_collage(c, "Mixed")
    add_release_to_collage(c, "Mixed", _release_id(c, "Tagger"))
    playlist = serialize_playlist(c, "Mixed")
    add_track_to_playlist(c, "Mixed", _track_id(c, "Test Release 2", 0))
    return {
        "collage": _attempt(lambda: upsert_collage(c, "Mixed", collage, original_descriptions=collage)),
        "playlist": _attempt(lambda: upsert_playlist(c, "Mixed", playlist, original_descriptions=playlist)),
        "unknown release": _attempt(lambda: upsert_collage(c, "Mixed", collage + "\nNot A Release")),
        "unknown track": _attempt(lambda: upsert_playlist(c, "Mixed", playlist + "\nNot A Track")),
    }


def _text_file(c: Config) -> Path:
    p = c.cache_dir / "notes.txt"
    p.write_text("hello")
    return p


def _image(c: Config, name: str) -> Path:
    p = c.cache_dir / name
    shutil.copyfile(COVER, p)
    return p


Step = tuple[str, Callable[[Config], Any]]

# The scenario. The steps run in this order on one library, so each starts from what the ones before
# it left behind. A step that raises is reported as such, and the scenario goes on.
STEPS: list[Step] = [
    ("find", _find),
    # Rules.
    ("rule: sed with backreferences", _run_rule("tracktitle:Track", [r"sed:Track (\d+):\1. Song"])),
    (
        "rule: sed with named groups",
        _run_rule("releasetitle:^Pokémon$", [r"sed:(?P<head>Pok)(?P<tail>.*)$:\g<tail>-\g<head>"]),
    ),
    ("rule: sed with lookahead and an escaped colon", _run_rule("tracktitle:Café", [r"sed:^(.)(?=a):\1::"])),
    ("rule: boolean matcher", _run_rule("genre:K-Pop and not tracktitle:1-2", ["genre/add:Boolean"])),
    (
        "rule: nested boolean matcher",
        _run_rule(
            "(tracktitle:Song or media:CD) and not (genre:Boolean or releasetitle:Love)", ["descriptor/add:Nested"]
        ),
    ),
    ("rule: case insensitive", _run_rule("artist:'ALIAS ARTIST':i", ["replace:Renamed Artist"])),
    ("rule: strict", _run_rule("trackartist[guest]:^Guest$", ["trackartist[guest]/replace:A Guest;B Guest"])),
    ("rule: copy", _run_rule("label:'Other Label'", ["edition/copy:catalognumber"])),
    ("rule: copy with sed", _run_rule("media:CD", [r"tracktitle/copy:releasetitle:sed:^(.)(.*)-(.*)$:\3 \2 \1"])),
    ("rule: copy a multi-valued tag", _run_rule("label:'Other Label'", ["genre/copy:label"])),
    ("rule: split", _run_rule("label:'Alias Label'", ["label/split: "])),
    ("rule: delete", _run_rule("descriptor:LUSH:i", ["delete"])),
    ("rule: delete a single-valued tag", _run_rule("catalognumber:CAT", ["catalognumber/delete"])),
    ("rule: media", _run_rule("media:CD", ["replace:Vinyl", "releasetype/replace:single"])),
    ("rule: add media", _run_rule("releasetitle:Love", ["media/replace:Digital File"])),
    (
        "rule: several actions",
        _run_rule("genre:House", ["genre/add:Extra", r"genre/sed:^(Ex)tra$:\1", "genre/split:x"]),
    ),
    ("rule: ignore", _run_rule("tracktitle:Song", ["genre/add:Not First"], ["tracknumber:^1$"])),
    (
        "rule: dates",
        _run_rule("releasedate:1990", ["originaldate/replace:1989-01-02", "compositiondate/replace:1900-1910"]),
    ),
    ("rule: invalid date", _run_rule("releasedate:1990", ["releasedate/replace:garbage"])),
    ("rule: numbers", _run_rule("tracktitle:Song", ["tracknumber/replace:7", "discnumber/sed:^1$:3"])),
    ("rule: non-ascii", _run_rule("tracktitle:é", ["releasetitle/replace:日本語のアルバム", "genre/add:ポップ"])),
    ("rule: dry run", _run_rule("tracktitle:Song", ["replace:Dry"], dry_run=True)),
    ("rule: declined", _run_rule("tracktitle:Song", ["replace:Declined"], confirmed=False)),
    ("rule: confirmed", _run_rule("tracktitle:Song", [r"sed:Song:Confirmed"], confirmed=True)),
    ("rule: no matches", _run_rule("tracktitle:'Nothing Has This Title'", ["replace:x"])),
    ("rule: no changes", _run_rule("media:Vinyl", ["replace:Vinyl"])),
    ("rule: stored", _run_stored_rules),
    (
        "actions on a release",
        lambda c: run_actions_on_release(
            c, _release_id(c, "Dated"), [Action.parse("genre/add:Direct"), Action.parse("releasetitle/replace:Dated")]
        ),
    ),
    (
        "actions on a track",
        lambda c: run_actions_on_track(
            c, _track_id(c, "Dated", 0), [Action.parse(r"tracktitle/sed:^(\d)\. (.*)$:\2 \1")]
        ),
    ),
    ("actions on a missing release", lambda c: run_actions_on_release(c, "nope", [Action.parse("genre/add:x")])),
    ("actions on a missing track", lambda c: run_actions_on_track(c, "nope", [Action.parse("genre/add:x")])),
    ("find after the rules", _find),
    # Reflushing.
    ("reflush", lambda c: _reflush(c)),
    ("reflush again", lambda c: _reflush(c)),
    ("reflush one release", lambda c: _reflush(c, release_ids=[_release_id(c, "Embedded Art")], rename=True)),
    ("reflush and extract the covers", lambda c: _reflush(c, extract_covers=True)),
    ("reflush and rename", lambda c: _reflush(c, rename=True)),
    ("reflush everything", lambda c: _reflush(c, rename=True, extract_covers=True)),
    ("reflush everything again", lambda c: _reflush(c, rename=True, extract_covers=True)),
    # Releases.
    ("toggle new", lambda c: toggle_release_new(c, _release_id(c, "Test Release 1"))),
    ("toggle new back", lambda c: toggle_release_new(c, _release_id(c, "Test Release 1"))),
    ("toggle favorite", lambda c: toggle_release_favorite(c, _release_id(c, "Test Release 1"))),
    ("rate", lambda c: set_release_rating(c, _release_id(c, "Test Release 2"), 9)),
    ("rate out of range", lambda c: set_release_rating(c, _release_id(c, "Test Release 2"), 101)),
    ("unrate", lambda c: set_release_rating(c, _release_id(c, "Test Release 2"), None)),
    ("set cover art", lambda c: set_release_cover_art(c, _release_id(c, "Test Release 2"), _image(c, "Front.JPG"))),
    ("replace cover art", lambda c: set_release_cover_art(c, _release_id(c, "Rélease"), _image(c, "new.png"))),
    ("set invalid cover art", lambda c: set_release_cover_art(c, _release_id(c, "Dated"), _text_file(c))),
    ("delete cover art", lambda c: delete_release_cover_art(c, _release_id(c, "Test Release 2"))),
    ("delete missing cover art", lambda c: delete_release_cover_art(c, _release_id(c, "Dated"))),
    ("edit release", _edit_release),
    ("edit release concurrently", _edit_release_concurrently),
    ("edit release from resume file", _edit_release_from_resume_file),
    ("edit release invalidly", _edit_release_invalidly),
    (
        "mutate a missing release",
        lambda c: [
            _attempt(lambda: toggle_release_new(c, "nope")),
            _attempt(lambda: toggle_release_favorite(c, "nope")),
            _attempt(lambda: set_release_rating(c, "nope", 1)),
            _attempt(lambda: set_release_cover_art(c, "nope", _image(c, "x.jpg"))),
            _attempt(lambda: delete_release_cover_art(c, "nope")),
            _attempt(lambda: serialize_release_metadata(c, "nope")),
            _attempt(lambda: upsert_release_metadata(c, "nope", "")),
            _attempt(lambda: delete_release(c, "nope")),
        ],
    ),
    # Collages.
    ("create collage", lambda c: create_collage(c, "Mixed")),
    ("create collage again", lambda c: create_collage(c, "Mixed")),
    (
        "add to collage",
        lambda c: [
            add_release_to_collage(c, "Mixed", _release_id(c, name))
            for name in ["Test Release 1", "Rélease", "Dated", "Nested", "Test Release 1"]
        ],
    ),
    ("add a missing release to collage", lambda c: add_release_to_collage(c, "Mixed", "nope")),
    ("add to a missing collage", lambda c: add_release_to_collage(c, "Nope", _release_id(c, "Dated"))),
    ("edit collage", _edit_collage),
    ("remove from collage", lambda c: remove_release_from_collage(c, "Mixed", _release_id(c, "Rélease"))),
    ("remove from collage again", lambda c: remove_release_from_collage(c, "Mixed", _release_id(c, "Rélease"))),
    ("rename collage", lambda c: rename_collage(c, "Rose Gold", "Café Gold")),
    ("rename collage onto another", lambda c: rename_collage(c, "Café Gold", "Mixed")),
    ("rename a missing collage", lambda c: rename_collage(c, "Nope", "Other")),
    # Playlists.
    ("create playlist", lambda c: create_playlist(c, "Mixed")),
    ("create playlist again", lambda c: create_playlist(c, "Mixed")),
    (
        "add to playlist",
        lambda c: [
            add_track_to_playlist(c, "Mixed", t.id)
            for t in sorted(list_tracks(c), key=lambda t: t.id)
            if t.release.source_path.name
            in [_dirname(c, "Nested"), _dirname(c, "Dated"), _dirname(c, "Test Release 3")]
        ],
    ),
    ("add a missing track to playlist", lambda c: add_track_to_playlist(c, "Mixed", "nope")),
    ("add to a missing playlist", lambda c: add_track_to_playlist(c, "Nope", _track_id(c, "Dated", 0))),
    ("edit playlist", _edit_playlist),
    ("remove from playlist", lambda c: remove_track_from_playlist(c, "Mixed", _track_id(c, "Dated", 0))),
    ("set playlist cover art", lambda c: set_playlist_cover_art(c, "Mixed", _image(c, "Front.PNG"))),
    ("replace playlist cover art", lambda c: set_playlist_cover_art(c, "Mixed", _image(c, "other.jpg"))),
    ("set invalid playlist cover art", lambda c: set_playlist_cover_art(c, "Mixed", _text_file(c))),
    ("set cover art of a missing playlist", lambda c: set_playlist_cover_art(c, "Nope", _image(c, "x.jpg"))),
    ("rename playlist", lambda c: rename_playlist(c, "Lala Lisa", "Café Lisa")),
    ("rename playlist onto another", lambda c: rename_playlist(c, "Café Lisa", "Mixed")),
    ("rename a missing playlist", lambda c: rename_playlist(c, "Nope", "Other")),
    ("delete playlist cover art", lambda c: delete_playlist_cover_art(c, "Café Lisa")),
    ("delete cover art of a missing playlist", lambda c: delete_playlist_cover_art(c, "Nope")),
    ("edit concurrently", _edit_concurrently),
    # Singles, whose tracks stay in the playlists that they are in.
    ("create single", lambda c: create_single_release(c, _track_path(c, "Test Release 1", 0))),
    ("create single again", lambda c: create_single_release(c, _track_path(c, "Test Release 1", 0))),
    (
        "create loose track",
        lambda c: create_single_release(
            c, _track_path(c, "Dated", 0), releasetype="loosetrack", update_references=True
        ),
    ),
    (
        "create single of a track in a playlist",
        lambda c: create_single_release(
            c,
            next(t.source_path for t in sorted(_playlist_tracks(c, "Mixed"), key=lambda t: t.id)),
            update_references=True,
        ),
    ),
    ("create single of a missing file", lambda c: create_single_release(c, c.music_source_dir / "nope.m4a")),
    # Deletion, which also removes the release from its collages and its tracks from their playlists.
    ("delete release", lambda c: delete_release(c, _release_id(c, "Nested"))),
    ("delete collage", lambda c: delete_collage(c, "Mixed")),
    ("delete collage again", lambda c: delete_collage(c, "Mixed")),
    ("delete playlist", lambda c: delete_playlist(c, "Mixed")),
    ("delete playlist again", lambda c: delete_playlist(c, "Mixed")),
    ("update the whole cache", lambda c: update_cache(c, force=True)),
]


def _dirname(c: Config, original: str) -> str:
    release = get_release(c, _release_id(c, original))
    assert release is not None
    return release.source_path.name


def _playlist_tracks(c: Config, name: str) -> list[Any]:
    from music.cache import get_playlist_tracks

    assert get_playlist(c, name) is not None
    return get_playlist_tracks(c, name)


def _report_library(c: Config) -> dict[str, Any]:
    """Everything that a step may have changed: the tags, the cache, and the files."""
    report = _report(c)
    # The JSON of the `print-all` commands is of the same rows as the tables.
    del report["print_all"]
    report["tags"] = {}
    report["hashes"] = {}
    for p in sorted(c.music_source_dir.rglob("*")):
        if not p.is_file():
            continue
        key = str(p.relative_to(c.music_source_dir))
        if p.suffix.lower() in SUPPORTED_AUDIO_EXTENSIONS:
            report["tags"][key] = repr(AudioTags.from_file(p))
        elif p.suffix != ".toml":
            report["hashes"][key] = hashlib.sha256(p.read_bytes()).hexdigest()
    return report


def _add_cover_art_cases(corpus: Path) -> None:
    """Give the corpus releases whose tracks have an image in their tags beside a cover art file."""
    large = COVER.read_bytes()
    # The same image in the tags and as a file: the file is kept.
    shutil.copyfile(COVER, corpus / "Tagger" / "folder.jpg")
    flac = mutagen.flac.FLAC(corpus / "Tagger" / "track1.flac")
    picture = mutagen.flac.Picture()  # type: ignore[no-untyped-call]
    picture.type = 3
    picture.mime = "image/jpeg"
    picture.data = large
    flac.add_picture(picture)  # type: ignore[no-untyped-call]
    flac.save()
    # A larger image in the tags than the one that is a file: the one in the tags replaces the file.
    (corpus / "Test Release 2" / "cover.png").write_bytes(large[: len(large) // 2])
    for name in ["01.m4a", "02.m4a"]:
        mp4 = mutagen.mp4.MP4(corpus / "Test Release 2" / name)  # type: ignore[no-untyped-call]
        assert mp4.tags is not None
        mp4.tags["covr"] = [mutagen.mp4.MP4Cover(large, imageformat=mutagen.mp4.MP4Cover.FORMAT_JPEG)]
        mp4.save()
    # A smaller image in the tags than the one that is a file: the file is kept.
    mp4 = mutagen.mp4.MP4(corpus / "Re\u0301lease" / "1-1.m4a")  # type: ignore[no-untyped-call]
    assert mp4.tags is not None
    mp4.tags["covr"] = [mutagen.mp4.MP4Cover(large[: len(large) // 2], imageformat=mutagen.mp4.MP4Cover.FORMAT_JPEG)]
    mp4.save()


def _run_scenario(home: Path, corpus: Path) -> dict[str, Any]:
    from conftest import _make_config

    c = _config(_make_config(home))
    # The copy preserves the mtimes.
    shutil.copytree(corpus, c.music_source_dir, dirs_exist_ok=True)
    update_cache(c)
    ids = sorted({r.id for r in list_releases(c)} | {t.id for t in list_tracks(c)})
    reports: dict[str, Any] = {"start": {"library": _report_library(c)}}
    for name, step in STEPS:
        assert name not in reports
        outcome = _attempt(lambda step=step: step(c))  # type: ignore[misc]
        reports[name] = {"outcome": outcome, "library": _report_library(c)}
    return {
        "ids": ids,
        "parser": _report_parser(),
        "sanitized": {
            name: [
                sanitize_dirname(c, name, False),
                sanitize_dirname(c, name, True),
                sanitize_dirname(c, name, True, sanitize_diacritics=True),
                sanitize_filename(c, name, False),
                sanitize_filename(c, name, True),
                sanitize_filename(c, name, True, sanitize_diacritics=True),
            ]
            for name in SANITIZED_NAMES
        },
        "steps": reports,
    }


def _without_new_ids_and_times(ids: list[str], step: dict[str, Any]) -> Any:
    """Replace the IDs that the scenario generated, and the times at which it ran."""
    text = json.dumps(step)
    text = UUID_REGEX.sub(lambda m: m[0] if m[0] in ids else "<new id>", text)
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d", "<time>", text)
    text = re.sub(r"(source|datafile)_mtime=(\\*')[0-9.]+\\*'", r"\1_mtime=\2<time>\2", text)
    text = re.sub(r"metahash=(\\*')[0-9a-f]{64}\\*'", r"metahash=\1<hash>\1", text)
    step = json.loads(text)
    for name, rows in step["library"]["tables"].items():
        for row in rows:
            # The metahash of a release is of its tracks, and that of a track is of its release.
            row.pop("metahash", None)
        # The rows were sorted by the IDs and the times that they had.
        step["library"]["tables"][name] = sorted(rows, key=lambda row: json.dumps(row, sort_keys=True))
    return step


@pytest.fixture(scope="session")
def scenarios(tmp_path_factory: pytest.TempPathFactory, worker_id: str) -> dict[str, Any]:
    # The test processes of a parallel run share one set of reports, which the first of them to get
    # here makes.
    root = tmp_path_factory.getbasetemp()
    if worker_id != "master":
        root = root.parent
    root /= "mutations-differential"
    root.mkdir(exist_ok=True)
    with (root / "lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (root / "reports.json").exists():
            _make_scenarios(root)
    with (root / "reports.json").open() as fp:
        reports: dict[str, Any] = json.load(fp)
    return reports


def _make_scenarios(root: Path) -> None:
    from conftest import _make_config

    # Another test process may have failed partway through.
    for directory in ["corpus", "home", "config"]:
        shutil.rmtree(root / directory, ignore_errors=True)
    (root / "config").mkdir()
    c = _config(_make_config(root / "config"))
    _make_corpus(c, root / "corpus")
    _add_cover_art_cases(root / "corpus")
    # Give the releases and the tracks of the corpus their IDs.
    c = dataclasses.replace(c, music_source_dir=root / "corpus")
    update_cache(c)

    reports = {}
    for implementation in IMPLEMENTATIONS:
        shutil.rmtree(root / "home", ignore_errors=True)
        (root / "home").mkdir()
        result = subprocess.run(
            [sys.executable, __file__, str(root / "home"), str(root / "corpus")],
            env={**os.environ, "MUSIC_IMPL": implementation},
            cwd=Path(__file__).parents[2],
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        output = json.loads(result.stdout)
        assert output["implementation"] == implementation
        reports[implementation] = output["report"]
    with (root / "reports.json.tmp").open("w") as fp:
        json.dump(reports, fp)
    (root / "reports.json.tmp").rename(root / "reports.json")


@pytest.mark.parametrize("section", ["matchers", "actions", "rules", "invalid rules", "patterns"])
def test_implementations_agree_on_parser(scenarios: dict[str, Any], section: str) -> None:
    assert scenarios["rust"]["parser"][section] == scenarios["python"]["parser"][section]


def test_implementations_agree_on_sanitized_names(scenarios: dict[str, Any]) -> None:
    assert scenarios["rust"]["sanitized"] == scenarios["python"]["sanitized"]


@pytest.mark.parametrize("step", ["start", *[name for name, _ in STEPS]])
def test_implementations_agree_on_step(scenarios: dict[str, Any], step: str) -> None:
    """Each step returns or raises the same, and leaves the same tags, cache, and files behind."""
    assert scenarios["rust"]["ids"] == scenarios["python"]["ids"]
    rust = _without_new_ids_and_times(scenarios["rust"]["ids"], scenarios["rust"]["steps"][step])
    python = _without_new_ids_and_times(scenarios["python"]["ids"], scenarios["python"]["steps"][step])
    assert rust["outcome"] == python["outcome"] if step != "start" else True
    for section in ["tags", "tables", "mtimes_are_current", "reads", "files", "hashes"]:
        assert rust["library"][section] == python["library"][section], section


def test_scenario_invariants(scenarios: dict[str, Any]) -> None:
    """What must hold of the reports, whichever implementation made them."""
    for implementation in IMPLEMENTATIONS:
        report = scenarios[implementation]
        steps = report["steps"]
        # The parser cases are not all errors, and neither are the steps.
        parsed = [raw for raw, outcome in report["parser"]["matchers"].items() if "returned" in outcome]
        assert len(parsed) >= 25
        assert len(report["parser"]["matchers"]) - len(parsed) >= 20
        assert all(report["parser"]["matchers"][raw]["returned"]["roundtrips"] for raw in parsed)
        assert sum("returned" in steps[name]["outcome"] for name, _ in STEPS) > 60
        # The cache is in step with the files once the scenario is over.
        assert all(steps["update the whole cache"]["library"]["mtimes_are_current"].values())
        # A dry run and a declined rule write nothing.
        for name in ["rule: dry run", "rule: declined", "rule: no matches", "rule: no changes"]:
            before = steps[STEPS[[n for n, _ in STEPS].index(name) - 1][0]]["library"]
            assert steps[name]["library"] == before, name
        assert steps["rule: declined"]["outcome"]["returned"]["confirmed"] > 0
        # The first reflush finds nothing to flush: the rules engine flushes what it writes.
        nothing: dict[str, Any] = {"returned": {"removed": [], "created": [], "written": []}}
        assert steps["reflush"]["outcome"] == nothing
        assert steps["reflush again"]["outcome"] == nothing
        # A reflush of a library that is flushed, renamed, and extracted does not write a byte.
        assert steps["reflush and extract the covers"]["outcome"] != nothing
        assert steps["reflush and rename"]["outcome"] != nothing
        assert steps["reflush everything"]["outcome"] == nothing
        assert steps["reflush everything again"]["outcome"] == nothing
        # The larger image wins, and the tags of the tracks keep no image.
        hashes = steps["reflush everything again"]["library"]["hashes"]
        covers = [h for path, h in hashes.items() if Path(path).stem.lower() in ["cover", "folder"]]
        assert covers.count(hashlib.sha256(COVER.read_bytes()).hexdigest()) >= 2
        assert not any(
            row["has_embedded_art"] for row in steps["reflush everything again"]["library"]["tables"]["tracks"]
        )


if __name__ == "__main__":
    print(  # noqa: T201
        json.dumps({"implementation": IMPLEMENTATION, "report": _run_scenario(Path(sys.argv[1]), Path(sys.argv[2]))})
    )
