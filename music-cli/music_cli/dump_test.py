import json
import shutil
import unicodedata
from pathlib import Path
from typing import Any

import pytest
from music import (
    Artist,
    ArtistMapping,
    AudioTags,
    Config,
    Matcher,
    MusicDate,
    MusicDateRange,
    list_releases,
    update_cache,
)

from conftest import TEST_RELEASE_1
from music_cli.dump import (
    dump_all_artists,
    dump_all_collages,
    dump_all_descriptors,
    dump_all_genres,
    dump_all_labels,
    dump_all_playlists,
    dump_all_releases,
    dump_all_tracks,
    dump_artist,
    dump_collage,
    dump_descriptor,
    dump_genre,
    dump_label,
    dump_playlist,
    dump_release,
    dump_track,
)


@pytest.mark.usefixtures("static_cache")
def test_dump_release(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_release(config, "r1")))


@pytest.mark.usefixtures("static_cache")
def test_dump_releases(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_releases(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_releases_matcher(config: Config, snapshot: Any) -> None:
    matcher = Matcher.parse("releasetitle:2$")
    snapshot.assert_match(json.loads(dump_all_releases(config, matcher)))


@pytest.mark.usefixtures("static_cache")
def test_dump_tracks(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_tracks(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_tracks_with_matcher(config: Config, snapshot: Any) -> None:
    matcher = Matcher.parse("'artist:Techno Man'")
    snapshot.assert_match(json.loads(dump_all_tracks(config, matcher)))


@pytest.mark.usefixtures("static_cache")
def test_dump_track(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_track(config, "t1")))


@pytest.mark.usefixtures("static_cache")
def test_dump_artist(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_artist(config, "Bass Man")))


@pytest.mark.usefixtures("static_cache")
def test_dump_artists(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_artists(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_genre(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_genre(config, "Deep House")))


@pytest.mark.usefixtures("static_cache")
def test_dump_genres(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_genres(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_label(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_label(config, "Silk Music")))


@pytest.mark.usefixtures("static_cache")
def test_dump_labels(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_labels(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_descriptor(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_descriptor(config, "Warm")))


@pytest.mark.usefixtures("static_cache")
def test_dump_descriptors(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_descriptors(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_collage(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_collage(config, "Rose Gold")))


@pytest.mark.usefixtures("static_cache")
def test_dump_collages(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_collages(config)))


@pytest.mark.usefixtures("static_cache")
def test_dump_playlist(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_playlist(config, "Lala Lisa")))


@pytest.mark.usefixtures("static_cache")
def test_dump_playlists(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(json.loads(dump_all_playlists(config)))


def test_dump_by_name_normalizes_unicode(config: Config) -> None:
    """Test that an NFD name finds the entity, whose name is cached in NFC."""
    nfc, nfd = "Hallé", unicodedata.normalize("NFD", "Hallé")
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / "r")
    for f in (config.music_source_dir / "r").glob("*.m4a"):
        af = AudioTags.from_file(f)
        af.releaseartists = ArtistMapping(main=[Artist(nfd)])
        af.genre = [nfd]
        af.label = [nfd]
        af.descriptor = [nfd]
        af.flush(config)
    update_cache(config)

    artist = json.loads(dump_artist(config, nfd))
    assert artist["name"] == nfc
    assert len(artist["roles"]["main"]) == 1
    for dump_fn in [dump_genre, dump_label, dump_descriptor]:
        entity = json.loads(dump_fn(config, nfd))
        assert entity["name"] == nfc
        assert len(entity["releases"]) == 1


def test_dump_compositiondate_range(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)
    assert json.loads(dump_release(config, release.id))["compositiondate"] is None

    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.compositiondate = MusicDateRange(MusicDate(1804), MusicDate(1808))
        af.flush(config)
    update_cache(config)

    assert json.loads(dump_release(config, release.id))["compositiondate"] == "1804-1808"
    tracks = json.loads(dump_all_tracks(config, Matcher.parse("compositiondate:^1804-1808$")))
    assert [(t["release_id"], t["compositiondate"]) for t in tracks] == [(release.id, "1804-1808")] * 2


def test_dump_recordingdate(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)
    assert json.loads(dump_release(config, release.id))["recordingdate"] is None

    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.recordingdate = MusicDateRange(MusicDate(1955), MusicDate(1959))
        af.flush(config)
    update_cache(config)

    assert json.loads(dump_release(config, release.id))["recordingdate"] == "1955-1959"
    tracks = json.loads(dump_all_tracks(config, Matcher.parse("recordingdate:^1955-1959$")))
    assert [(t["release_id"], t["recordingdate"]) for t in tracks] == [(release.id, "1955-1959")] * 2
