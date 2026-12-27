import dataclasses
from pathlib import Path

import pytest

from music.audiotags import AudioTags
from music.cache import list_tracks
from music.config import Config
from music.rule_parser import Action, Matcher
from music.tracks import find_tracks_matching_rule, run_actions_on_track


def test_run_action_on_track(config: Config, source_dir: Path) -> None:
    action = Action.parse("tracktitle/replace:Bop")
    af = AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a")
    assert af.id is not None
    run_actions_on_track(config, af.id, [action])
    af = AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a")
    assert af.tracktitle == "Bop"


@pytest.mark.usefixtures("seeded_cache")
def test_find_matching_tracks(config: Config) -> None:
    results = find_tracks_matching_rule(config, Matcher.parse("'releasetitle:Release 2'"))
    assert {r.id for r in results} == {"t3"}
    results = find_tracks_matching_rule(config, Matcher.parse("'tracktitle:Track 2'"))
    assert {r.id for r in results} == {"t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("'artist:^Techno Man$'"))
    assert {r.id for r in results} == {"t1", "t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("'artist:Techno Man'"))
    assert {r.id for r in results} == {"t1", "t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("'genre:^Deep House$'"))
    assert {r.id for r in results} == {"t1", "t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("'genre:Deep House'"))
    assert {r.id for r in results} == {"t1", "t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("descriptor:^Wet$"))
    assert {r.id for r in results} == {"t3"}
    results = find_tracks_matching_rule(config, Matcher.parse("descriptor:Wet"))
    assert {r.id for r in results} == {"t3"}
    results = find_tracks_matching_rule(config, Matcher.parse("'label:^Native State$'"))
    assert {r.id for r in results} == {"t3"}
    results = find_tracks_matching_rule(config, Matcher.parse("'label:Native State'"))
    assert {r.id for r in results} == {"t3"}
    results = find_tracks_matching_rule(config, Matcher.parse("'releaseartist:^Techno Man$'"))
    assert {r.id for r in results} == {"t1", "t2"}
    # The search can be limited to some of the tracks.
    for matcher in ["'releaseartist:^Techno Man$'", "'releaseartist:Techno Man'", "edition:^$"]:
        results = find_tracks_matching_rule(config, Matcher.parse(matcher), track_ids=["t2", "t3"])
        assert {r.id for r in results} == {"t2"}
    # Limiting the search does not find more: other matchers do not match aliases.
    aliased = dataclasses.replace(
        config,
        artist_aliases_map={"Abakus": ["Techno Man"]},
        artist_aliases_parents_map={"Techno Man": ["Abakus"]},
    )
    for track_ids in [None, ["t1", "t2"]]:
        assert find_tracks_matching_rule(aliased, Matcher.parse("artist:Abak"), track_ids=track_ids) == []
    # Strict matchers respect case insensitivity, and do not treat an empty needle as no filter.
    results = find_tracks_matching_rule(config, Matcher.parse("'label:^native state$:i'"))
    assert {r.id for r in results} == {"t3"}
    # They also match child genres and aliases, like the case sensitive ones do.
    aliased = dataclasses.replace(
        config,
        artist_aliases_map={"Abakus": ["Techno Man"]},
        label_aliases_map={"Group": ["Native State"]},
    )
    for matcher, ids in [
        ("genre:^electronic$", {"t1", "t2"}),
        ("artist:^abakus$", {"t1", "t2"}),
        ("trackartist:^abakus$", {"t1", "t2"}),
        ("releaseartist:^abakus$", {"t1", "t2"}),
        ("label:^group$", {"t3"}),
    ]:
        assert find_tracks_matching_rule(aliased, Matcher.parse(matcher)) == []
        results = find_tracks_matching_rule(aliased, Matcher.parse(f"{matcher}:i"))
        assert {r.id for r in results} == ids
    results = find_tracks_matching_rule(config, Matcher.parse("genre:^electronic$:i"), track_ids=["t2", "t3"])
    assert {r.id for r in results} == {"t2"}
    results = find_tracks_matching_rule(config, Matcher.parse("'label:^native state$'"))
    assert results == []
    results = find_tracks_matching_rule(config, Matcher.parse("label:^$"))
    assert results == []


@pytest.mark.usefixtures("seeded_cache")
def test_find_matching_tracks_boolean_expression(config: Config) -> None:
    def find(matcher: str, track_ids: list[str] | None = None) -> set[str]:
        return {t.id for t in find_tracks_matching_rule(config, Matcher.parse(matcher), track_ids=track_ids)}

    everything = {t.id for t in list_tracks(config)}
    assert find("'artist:^Techno Man$'") == {"t1", "t2"}
    assert find("descriptor:^Wet$") == {"t3"}

    assert find("'artist:^Techno Man$' and 'tracktitle:Track 2'") == {"t2"}
    assert find("'artist:^Techno Man$' and descriptor:^Wet$") == set()
    assert find("'tracktitle:Track 2' or descriptor:^Wet$") == {"t2", "t3"}
    assert find("not 'artist:^Techno Man$'") == everything - {"t1", "t2"}
    assert find("not ('artist:^Techno Man$' or descriptor:^Wet$)") == everything - {"t1", "t2", "t3"}
    assert find("'artist:^Techno Man$' and not 'tracktitle:Track 2'") == {"t1"}
    assert find("not not descriptor:^Wet$") == {"t3"}
    assert find("not not not descriptor:^Wet$") == everything - {"t3"}
    # De Morgan: negating a group is the same as negating its matchers and swapping the operator.
    assert find("not ('artist:^Techno Man$' and 'tracktitle:Track 2')") == everything - {"t2"}
    assert find("not 'artist:^Techno Man$' or not 'tracktitle:Track 2'") == everything - {"t2"}
    assert find("not 'artist:^Techno Man$' and not descriptor:^Wet$") == everything - {"t1", "t2", "t3"}
    assert find("not (not 'artist:^Techno Man$' or not 'tracktitle:Track 2')") == {"t2"}
    assert find("not (not 'artist:^Techno Man$' and not descriptor:^Wet$)") == {"t1", "t2", "t3"}
    assert find("not ('artist:^Techno Man$' and not 'tracktitle:Track 2')") == everything - {"t1"}
    # A contradiction matches nothing and a tautology matches everything.
    assert find("descriptor:^Wet$ and not descriptor:^Wet$") == set()
    assert find("descriptor:^Wet$ or not descriptor:^Wet$") == everything
    assert find("not tracktitle:lalala") == everything
    assert find("not tracktitle:") == set()
    # `and` binds tighter than `or`, unless parentheses say otherwise.
    assert find("descriptor:Wet or 'artist:Techno Man' and 'tracktitle:Track 2'") == {"t2", "t3"}
    assert find("(descriptor:Wet or 'artist:Techno Man') and 'tracktitle:Track 2'") == {"t2"}
    # The search can be limited to some of the tracks.
    assert find("'artist:^Techno Man$' or descriptor:^Wet$", ["t2", "t3"]) == {"t2", "t3"}
    assert find("not descriptor:^Wet$", ["t2", "t3"]) == {"t2"}
    assert find("not ('artist:^Techno Man$' and 'tracktitle:Track 2')", ["t2", "t3"]) == {"t3"}
    assert find("not ('artist:^Techno Man$' or descriptor:^Wet$)", ["t2", "t3"]) == set()
    assert find("not not descriptor:^Wet$", ["t1", "t2"]) == set()
    assert find("not tracktitle:lalala", []) == set()
    assert find("'artist:^Techno Man$' and not 'tracktitle:Track 2'", ["t2", "t3"]) == set()
    # A matcher matches the same aliases inside of an expression as it does on its own.
    aliased = dataclasses.replace(
        config,
        artist_aliases_map={"Abakus": ["Techno Man"]},
        artist_aliases_parents_map={"Techno Man": ["Abakus"]},
    )
    results = find_tracks_matching_rule(aliased, Matcher.parse("artist:^Abakus$ and not 'tracktitle:Track 2'"))
    assert {t.id for t in results} == {"t1"}
