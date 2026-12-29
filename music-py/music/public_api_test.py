"""
The compatibility suite of the Python library: that the public API of `music` is the one that
scripts were written against, and that it reaches the Rust library. The behavior of the library is
tested in Rust, beside its modules.
"""

import copy
import dataclasses
import importlib
import inspect
import json
import math
import pickle
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

import music
from conftest import TESTDATA
from music import (
    Artist,
    AudioTags,
    Config,
    InvalidRuleError,
    MusicDate,
    MusicDateRange,
    MusicError,
    MusicExpectedError,
    Release,
    ReleaseDoesNotExistError,
    Rule,
    RuleSyntaxError,
    Track,
    _rust,
    add_release_to_collage,
    add_track_to_playlist,
    create_collage,
    create_playlist,
    execute_metadata_rule,
    get_collage_releases,
    get_playlist_tracks,
    get_release,
    get_track,
    get_tracks_of_release,
    list_collages,
    list_playlists,
    list_releases,
    list_tracks,
    set_release_new,
    update_cache,
)

# The exports that are written in Python: the logging setup of the Python process, and the error
# that formats itself for the terminal. The dataclasses that the functions exchange are also Python.
PYTHON_FUNCTIONS = {"initialize_logging"}
PYTHON_CLASSES = {"RuleSyntaxError"}


def test_public_functions_and_errors_are_served_by_the_rust_library() -> None:
    functions = {n for n in music.__all__ if inspect.isroutine(getattr(music, n))}
    classes = {n for n in music.__all__ if inspect.isclass(getattr(music, n))}
    dataclass_names = {n for n in classes if dataclasses.is_dataclass(getattr(music, n))}
    # The errors, and the value classes that the Rust library defines.
    errors = classes - dataclass_names
    assert len(functions) >= 75
    assert len(errors) > 20

    rust = {n for n in functions | errors if getattr(_rust, n, None) is getattr(music, n)}
    assert (functions | errors) - rust == PYTHON_FUNCTIONS | PYTHON_CLASSES

    # A class of the Rust library is found where it says that it is, which pickling depends on.
    rust_classes = {n: o for n, o in vars(_rust).items() if inspect.isclass(o)}
    assert {
        n for n, o in rust_classes.items() if getattr(importlib.import_module(o.__module__), n, None) is not o
    } == set()


def test_public_api_matches_reference() -> None:
    """The names, the kinds, and the parameters of the exports are those of the reference in `testdata`."""
    script = (
        "import inspect, json, music\n"
        "def kind(o):\n"
        "    return 'class' if inspect.isclass(o) else 'function' if inspect.isroutine(o) else type(o).__name__\n"
        "def params(o):\n"
        "    try:\n"
        "        return [[p.name, p.kind.name, p.default is not p.empty] for p in inspect.signature(o).parameters.values()]\n"
        "    except (TypeError, ValueError):\n"
        "        return None\n"
        "print(json.dumps({n: [kind(getattr(music, n)), inspect.isroutine(getattr(music, n)) and params(getattr(music, n))] for n in sorted(music.__all__)}))\n"
    )
    exports = subprocess.run([sys.executable, "-c", script], check=True, capture_output=True, text=True).stdout
    assert json.loads(exports) == json.loads((TESTDATA / "public-api.json").read_text())


def test_library_round_trip(config: Config, source_dir: Path) -> None:
    """A script's walk through the library: the cache, the tags, a rule, a collage, and a playlist."""
    # The cache hands back the dataclasses of the package.
    releases = list_releases(config)
    assert [type(r) for r in releases] == [Release, Release, Release]
    assert {r.id for r in releases} == {"ilovecarly", "ilovenewjeans", *[r.id for r in releases]}
    carly = get_release(config, "ilovecarly")
    assert carly is not None
    assert carly == next(r for r in releases if r.id == "ilovecarly")
    assert carly.source_path == source_dir / "Test Release 2"
    assert carly.releasetitle == "I Love Carly"
    assert carly.releasedate == MusicDate(1990, 2, 5)
    assert carly.releaseartists.main == [Artist("Carly Rae Jepsen")]
    assert dataclasses.replace(carly, releasetitle="x").releasetitle == "x"
    tracks = get_tracks_of_release(config, carly)
    assert [type(t) for t in tracks] == [Track, Track]
    assert get_track(config, tracks[0].id) == tracks[0]
    assert list_tracks(config, [tracks[0].id]) == [tracks[0]]
    assert get_release(config, "nonexistent") is None

    # The tags read and write the real file.
    tags = AudioTags.from_file(tracks[0].source_path)
    assert tags.releasetitle == "I Love Carly"
    assert tags.release_id == "ilovecarly"
    tags.tracktitle = "Renamed"
    tags.releasedate = MusicDate(2021, 3, 4)
    tags.flush(config)
    assert AudioTags.from_file(tracks[0].source_path).tracktitle == "Renamed"
    assert AudioTags.from_file(tracks[0].source_path).releasedate == MusicDate(2021, 3, 4)

    # A rule rewrites the tags, and the cache follows.
    rule = Rule.parse("releasetitle:Carly", ["replace:Carly Forever"])
    execute_metadata_rule(config, rule, confirm_yes=False)
    carly = get_release(config, "ilovecarly")
    assert carly is not None
    assert carly.releasetitle == "Carly Forever"
    assert {AudioTags.from_file(t.source_path).releasetitle for t in tracks} == {"Carly Forever"}
    # The update of the cache picked up the direct write to the tags.
    update_cache(config)
    assert [t.tracktitle for t in get_tracks_of_release(config, carly)][0] == "Renamed"

    # The datafile of the release is written.
    assert not carly.new
    set_release_new(config, "ilovecarly", True)
    with (carly.source_path / ".rose.ilovecarly.toml").open("rb") as fp:
        assert tomllib.load(fp)["new"] is True

    # Collages and playlists are files of the source directory.
    create_collage(config, "Compat")
    add_release_to_collage(config, "Compat", "ilovecarly")
    assert "Compat" in list_collages(config)
    assert [r.id for r in get_collage_releases(config, "Compat")] == ["ilovecarly"]
    with (source_dir / "!collages" / "Compat.toml").open("rb") as fp:
        assert [r["uuid"] for r in tomllib.load(fp)["releases"]] == ["ilovecarly"]
    create_playlist(config, "Compat")
    add_track_to_playlist(config, "Compat", tracks[1].id)
    assert "Compat" in list_playlists(config)
    assert get_playlist_tracks(config, "Compat") == [get_track(config, tracks[1].id)]


def test_config_parse(isolated_dir: Path) -> None:
    config_path = isolated_dir / "config.toml"
    config_path.write_text(
        f"""
        music_source_dir = "{isolated_dir}/source"
        cache_dir = "{isolated_dir}/cache"
        vfs.mount_dir = "{isolated_dir}/mount"
        max_proc = 3
        [[stored_metadata_rules]]
        matcher = "genre:K-Pop"
        actions = ["replace:Korean Pop"]
        """
    )
    c = Config.parse(config_path_override=config_path)
    assert c.music_source_dir == isolated_dir / "source"
    assert c.cache_database_path == isolated_dir / "cache" / "cache.sqlite3"
    assert c.vfs.mount_dir == isolated_dir / "mount"
    assert c.max_proc == 3
    assert c.stored_metadata_rules == [Rule.parse("genre:K-Pop", ["replace:Korean Pop"])]
    assert dataclasses.is_dataclass(c)

    config_path.write_text("music_source_dir = 3")
    with pytest.raises(MusicExpectedError):
        Config.parse(config_path_override=config_path)


def test_errors_are_python_exceptions(config: Config) -> None:
    assert issubclass(MusicExpectedError, MusicError)
    assert issubclass(MusicError, Exception)
    assert issubclass(ReleaseDoesNotExistError, MusicExpectedError)
    assert issubclass(RuleSyntaxError, InvalidRuleError)
    assert issubclass(InvalidRuleError, MusicExpectedError)
    with pytest.raises(ReleaseDoesNotExistError, match="Release nonexistent does not exist"):
        set_release_new(config, "nonexistent", True)
    with pytest.raises(RuleSyntaxError) as exc:
        Rule.parse("tracknumber^Track-1$", ["delete"])
    assert "Failed to parse matcher" in str(exc.value)


def test_dates() -> None:
    """Scripts pass the years of tags that they read as numbers, and keep dates in sets and pickles."""
    assert MusicDate.parse("2021-04-20") == MusicDate(2021, 4, 20)
    assert MusicDate.parse("2021") == MusicDate(2021)
    assert MusicDate.parse(2021) == MusicDate(2021)
    assert MusicDate.parse(2021.0) == MusicDate(2021)
    assert MusicDate.parse(0) is None
    assert MusicDate.parse(None) is None
    assert MusicDate.parse("") is None
    for invalid in (math.nan, math.inf, -math.inf):
        with pytest.raises((ValueError, OverflowError)):
            MusicDate.parse(invalid)

    date = MusicDate(2021, 4, 20)
    assert (date.year, date.month, date.day) == (2021, 4, 20)
    assert str(date) == "2021-04-20"
    assert str(MusicDate(2021)) == "2021"
    assert {date, MusicDate(2021, 4, 20)} == {date}
    assert pickle.loads(pickle.dumps(date)) == date
    assert copy.deepcopy(date) == date
    match date:
        case MusicDate(year, month, day):
            assert (year, month, day) == (2021, 4, 20)

    range_ = MusicDateRange.parse("1870/1875")
    assert range_ == MusicDateRange(MusicDate(1870), MusicDate(1875))
    assert isinstance(range_, MusicDateRange)
    assert (range_.start, range_.end, range_.year) == (MusicDate(1870), MusicDate(1875), 1870)
    assert str(range_) == "1870-1875"
    assert pickle.loads(pickle.dumps(range_)) == range_
    assert MusicDateRange.parse("2021") == MusicDate(2021)
    assert MusicDateRange.parse(2021) == MusicDate(2021)
