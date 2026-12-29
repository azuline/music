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
    MusicDate,
    MusicDateRange,
    list_releases,
    update_cache,
)

from conftest import TEST_RELEASE_1, run_music


def _dump(c: Config, *args: str) -> Any:
    """The JSON that a print command prints."""
    return json.loads(run_music(c, *args).stdout)


@pytest.mark.usefixtures("static_cache")
def test_dump_release(config: Config, snapshot: Any) -> None:
    # The IDs of the seeded cache are not UUIDs, so the `print` command does not take them.
    [entity] = [x for x in _dump(config, "releases", "print-all") if x["id"] == "r1"]
    snapshot.assert_match(entity)


@pytest.mark.usefixtures("static_cache")
def test_dump_releases(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "releases", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_releases_matcher(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "releases", "print-all", "releasetitle:2$"))


@pytest.mark.usefixtures("static_cache")
def test_dump_tracks(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "tracks", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_tracks_with_matcher(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "tracks", "print-all", "'artist:Techno Man'"))


@pytest.mark.usefixtures("static_cache")
def test_dump_track(config: Config, snapshot: Any) -> None:
    # The IDs of the seeded cache are not UUIDs, so the `print` command does not take them.
    [entity] = [x for x in _dump(config, "tracks", "print-all") if x["id"] == "t1"]
    snapshot.assert_match(entity)


@pytest.mark.usefixtures("static_cache")
def test_dump_artist(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "artists", "print", "Bass Man"))


@pytest.mark.usefixtures("static_cache")
def test_dump_artists(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "artists", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_genre(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "genres", "print", "Deep House"))


@pytest.mark.usefixtures("static_cache")
def test_dump_genres(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "genres", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_label(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "labels", "print", "Silk Music"))


@pytest.mark.usefixtures("static_cache")
def test_dump_labels(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "labels", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_descriptor(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "descriptors", "print", "Warm"))


@pytest.mark.usefixtures("static_cache")
def test_dump_descriptors(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "descriptors", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_collage(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "collages", "print", "Rose Gold"))


@pytest.mark.usefixtures("static_cache")
def test_dump_collages(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "collages", "print-all"))


@pytest.mark.usefixtures("static_cache")
def test_dump_playlist(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "playlists", "print", "Lala Lisa"))


@pytest.mark.usefixtures("static_cache")
def test_dump_playlists(config: Config, snapshot: Any) -> None:
    snapshot.assert_match(_dump(config, "playlists", "print-all"))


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

    artist = _dump(config, "artists", "print", nfd)
    assert artist["name"] == nfc
    assert len(artist["roles"]["main"]) == 1
    for kind in ["genres", "labels", "descriptors"]:
        entity = _dump(config, kind, "print", nfd)
        assert entity["name"] == nfc
        assert len(entity["releases"]) == 1


def test_dump_compositiondate_range(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)
    assert _dump(config, "releases", "print", release.id)["compositiondate"] is None

    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.compositiondate = MusicDateRange(MusicDate(1804), MusicDate(1808))
        af.flush(config)
    update_cache(config)

    assert _dump(config, "releases", "print", release.id)["compositiondate"] == "1804-1808"
    tracks = _dump(config, "tracks", "print-all", "compositiondate:^1804-1808$")
    assert [(t["release_id"], t["compositiondate"]) for t in tracks] == [(release.id, "1804-1808")] * 2


def test_dump_recordingdate(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)
    assert _dump(config, "releases", "print", release.id)["recordingdate"] is None

    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.recordingdate = MusicDateRange(MusicDate(1955), MusicDate(1959))
        af.flush(config)
    update_cache(config)

    assert _dump(config, "releases", "print", release.id)["recordingdate"] == "1955-1959"
    tracks = _dump(config, "tracks", "print-all", "recordingdate:^1955-1959$")
    assert [(t["release_id"], t["recordingdate"]) for t in tracks] == [(release.id, "1955-1959")] * 2
