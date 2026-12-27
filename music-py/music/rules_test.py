import dataclasses
import shutil
from pathlib import Path

import pytest

from conftest import TEST_TAGGER
from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.cache import (
    get_release,
    list_releases,
    list_tracks,
    update_cache,
)
from music.collages import add_release_to_collage, create_collage, remove_release_from_collage
from music.common import Artist
from music.config import Config
from music.playlists import add_track_to_playlist, create_playlist
from music.rule_parser import Action, Matcher, Rule, list_matchers
from music.rules import (
    READ_CACHE_FILTER_THRESHOLD,
    FastSearchResult,
    MissingConfirmerError,
    TrackTagNotAllowedError,
    execute_metadata_actions,
    execute_metadata_rule,
    execute_stored_metadata_rules,
    fast_search_for_matching_releases,
    fast_search_for_matching_tracks,
    filter_release_false_positives_using_read_cache,
    filter_track_false_positives_using_read_cache,
    filter_track_noops_using_read_cache,
)


def test_rules_execution_match_substring(config: Config, source_dir: Path) -> None:
    # No match
    rule = Rule.parse("tracktitle:bbb", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"

    # Match
    rule = Rule.parse("tracktitle:rack", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_execution_match_beginnning(config: Config, source_dir: Path) -> None:
    # No match
    rule = Rule.parse("tracktitle:^rack", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"

    # Match
    rule = Rule.parse("tracktitle:^Track", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_execution_match_end(config: Config, source_dir: Path) -> None:
    # No match
    rule = Rule.parse("tracktitle:rack$", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"

    # Match
    rule = Rule.parse("'tracktitle:rack 1$'", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_execution_match_superstrict(config: Config, source_dir: Path) -> None:
    # No match
    rule = Rule.parse("'tracktitle:^Track $'", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"

    # Match
    rule = Rule.parse("'tracktitle:^Track 1$'", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_execution_match_escaped_superstrict(config: Config, source_dir: Path) -> None:
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af.tracktitle = "hi^Test$bye"
    af.flush(config)
    update_cache(config)

    # No match
    rule = Rule.parse("tracktitle:^Test$", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"

    # Match
    rule = Rule.parse(r"tracktitle:\^Test\$", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_execution_match_case_insensitive(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:tRaCk:i", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_rules_fields_match_tracktitle(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "8"


def test_rules_fields_match_releasedate(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("releasedate:1990", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.releasedate == MusicDate(8)


def test_rules_fields_match_releasetype(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("releasetype:album", ["replace:live"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.releasetype == "live"


def test_rules_fields_match_tracknumber(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracknumber:1", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracknumber == "8"


def test_rules_fields_match_tracktotal(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktotal:2", ["tracktitle/replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "8"


def test_rules_fields_match_discnumber(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("discnumber:1", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.discnumber == "8"


def test_rules_fields_match_disctotal(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("disctotal:1", ["tracktitle/replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "8"


def test_rules_fields_media(config: Config, source_dir: Path) -> None:
    # Write the tag with one rule, then match on it with a second rule, which reads from the cache.
    rule = Rule.parse("'releasetitle:Love Blackpink'", ["media/replace:CD"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.media == "CD"

    # An unset tag has no tokens in the full-text index; `^$` must still match it and nothing else.
    rule = Rule.parse("media:^$", ["media/replace:Cassette"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.media == "CD"
    af = AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a")
    assert af.media == "Cassette"

    rule = Rule.parse("media:^CD$", ["media/replace:Vinyl"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.media == "Vinyl"


def test_rules_fields_match_releasetitle(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("'releasetitle:Love Blackpink'", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.releasetitle == "8"


def test_rules_fields_match_genre(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:K-Pop", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["8", "Pop"]


def test_rules_fields_match_label(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("label:Cool", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["8"]


def test_rules_fields_match_releaseartist(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("releaseartist:BLACKPINK", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.releaseartists.main == [Artist("8")]


def test_rules_fields_match_trackartist(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("trackartist:BLACKPINK", ["replace:8"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.trackartists.main == [Artist("8")]


@pytest.mark.usefixtures("source_dir")
def test_rules_fields_match_new(config: Config) -> None:
    rule = Rule.parse("new:false", ["replace:true"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert release.new
    release = get_release(config, "ilovenewjeans")
    assert release
    assert release.new

    rule = Rule.parse("new:true", ["replace:false"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert not release.new
    release = get_release(config, "ilovenewjeans")
    assert release
    assert not release.new

    rule = Rule.parse("releasetitle:Carly", ["new/replace:true"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert release.new
    release = get_release(config, "ilovenewjeans")
    assert release
    assert not release.new


@pytest.mark.usefixtures("source_dir")
def test_rules_fields_match_favorite(config: Config) -> None:
    rule = Rule.parse("favorite:false", ["replace:true"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert release.favorite
    release = get_release(config, "ilovenewjeans")
    assert release
    assert release.favorite

    rule = Rule.parse("favorite:true", ["replace:false"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert not release.favorite
    release = get_release(config, "ilovenewjeans")
    assert release
    assert not release.favorite

    rule = Rule.parse("releasetitle:Carly", ["favorite/replace:true"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    release = get_release(config, "ilovecarly")
    assert release
    assert release.favorite
    release = get_release(config, "ilovenewjeans")
    assert release
    assert not release.favorite


def test_match_backslash(config: Config, source_dir: Path) -> None:
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af.tracktitle = r"X \\ Y"
    af.flush(config)
    update_cache(config)

    rule = Rule.parse(r"'tracktitle: \\ '", [r"sed: \\\\ : // "])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "X / Y"


def test_action_replace_with_delimiter(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:K-Pop", ["replace:Hip-Hop;Rap"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["Hip-Hop", "Rap", "Pop"]


def test_action_replace_with_delimiters_empty_str(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:K-Pop", ["matched:/replace:Hip-Hop;;;;"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["Hip-Hop"]


def test_sed_action(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["sed:ack:ip"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "Trip 1"


def test_sed_no_pattern(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:P", [r"matched:/sed:^(.*)$:i\1"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["iK-Pop", "iPop"]


def test_split_action(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("label:Cool", ["split:Cool"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["A", "Label"]


def test_split_action_no_pattern(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:K-Pop", ["matched:/split:P"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["K-", "op"]


def test_add_action(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("label:Cool", ["add:Even Cooler Label"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["A Cool Label", "Even Cooler Label"]


def test_delete_action(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:^Pop$", ["delete"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["K-Pop"]


def test_delete_action_no_pattern(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:^Pop$", ["matched:/delete"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == []


def test_preserves_unmatched_multitags(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:^Pop$", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["K-Pop", "lalala"]


def test_action_on_different_tag(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("'label:A Cool Label'", ["genre/replace:hi"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["hi"]


def test_action_no_pattern(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("genre:K-Pop", ["matched:/sed:P:B"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.genre == ["K-Bop", "Bop"]


def test_copy_action_single_to_single(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["edition/copy:releasetitle"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.edition == "I Love Blackpink"


def test_copy_action_single_to_multi(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["label/copy:tracktitle"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["Track 1"]


def test_copy_action_multi_to_multi_overwrites(config: Config, source_dir: Path) -> None:
    # The destination list is overwritten wholesale (label was ["A Cool Label"]).
    rule = Rule.parse("tracktitle:Track", ["label/copy:genre"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["K-Pop", "Pop"]


def test_copy_action_into_empty_multi(config: Config, source_dir: Path) -> None:
    # descriptor starts empty; copy must still populate it.
    rule = Rule.parse("tracktitle:Track", ["descriptor/copy:genre"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.descriptor == ["K-Pop", "Pop"]


def test_copy_action_with_sed_single(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["edition/copy:releasetitle:sed:Blackpink:BLACKPINK"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.edition == "I Love BLACKPINK"


def test_copy_action_with_sed_multi(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["descriptor/copy:genre:sed:Pop:Rock"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.descriptor == ["K-Rock", "Rock"]


def test_copy_action_pattern_filters_source(config: Config, source_dir: Path) -> None:
    # Only source values matching the action pattern are copied.
    rule = Rule.parse("tracktitle:Track", ["descriptor:^Pop$/copy:genre"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.descriptor == ["Pop"]


def test_copy_action_from_datafile_source(config: Config, source_dir: Path) -> None:
    # New releases default to new=true; copying reads the datafile value.
    rule = Rule.parse("tracktitle:Track", ["edition/copy:new"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.edition == "true"


def test_chained_action(config: Config, source_dir: Path) -> None:
    rule = Rule.parse(
        "'label:A Cool Label'",
        [
            "replace:Jennie",
            "label:^Jennie$/replace:Jisoo",
            "label:nomatch/replace:Rose",
            "genre/replace:haha",
        ],
    )
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.label == ["Jisoo"]
    assert af.genre == ["haha"]


@pytest.mark.timeout(10)
def test_confirmation_yes(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=True, confirm=lambda _: True)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


def test_confirmation_without_confirmer(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:lalala"])
    with pytest.raises(MissingConfirmerError):
        execute_metadata_rule(config, rule, confirm_yes=True)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"


@pytest.mark.timeout(10)
def test_confirmation_no(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=True, confirm=lambda _: False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"


def test_dry_run(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:lalala"])
    execute_metadata_rule(config, rule, dry_run=True, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle != "lalala"


def test_run_stored_rules(config: Config, source_dir: Path) -> None:
    config = dataclasses.replace(
        config,
        stored_metadata_rules=[Rule.parse("tracktitle:Track", ["replace:lalala"])],
    )

    execute_stored_metadata_rules(config)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "lalala"


@pytest.mark.usefixtures("seeded_cache")
def test_fast_search_for_matching_releases(config: Config) -> None:
    results = fast_search_for_matching_releases(config, Matcher.parse("'releaseartist:Techno Man'"))
    assert results == [FastSearchResult(id="r1", path=config.music_source_dir / "r1")]


@pytest.mark.usefixtures("seeded_cache")
def test_fast_search_for_matching_releases_invalid_tag(config: Config) -> None:
    with pytest.raises(TrackTagNotAllowedError):
        fast_search_for_matching_releases(config, Matcher.parse("tracktitle:x"))
    with pytest.raises(TrackTagNotAllowedError):
        fast_search_for_matching_releases(config, Matcher.parse("trackartist:x"))
    # But allow artist tag:
    fast_search_for_matching_releases(config, Matcher.parse("artist:x"))


@pytest.mark.usefixtures("seeded_cache")
def test_filter_release_false_positives_with_read_cache(config: Config) -> None:
    matcher = Matcher.parse("releaseartist:^Man")
    fsresults = fast_search_for_matching_releases(config, matcher)
    assert len(fsresults) == 2
    cacheresults = list_releases(config, [r.id for r in fsresults])
    assert len(cacheresults) == 2
    filteredresults = filter_release_false_positives_using_read_cache(config, matcher, cacheresults)
    assert not filteredresults


@pytest.mark.usefixtures("seeded_cache")
def test_filter_track_false_positives_with_read_cache(config: Config) -> None:
    matcher = Matcher.parse("trackartist:^Man")
    fsresults = fast_search_for_matching_tracks(config, matcher)
    assert len(fsresults) == 3
    tracks = list_tracks(config, [r.id for r in fsresults])
    assert len(tracks) == 3
    filteredresults = filter_track_false_positives_using_read_cache(config, matcher, tracks)
    assert not filteredresults


def test_ignore_values(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:rack", ["replace:lalala"], ["'tracktitle:^Track 1$'"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.tracktitle == "Track 1"


def test_rules_execution_boolean_expression(config: Config, source_dir: Path) -> None:
    def titles() -> list[str | None]:
        paths = [("Test Release 1", "01.m4a"), ("Test Release 1", "02.m4a"), ("Test Release 2", "01.m4a")]
        return [AudioTags.from_file(source_dir / r / t).tracktitle for r, t in paths]

    def run(matcher: str, value: str, ignore: list[str] | None = None) -> list[str | None]:
        rule = Rule.parse(matcher, [f"tracktitle/replace:{value}"], ignore)
        execute_metadata_rule(config, rule, confirm_yes=False)
        return titles()

    assert titles() == ["Track 1", "Track 2", "Track 1"]
    # Both sides of an `and` must match. A release tag and a track tag can be combined.
    assert run("'tracktitle:^Track 1$' and releaseartist:BLACKPINK", "a") == ["a", "Track 2", "Track 1"]
    assert run("tracktitle:^a$ and releaseartist:lalala", "x") == ["a", "Track 2", "Track 1"]
    # Either side of an `or` may match.
    assert run("tracktitle:^a$ or 'tracktitle:^Track 2$'", "b") == ["b", "b", "Track 1"]
    # A `not` matches the tracks that its matcher does not match, which the fast search cannot find
    # by searching for the matcher.
    assert run("not releaseartist:BLACKPINK and tracktitle:Track", "c") == ["b", "b", "c"]
    assert run("not (tracktitle:^b$ or tracktitle:^c$)", "x") == ["b", "b", "c"]
    assert run("not not tracktitle:^c$", "d") == ["b", "b", "d"]
    assert run("tracktitle:b and not tracknumber:^1$", "e") == ["b", "e", "d"]
    # `and` binds tighter than `or`, unless parentheses say otherwise.
    assert run("tracktitle:^d$ or tracktitle:^b$ and tracktitle:^e$", "f") == ["b", "e", "f"]
    assert run("(tracktitle:^f$ or tracktitle:^b$) and tracknumber:^1$ and releaseartist:BLACK", "g") == ["g", "e", "f"]
    # Quoted operators and parentheses are part of the pattern.
    assert run("tracktitle:^g$", "not (and) or") == ["not (and) or", "e", "f"]
    assert run("'tracktitle:not (and) or' or tracktitle:lalala", "h") == ["h", "e", "f"]
    # Ignore matchers are expressions too.
    assert run("tracktitle:^", "i", ["tracktitle:^h$ or tracktitle:^e$"]) == ["h", "e", "i"]
    assert run("tracktitle:^", "j", ["not tracktitle:^h$"]) == ["j", "e", "i"]


def test_rules_execution_boolean_expression_with_collections(config: Config, source_dir: Path) -> None:
    def titles() -> list[str | None]:
        paths = [("Test Release 1", "01.m4a"), ("Test Release 1", "02.m4a"), ("Test Release 2", "01.m4a")]
        return [AudioTags.from_file(source_dir / r / t).tracktitle for r, t in paths]

    create_collage(config, "Road Trip")
    create_playlist(config, "Gym")
    track1 = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert track1.id is not None
    assert track1.release_id is not None
    add_release_to_collage(config, "Road Trip", track1.release_id)
    add_track_to_playlist(config, "Gym", track1.id)

    rule = Rule.parse("collage:Road and not playlist:Gym", ["tracktitle/replace:a"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    assert titles() == ["Track 1", "a", "Track 1"]
    rule = Rule.parse("not collage:Road or playlist:Gym", ["tracktitle/replace:b"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    assert titles() == ["b", "a", "b"]


def test_artist_matcher_on_trackartist_only(config: Config, source_dir: Path) -> None:
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af.trackartists.main = [Artist("BIGBANG & 2NE1")]
    af.releaseartists.main = [Artist("BIGBANG"), Artist("2NE1")]
    af.flush(config)
    update_cache(config)
    rule = Rule.parse("'artist: & '", ["split: & "])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert af.trackartists.main == [Artist("BIGBANG"), Artist("2NE1")]


def test_release_action_is_written_to_all_tracks_of_release(config: Config, source_dir: Path) -> None:
    # Only the second track matches, but genre is a release tag, so the whole release is updated.
    rule = Rule.parse("'tracktitle:^Track 2$'", ["genre/replace:lalala", "tracktitle/replace:hahaha"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    af1 = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af2 = AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a")
    assert af1.genre == ["lalala"]
    assert af2.genre == ["lalala"]
    # While the track tag action only applies to the matched track.
    assert af1.tracktitle == "Track 1"
    assert af2.tracktitle == "hahaha"
    assert af1.release_id is not None
    release = get_release(config, af1.release_id)
    assert release is not None
    assert release.genres == ["lalala"]


def test_release_action_on_single_track_is_written_to_all_tracks_of_release(config: Config, source_dir: Path) -> None:
    af2 = AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a")
    execute_metadata_actions(config, [Action.parse("releasetitle/replace:lalala")], [af2])
    for f in ["01.m4a", "02.m4a"]:
        assert AudioTags.from_file(source_dir / "Test Release 1" / f).releasetitle == "lalala"
    assert af2.release_id is not None
    release = get_release(config, af2.release_id)
    assert release is not None
    assert release.releasetitle == "lalala"


def test_release_tags_are_read_from_first_track(config: Config, source_dir: Path) -> None:
    # Make the second track disagree with the release on a release tag, behind the cache's back.
    af2 = AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a")
    af2.label = ["Stray Label"]
    af2.flush(config)

    # A release tag action that does not change the release leaves the stray value alone.
    rule = Rule.parse("'releasetitle:^I Love Blackpink$'", ["label/add:A Cool Label"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    assert AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a").label == ["Stray Label"]

    # The release matches on its own value with all of its tracks, and a changed release tag is
    # computed from the release's value and written to every track.
    rule = Rule.parse("'label:^A Cool Label$'", ["label/add:Another Label", "tracktitle/replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(source_dir / "Test Release 1" / f)
        assert af.label == ["A Cool Label", "Another Label"]
        assert af.tracktitle == "lalala"


def test_copy_track_tag_to_release_tag_reads_first_matched_track(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("'tracktitle:^Track 2$'", ["releasetitle/copy:tracktitle"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    for f in ["01.m4a", "02.m4a"]:
        assert AudioTags.from_file(source_dir / "Test Release 1" / f).releasetitle == "Track 2"


def test_copy_release_tag_to_track_tag(config: Config, source_dir: Path) -> None:
    # Actions run in order, so the copy reads the release title set by the first action.
    rule = Rule.parse("tracknumber:^2$", ["releasetitle/replace:lalala", "tracktitle/copy:releasetitle"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").tracktitle == "Track 1"
    assert AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a").tracktitle == "lalala"


@pytest.mark.usefixtures("source_dir")
def test_release_changes_are_displayed_once_per_release(config: Config, caplog: pytest.LogCaptureFixture) -> None:
    rule = Rule.parse("'releasetitle:^I Love Blackpink$'", ["genre/add:lalala", "new/replace:false"])
    displayed: list[tuple[str, list[str]]] = []
    execute_metadata_rule(
        config,
        rule,
        dry_run=True,
        confirm_yes=False,
        preview=lambda c, plan: displayed.extend((path, [name for name, _, _ in ch]) for path, ch in plan.describe(c)),
    )
    assert displayed == [("Test Release 1", ["genre", "new"])]
    assert "2 tracks would have been modified" in caplog.text


def test_ignore_values_on_another_tag(config: Config, source_dir: Path) -> None:
    rule = Rule.parse("tracktitle:rack", ["replace:lalala"], ["'releasetitle:^I Love Blackpink$'"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").tracktitle == "Track 1"
    assert AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a").tracktitle == "lalala"


def test_copy_to_release_and_track_tags_reads_source_once(config: Config, source_dir: Path) -> None:
    # The source is also one of the destinations. The track artist must be copied from the release
    # artist as it was before the action, not from the release artist that the action just wrote.
    rule = Rule.parse("artist:^BLACKPINK$", ["copy:releaseartist[main]:sed:BLACKPINK:BLACKPINK2"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(source_dir / "Test Release 1" / f)
        assert af.releaseartists.main == [Artist("BLACKPINK2")]
        assert af.trackartists.main == [Artist("BLACKPINK2")]


def test_disctotal_matches_on_cached_count(config: Config, source_dir: Path) -> None:
    # The first track has a stale embedded disctotal, but the release has two discs.
    af1 = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af1.disctotal = 1
    af1.flush(config)
    af2 = AudioTags.from_file(source_dir / "Test Release 1" / "02.m4a")
    af2.discnumber = "2"
    af2.flush(config)
    update_cache(config)

    rule = Rule.parse("disctotal:^2$", ["tracktitle/replace:lalala"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    for f in ["01.m4a", "02.m4a"]:
        assert AudioTags.from_file(source_dir / "Test Release 1" / f).tracktitle == "lalala"
    assert AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a").tracktitle == "Track 1"


def _noop_filter(config: Config, source_dir: Path, matcher: str, actions: list[str]) -> list[str]:
    rule = Rule.parse(matcher, actions)
    tracks = filter_track_noops_using_read_cache(rule.actions, list_tracks(config))
    return [str(t.source_path.relative_to(source_dir)) for t in tracks]


def test_filter_track_noops_with_read_cache(config: Config, source_dir: Path) -> None:
    all_tracks = [f"Test Release {r}/0{t}.m4a" for r in [1, 2, 3] for t in [1, 2]]
    r1 = ["Test Release 1/01.m4a", "Test Release 1/02.m4a"]
    r2 = ["Test Release 2/01.m4a", "Test Release 2/02.m4a"]
    r3 = ["Test Release 3/01.m4a", "Test Release 3/02.m4a"]

    # Single-value tags.
    assert _noop_filter(config, source_dir, "label:Cool", ["tracktitle/replace:Track 1"]) == [
        "Test Release 1/02.m4a",
        "Test Release 2/02.m4a",
        "Test Release 3/02.m4a",
    ]
    assert _noop_filter(config, source_dir, "label:Cool", ["releasetitle:Carly/sed:Carly:Carly"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["releasetitle:Carly/sed:Carly:Rae"]) == r2
    assert _noop_filter(config, source_dir, "label:Cool", ["releasedate/replace:1990-02-05"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["releasedate/replace:1990"]) == all_tracks
    assert _noop_filter(config, source_dir, "label:Cool", ["releasetype/replace:album"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["edition/delete"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["media/delete"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["media/replace:CD"]) == all_tracks
    # Multi-value tags.
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^Dream Pop$/delete"]) == r2
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^R&B$/replace:Rhythm;Blues"]) == r3
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^Shoegaze$/replace:Dream Pop"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["trackartist[main]/add:BLACKPINK"]) == [*r2, *r3]
    assert _noop_filter(config, source_dir, "label:Cool", ["trackartist/split: & "]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["trackartist:^BLACKPINK$/replace:BP"]) == r1
    # Datafile tags.
    assert _noop_filter(config, source_dir, "label:Cool", ["new/replace:false"]) == r1
    assert _noop_filter(config, source_dir, "label:Cool", ["rating/delete"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["rating/replace:5"]) == all_tracks
    # Copy actions.
    assert _noop_filter(config, source_dir, "label:Cool", ["tracktitle/copy:tracktitle"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["trackartist[main]/copy:trackartist[main]"]) == []
    assert _noop_filter(config, source_dir, "label:Cool", ["descriptor/copy:genre"]) == all_tracks
    # If any action in a chain changes a tag, the track is kept.
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^Dream Pop$/delete", "new/replace:false"]) == [
        *r1,
        *r2,
    ]


def test_filter_track_noops_with_read_cache_keeps_undeterminable(config: Config, source_dir: Path) -> None:
    all_tracks = [f"Test Release {r}/0{t}.m4a" for r in [1, 2, 3] for t in [1, 2]]
    # The cache normalizes track and disc numbers, so they cannot be compared against the tags.
    assert _noop_filter(config, source_dir, "label:Cool", ["discnumber/replace:1"]) == all_tracks
    assert _noop_filter(config, source_dir, "label:Cool", ["tracktitle/copy:tracknumber"]) == all_tracks
    # Invalid values are kept so that the executor raises on them.
    assert _noop_filter(config, source_dir, "label:Cool", ["new/replace:lalala"]) == all_tracks
    assert _noop_filter(config, source_dir, "label:Cool", ["rating/replace:lalala"]) == all_tracks
    # The tracks of a release share its datafile, so a copy into it depends on every track.
    assert _noop_filter(config, source_dir, "label:Cool", ["new/copy:new"]) == all_tracks
    # A missing title is cached as a default value.
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af.tracktitle = None
    af.flush(config)
    update_cache(config)
    assert _noop_filter(config, source_dir, "label:Cool", ["tracktitle/replace:Unknown Title"]) == all_tracks
    # A release tag copied from a track tag reads the first matched track of the release, so the
    # track whose title already equals the edition is kept.
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(source_dir / "Test Release 1" / f)
        af.edition = "Track 2"
        af.flush(config)
    update_cache(config)
    assert _noop_filter(config, source_dir, "label:Cool", ["edition/copy:tracktitle"]) == all_tracks


def test_filter_track_noops_keeps_tags_deduplicated_by_cache(config: Config, source_dir: Path) -> None:
    all_tracks = [f"Test Release {r}/0{t}.m4a" for r in [1, 2, 3] for t in [1, 2]]
    r2 = ["Test Release 2/01.m4a", "Test Release 2/02.m4a"]
    # The cache drops duplicate values, so it cannot prove that an action which rewrites one of
    # these tags leaves the on-disk values unchanged.
    assert _noop_filter(config, source_dir, "label:Cool", ["genre/add:K-Pop"]) == all_tracks
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^Dream Pop$/replace:Dream Pop"]) == r2
    assert _noop_filter(config, source_dir, "label:Cool", ["label/copy:label"]) == all_tracks
    # An action whose pattern matches none of the values returns them untouched, duplicates included.
    assert _noop_filter(config, source_dir, "label:Cool", ["genre:^Shoegaze$/replace:K-Pop"]) == []


def test_filter_track_noops_ignores_artist_aliases(config: Config, source_dir: Path) -> None:
    config = dataclasses.replace(
        config,
        artist_aliases_map={"BLACKPINK": ["JISOO"]},
        artist_aliases_parents_map={"JISOO": ["BLACKPINK"]},
    )
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    af.trackartists.main = [Artist("JISOO")]
    af.flush(config)
    update_cache(config)
    # BLACKPINK is only present as an alias of JISOO on this track, so adding it is a change.
    assert "Test Release 1/01.m4a" in _noop_filter(
        config, source_dir, "label:Cool", ["trackartist[main]/add:BLACKPINK"]
    )
    assert "Test Release 1/02.m4a" not in _noop_filter(
        config, source_dir, "label:Cool", ["trackartist[main]/add:BLACKPINK"]
    )


def test_rules_execution_on_broad_match_writes_only_changes(config: Config, source_dir: Path) -> None:
    # Above READ_CACHE_FILTER_THRESHOLD matched tracks, the rule engine filters the matches with the
    # read cache before reading tags. Build a library large enough to take that path.
    big_release = source_dir / "Big Release"
    big_release.mkdir()
    for i in range(READ_CACHE_FILTER_THRESHOLD):
        shutil.copyfile(TEST_TAGGER / "track5.opus.ogg", big_release / f"{i:03d}.opus")
    # The cache deduplicates genres, so this duplicate is only visible in the tags.
    duplicated = source_dir / "Test Release 1" / "01.m4a"
    af = AudioTags.from_file(duplicated)
    af.genre = ["K-Pop", "K-Pop", "Pop"]
    af.flush(config)
    update_cache(config)
    big_tags = AudioTags.from_file(big_release / "000.opus")

    # Only Test Release 2 has the genre: it is rewritten, and every other track is left alone.
    execute_metadata_rule(config, Rule.parse("label:Cool", ["genre:^Dream Pop$/replace:Shoegaze"]), confirm_yes=False)
    assert AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a").genre == ["Pop", "Shoegaze"]
    assert AudioTags.from_file(source_dir / "Test Release 2" / "02.m4a").genre == ["Pop", "Shoegaze"]
    assert AudioTags.from_file(duplicated).genre == ["K-Pop", "K-Pop", "Pop"]
    assert AudioTags.from_file(big_release / "000.opus") == big_tags

    # The cached genres are unchanged by this action, yet the write still deduplicates the tags.
    execute_metadata_rule(config, Rule.parse("label:Cool", ["genre:^K-Pop$/replace:K-Pop"]), confirm_yes=False)
    assert AudioTags.from_file(duplicated).genre == ["K-Pop", "Pop"]
    assert AudioTags.from_file(big_release / "000.opus") == big_tags


@pytest.mark.usefixtures("seeded_cache")
def test_fast_search_for_matching_releases_empty_value(config: Config) -> None:
    matcher = Matcher.parse("media:^$")
    fsresults = fast_search_for_matching_releases(config, matcher)
    releases = filter_release_false_positives_using_read_cache(
        config, matcher, list_releases(config, [r.id for r in fsresults])
    )
    assert {r.id for r in releases} == {"r1", "r3", "r4"}


def test_collage_and_playlist_matchers(config: Config, source_dir: Path) -> None:
    def genres(release: str, track: str = "01.m4a") -> list[str]:
        return AudioTags.from_file(source_dir / release / track).genre

    def title(track: str) -> str | None:
        return AudioTags.from_file(source_dir / "Test Release 1" / track).tracktitle

    create_collage(config, "Road Trip")
    create_playlist(config, "Gym")
    track1 = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    assert track1.id is not None
    assert track1.release_id is not None
    add_release_to_collage(config, "Road Trip", track1.release_id)
    add_track_to_playlist(config, "Gym", track1.id)

    # A collage matches all tracks of its releases.
    other_genres = genres("Test Release 2")
    execute_metadata_rule(config, Rule.parse("'collage:^Road Trip$'", ["genre/replace:Driving"]))
    assert genres("Test Release 1") == genres("Test Release 1", "02.m4a") == ["Driving"]
    assert genres("Test Release 2") == other_genres
    # A playlist only matches its tracks.
    execute_metadata_rule(config, Rule.parse("playlist:gym:i", ["tracktitle/replace:Lift"]))
    assert (title("01.m4a"), title("02.m4a")) == ("Lift", "Track 2")
    # And both can be ignored.
    execute_metadata_rule(config, Rule.parse("genre:^Driving$", ["tracktitle/replace:x"], ["collage:Road"]))
    assert (title("01.m4a"), title("02.m4a")) == ("Lift", "Track 2")
    execute_metadata_rule(config, Rule.parse("genre:^Driving$", ["tracktitle/replace:x"], ["playlist:Gym"]))
    assert (title("01.m4a"), title("02.m4a")) == ("Lift", "x")

    # Changes to a collage take effect immediately.
    remove_release_from_collage(config, "Road Trip", track1.release_id)
    execute_metadata_rule(config, Rule.parse("'collage:^Road Trip$'", ["genre/replace:Pop"]))
    assert genres("Test Release 1") == ["Driving"]


def _run_and_list_changed_tracks(config: Config, source_dir: Path, matcher: str, value: str) -> list[str]:
    """Run a rule that sets the track number to `value`, and return the tracks that it was set on."""
    execute_metadata_rule(config, Rule.parse(matcher, [f"tracknumber/replace:{value}"]), confirm_yes=False)
    paths = sorted(
        p for r in ["Test Release 1", "Test Release 2", "Test Release 3"] for p in (source_dir / r).glob("*.m4a")
    )
    return [str(p.relative_to(source_dir)) for p in paths if AudioTags.from_file(p).tracknumber == value]


def test_rules_execution_negated_matcher_on_missing_tags(config: Config, source_dir: Path) -> None:
    # Test Release 1 has no genres, and its first track has no title. The cache stores a missing
    # title as `Unknown Title`, but the rule engine matches on the tags, where the title is empty.
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(source_dir / "Test Release 1" / f)
        if f == "01.m4a":
            af.tracktitle = None
        af.genre = []
        af.flush(config)
    update_cache(config)
    assert [t.tracktitle for t in list_tracks(config)][0] == "Unknown Title"

    r1t1, r1t2 = "Test Release 1/01.m4a", "Test Release 1/02.m4a"
    r2t1, r2t2 = "Test Release 2/01.m4a", "Test Release 2/02.m4a"
    r3t1, r3t2 = "Test Release 3/01.m4a", "Test Release 3/02.m4a"
    cases = [
        # A missing title is not matched by a pattern, so it is matched by the negated pattern.
        ("not tracktitle:Track", [r1t1]),
        ("not not tracktitle:Track", [r1t2, r2t1, r2t2, r3t1, r3t2]),
        # The missing title is not `Unknown Title`: that is only how the cache stores it.
        ("'tracktitle:^Unknown Title$'", []),
        ("not 'tracktitle:^Unknown Title$'", [r1t1, r1t2, r2t1, r2t2, r3t1, r3t2]),
        ("not 'tracktitle:^Unknown Title$' and not tracktitle:Track", [r1t1]),
        # A missing title is an empty title.
        ("tracktitle:^$", [r1t1]),
        ("not tracktitle:^$", [r1t2, r2t1, r2t2, r3t1, r3t2]),
        ("not not tracktitle:^$", [r1t1]),
        # A tag with no values has no value that matches a pattern, not even the empty pattern.
        ("not genre:^Pop$", [r1t1, r1t2, r3t1, r3t2]),
        ("not genre:Pop", [r1t1, r1t2]),
        ("genre:^$", []),
        ("not genre:^$", [r1t1, r1t2, r2t1, r2t2, r3t1, r3t2]),
        # De Morgan holds for missing tags too.
        ("not (tracktitle:Track or genre:^K-Pop$)", [r1t1]),
        ("not tracktitle:Track and not genre:^K-Pop$", [r1t1]),
        ("not (tracktitle:Track and genre:Pop)", [r1t1, r1t2]),
        ("not tracktitle:Track or not genre:Pop", [r1t1, r1t2]),
        # A positive matcher next to the negated one does not change what the negated one matches.
        ("not 'tracktitle:^Unknown Title$' and releasetitle:Blackpink", [r1t1, r1t2]),
        ("releasetitle:Carly or not tracktitle:Track", [r1t1, r2t1, r2t2]),
    ]
    for value, (matcher, expected) in enumerate(cases, start=101):
        assert _run_and_list_changed_tracks(config, source_dir, matcher, str(value)) == expected, matcher

    # Above READ_CACHE_FILTER_THRESHOLD matched tracks, the rule engine filters the matches with the
    # read cache before reading tags. A negated matcher matches every track in the fast search, so
    # build a library large enough to take that path: the results are the same, since the cached
    # values of the missing tags are not trusted. The tracks of the big release are excluded by
    # their release title, and none of them are written to.
    big_release = source_dir / "Big Release"
    big_release.mkdir()
    for i in range(READ_CACHE_FILTER_THRESHOLD):
        shutil.copyfile(TEST_TAGGER / "track5.opus.ogg", big_release / f"{i:03d}.opus")
    update_cache(config)
    big_tags = [AudioTags.from_file(big_release / f"{i:03d}.opus") for i in (0, READ_CACHE_FILTER_THRESHOLD - 1)]
    for value, (matcher, expected) in enumerate(cases, start=201):
        # An expression in which every matcher is negated cannot be narrowed by the fast search.
        only_negated = not list_matchers(Matcher.parse(matcher), include_negated=False)
        matcher = f"({matcher}) and not 'releasetitle:^A Cool Album$'"
        if only_negated:
            assert len(fast_search_for_matching_tracks(config, Matcher.parse(matcher))) > READ_CACHE_FILTER_THRESHOLD
        assert _run_and_list_changed_tracks(config, source_dir, matcher, str(value)) == expected, matcher
    assert [
        AudioTags.from_file(big_release / f"{i:03d}.opus") for i in (0, READ_CACHE_FILTER_THRESHOLD - 1)
    ] == big_tags


def test_rules_execution_de_morgan_and_double_negation(config: Config, source_dir: Path) -> None:
    r1t1, r1t2 = "Test Release 1/01.m4a", "Test Release 1/02.m4a"
    r2t1, r2t2 = "Test Release 2/01.m4a", "Test Release 2/02.m4a"
    r3t1, r3t2 = "Test Release 3/01.m4a", "Test Release 3/02.m4a"
    everything = [r1t1, r1t2, r2t1, r2t2, r3t1, r3t2]
    a, b = "'tracktitle:^Track 1$'", "releaseartist:BLACKPINK"
    cases = [
        (f"not ({a} and {b})", [r1t2, r2t1, r2t2, r3t1, r3t2]),
        (f"not {a} or not {b}", [r1t2, r2t1, r2t2, r3t1, r3t2]),
        (f"not ({a} or {b})", [r2t2, r3t2]),
        (f"not {a} and not {b}", [r2t2, r3t2]),
        (f"not (not {a} or not {b})", [r1t1]),
        (f"not (not {a} and not {b})", [r1t1, r1t2, r2t1, r3t1]),
        (f"not ({a} and not {b})", [r1t1, r1t2, r2t2, r3t2]),
        (f"not not {a}", [r1t1, r2t1, r3t1]),
        (f"not not not {a}", [r1t2, r2t2, r3t2]),
        (f"not not ({a} and {b})", [r1t1]),
        (f"not (not not {a} or {b})", [r2t2, r3t2]),
        # A contradiction matches nothing and a tautology matches everything.
        (f"{a} and not {a}", []),
        (f"{a} or not {a}", everything),
        (f"not ({a} or not {a})", []),
    ]
    for value, (matcher, expected) in enumerate(cases, start=101):
        assert _run_and_list_changed_tracks(config, source_dir, matcher, str(value)) == expected, matcher
        update_cache(config)

    # The fast search finds a superset of the matches: a negated matcher cannot be searched for, so
    # it selects every track. A matcher that is negated twice is searched for again.
    def fast_search(matcher: str) -> list[str]:
        results = fast_search_for_matching_tracks(config, Matcher.parse(matcher))
        return sorted(str(r.path.relative_to(source_dir)) for r in results)

    assert fast_search(b) == [r1t1, r1t2]
    assert fast_search(f"not {b}") == everything
    assert fast_search(f"not not {b}") == [r1t1, r1t2]
    assert fast_search(f"not not not {b}") == everything
    assert fast_search(f"not ({b} and releasetitle:Carly)") == everything
    assert fast_search(f"not ({b} or releasetitle:Carly)") == everything
    assert fast_search(f"not (not {b} or not releasetitle:Blackpink)") == [r1t1, r1t2]
    assert fast_search(f"not (not {b} and not releasetitle:Carly)") == [r1t1, r1t2, r2t1, r2t2]
    assert fast_search(f"not {b} and releasetitle:Carly") == [r2t1, r2t2]
    assert fast_search(f"not {b} or releasetitle:Carly") == everything


def test_run_stored_rules_boolean_expression(config: Config, source_dir: Path) -> None:
    config = dataclasses.replace(
        config,
        stored_metadata_rules=[
            Rule.parse(
                "(releaseartist:BLACKPINK or releaseartist:NewJeans)\nand not 'tracktitle:^Track 2$'\n",
                ["tracktitle/replace:first"],
            ),
            # The rules run in order: this one matches the tracks that the first rule left alone.
            Rule.parse(
                "not tracktitle:^first$", ["tracktitle/replace:second"], ["releasetitle:Carly and tracknumber:^1$"]
            ),
        ],
    )
    execute_stored_metadata_rules(config)
    titles = [
        AudioTags.from_file(source_dir / r / t).tracktitle
        for r in ["Test Release 1", "Test Release 2", "Test Release 3"]
        for t in ["01.m4a", "02.m4a"]
    ]
    assert titles == ["first", "second", "Track 1", "second", "first", "second"]


def test_rules_compositiondate_range(config: Config, source_dir: Path) -> None:
    def compositiondates(release: str) -> list[MusicDate | MusicDateRange | None]:
        return [AudioTags.from_file(source_dir / release / f).compositiondate for f in ["01.m4a", "02.m4a"]]

    def run(matcher: str, actions: list[str]) -> None:
        execute_metadata_rule(config, Rule.parse(matcher, actions), confirm_yes=False)

    def matched_releases(matcher: str) -> list[str]:
        results = fast_search_for_matching_releases(config, Matcher.parse(matcher))
        releases = filter_release_false_positives_using_read_cache(
            config, Matcher.parse(matcher), [r for r in list_releases(config) if r.id in {x.id for x in results}]
        )
        return sorted(r.source_path.name for r in releases)

    span = MusicDateRange(MusicDate(1804), MusicDate(1808))

    # A replace action writes a range to every track of the matched release, and to no other release.
    run("releasetitle:Blackpink", ["compositiondate/replace:1804-1808"])
    assert compositiondates("Test Release 1") == [span, span]
    assert compositiondates("Test Release 2") == [None, None]
    release = next(r for r in list_releases(config) if r.source_path.name == "Test Release 1")
    assert release.compositiondate == span

    # A matcher sees the range in its string format, so both years and the whole range match.
    assert matched_releases("compositiondate:1804") == ["Test Release 1"]
    assert matched_releases("compositiondate:1808") == ["Test Release 1"]
    assert matched_releases("compositiondate:^1804") == ["Test Release 1"]
    assert matched_releases("compositiondate:1808$") == ["Test Release 1"]
    assert matched_releases("compositiondate:^1804-1808$") == ["Test Release 1"]
    assert matched_releases("compositiondate:^1808") == []
    assert matched_releases("compositiondate:^1804$") == []
    assert matched_releases("compositiondate:1806") == []

    # Replacing the range with the same range, in any accepted format, is a no-op.
    assert _noop_filter(config, source_dir, "compositiondate:1804", ["compositiondate/replace:1804-1808"]) == []
    assert _noop_filter(config, source_dir, "compositiondate:1804", ["compositiondate/replace:1804/1808"]) == []
    assert _noop_filter(config, source_dir, "compositiondate:1804", ["compositiondate/replace:1804-1809"]) == [
        "Test Release 1/01.m4a",
        "Test Release 1/02.m4a",
    ]

    # A sed action edits the string format of the range.
    run("compositiondate:^1804-1808$", ["compositiondate/sed:1808$:1810"])
    assert compositiondates("Test Release 1") == [MusicDateRange(MusicDate(1804), MusicDate(1810))] * 2
    # Full dates are separated by a slash, which is the action delimiter and so is doubled.
    run("compositiondate:^1804-1810$", ["compositiondate/replace:1804-03-01//1810-12-22"])
    assert compositiondates("Test Release 1") == [MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1810, 12, 22))] * 2
    assert matched_releases("compositiondate:^1804-03-01//1810-12-22$") == ["Test Release 1"]
    # A sed action can collapse the range into a single date.
    run("compositiondate:^1804-03-01", ["compositiondate/sed://.*$:"])
    assert compositiondates("Test Release 1") == [MusicDate(1804, 3, 1)] * 2

    # The other dates do not accept a range.
    run("releasetitle:Blackpink", ["originaldate/replace:1804-1808", "compositiondate/replace:1804-1808"])
    assert compositiondates("Test Release 1") == [span, span]
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").originaldate is None
    run("releasetitle:Blackpink", ["originaldate/replace:1804-03-01//1808", "releasedate/replace:1804-03-01//1808"])
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").originaldate is None
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").releasedate is None

    # A delete action clears the range.
    run("compositiondate:^1804-1808$", ["compositiondate/delete"])
    assert compositiondates("Test Release 1") == [None, None]
    assert matched_releases("compositiondate:1804") == []


def test_rules_recordingdate(config: Config, source_dir: Path) -> None:
    def recordingdates(release: str) -> list[MusicDate | MusicDateRange | None]:
        return [AudioTags.from_file(source_dir / release / f).recordingdate for f in ["01.m4a", "02.m4a"]]

    def run(matcher: str, actions: list[str]) -> None:
        execute_metadata_rule(config, Rule.parse(matcher, actions), confirm_yes=False)

    def matched_releases(matcher: str) -> list[str]:
        results = fast_search_for_matching_releases(config, Matcher.parse(matcher))
        releases = filter_release_false_positives_using_read_cache(
            config, Matcher.parse(matcher), [r for r in list_releases(config) if r.id in {x.id for x in results}]
        )
        return sorted(r.source_path.name for r in releases)

    span = MusicDateRange(MusicDate(1955), MusicDate(1959))

    # A replace action writes a range to every track of the matched release, and to no other release.
    run("releasetitle:Blackpink", ["recordingdate/replace:1955-1959"])
    assert recordingdates("Test Release 1") == [span, span]
    assert recordingdates("Test Release 2") == [None, None]
    release = next(r for r in list_releases(config) if r.source_path.name == "Test Release 1")
    assert release.recordingdate == span

    # A matcher sees the range in its string format, so both years and the whole range match.
    assert matched_releases("recordingdate:1955") == ["Test Release 1"]
    assert matched_releases("recordingdate:1959") == ["Test Release 1"]
    assert matched_releases("recordingdate:^1955") == ["Test Release 1"]
    assert matched_releases("recordingdate:1959$") == ["Test Release 1"]
    assert matched_releases("recordingdate:^1955-1959$") == ["Test Release 1"]
    assert matched_releases("recordingdate:^1959") == []
    assert matched_releases("recordingdate:^1955$") == []
    assert matched_releases("recordingdate:1957") == []

    # Replacing the range with the same range, in any accepted format, is a no-op.
    assert _noop_filter(config, source_dir, "recordingdate:1955", ["recordingdate/replace:1955-1959"]) == []
    assert _noop_filter(config, source_dir, "recordingdate:1955", ["recordingdate/replace:1955/1959"]) == []
    assert _noop_filter(config, source_dir, "recordingdate:1955", ["recordingdate/replace:1955-1960"]) == [
        "Test Release 1/01.m4a",
        "Test Release 1/02.m4a",
    ]

    # A sed action edits the string format of the range.
    run("recordingdate:^1955-1959$", ["recordingdate/sed:1959$:1961"])
    assert recordingdates("Test Release 1") == [MusicDateRange(MusicDate(1955), MusicDate(1961))] * 2
    # Full dates are separated by a slash, which is the action delimiter and so is doubled.
    run("recordingdate:^1955-1961$", ["recordingdate/replace:1955-03-01//1961-12-22"])
    assert recordingdates("Test Release 1") == [MusicDateRange(MusicDate(1955, 3, 1), MusicDate(1961, 12, 22))] * 2
    assert matched_releases("recordingdate:^1955-03-01//1961-12-22$") == ["Test Release 1"]
    # A sed action can collapse the range into a single date.
    run("recordingdate:^1955-03-01", ["recordingdate/sed://.*$:"])
    assert recordingdates("Test Release 1") == [MusicDate(1955, 3, 1)] * 2

    # The recording date and the composition date are matched and modified separately.
    run("releasetitle:Blackpink", ["recordingdate/replace:1955-1959", "compositiondate/replace:1741"])
    assert recordingdates("Test Release 1") == [span, span]
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").compositiondate == MusicDate(1741)
    assert matched_releases("recordingdate:1741") == []
    assert matched_releases("compositiondate:1955") == []
    assert matched_releases("compositiondate:1741 and recordingdate:^1955-1959$") == ["Test Release 1"]

    # A delete action clears the range.
    run("recordingdate:^1955-1959$", ["recordingdate/delete"])
    assert recordingdates("Test Release 1") == [None, None]
    assert matched_releases("recordingdate:1955") == []
    assert AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a").compositiondate == MusicDate(1741)
