import dataclasses
import re
import shutil
import tomllib
import unicodedata
from pathlib import Path

import mutagen
import pytest

from conftest import TEST_RELEASE_1, connect
from music.audiotags import AudioTags, MusicDate, MusicDateRange, read_embedded_arts, remove_embedded_arts
from music.audiotags_test import embed_art
from music.cache import (
    Release,
    Track,
    get_release,
    get_tracks_of_release,
    list_artists,
    list_releases,
    update_cache,
    update_cache_for_releases,
)
from music.common import Artist, ArtistMapping
from music.config import Config
from music.releases import (
    MetadataRelease,
    ReleaseDoesNotExistError,
    ReleaseEditFailedError,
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
from music.rule_parser import Action, Matcher, Pattern
from music.rules import TrackTagNotAllowedError
from music.templates import PathTemplate


def test_delete_release(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases")
        release_id = cursor.fetchone()["id"]
    delete_release(config, release_id)
    assert not (config.music_source_dir / TEST_RELEASE_1.name).exists()
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0


def test_toggle_release_new(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases")
        release_id = cursor.fetchone()["id"]
    datafile = config.music_source_dir / TEST_RELEASE_1.name / f".rose.{release_id}.toml"

    # Set not new.
    toggle_release_new(config, release_id)
    with datafile.open("rb") as fp:
        data = tomllib.load(fp)
        assert data["new"] is False
    with connect(config) as conn:
        cursor = conn.execute("SELECT new FROM releases")
        assert not cursor.fetchone()["new"]

    # Set new.
    toggle_release_new(config, release_id)
    with datafile.open("rb") as fp:
        data = tomllib.load(fp)
        assert data["new"] is True
    with connect(config) as conn:
        cursor = conn.execute("SELECT new FROM releases")
        assert cursor.fetchone()["new"]


def test_toggle_release_favorite(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases")
        release_id = cursor.fetchone()["id"]
    datafile = config.music_source_dir / TEST_RELEASE_1.name / f".rose.{release_id}.toml"

    # Default should be False
    with datafile.open("rb") as fp:
        data = tomllib.load(fp)
        assert data["favorite"] is False
    with connect(config) as conn:
        cursor = conn.execute("SELECT favorite FROM releases")
        assert not cursor.fetchone()["favorite"]

    # Set favorite.
    toggle_release_favorite(config, release_id)
    with datafile.open("rb") as fp:
        data = tomllib.load(fp)
        assert data["favorite"] is True
    with connect(config) as conn:
        cursor = conn.execute("SELECT favorite FROM releases")
        assert cursor.fetchone()["favorite"]

    # Set not favorite.
    toggle_release_favorite(config, release_id)
    with datafile.open("rb") as fp:
        data = tomllib.load(fp)
        assert data["favorite"] is False
    with connect(config) as conn:
        cursor = conn.execute("SELECT favorite FROM releases")
        assert not cursor.fetchone()["favorite"]


def test_set_release_cover_art(isolated_dir: Path, config: Config) -> None:
    imagepath = isolated_dir / "folder.jpg"
    with imagepath.open("w") as fp:
        fp.write("lalala")

    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    old_image_1 = release_dir / "folder.png"
    old_image_2 = release_dir / "cover.jpeg"
    old_image_1.touch()
    old_image_2.touch()
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases")
        release_id = cursor.fetchone()["id"]

    set_release_cover_art(config, release_id, imagepath)
    cover_image_path = release_dir / "cover.jpg"
    assert cover_image_path.is_file()
    with cover_image_path.open("r") as fp:
        assert fp.read() == "lalala"
    assert not old_image_1.exists()
    assert not old_image_2.exists()
    # Assert no other files were touched.
    assert len(list(release_dir.iterdir())) == 5

    with connect(config) as conn:
        cursor = conn.execute("SELECT cover_image_path FROM releases")
        assert Path(cursor.fetchone()["cover_image_path"]) == cover_image_path


def test_remove_release_cover_art(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    (release_dir / "folder.png").touch()
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases")
        release_id = cursor.fetchone()["id"]

    delete_release_cover_art(config, release_id)
    assert not (release_dir / "folder.png").exists()
    with connect(config) as conn:
        cursor = conn.execute("SELECT cover_image_path FROM releases")
        assert not cursor.fetchone()["cover_image_path"]


JPEG = b"\xff\xd8\xff\xe0 a jpeg"
PNG = b"\x89PNG\r\n\x1a\n a png"


def _copy_release_without_arts(config: Config, src: Path) -> Path:
    """The test releases come with embedded cover arts: copy a release and remove them."""
    release_dir = config.music_source_dir / src.name
    shutil.copytree(src, release_dir)
    for f in release_dir.glob("*.m4a"):
        remove_embedded_arts(f, read_embedded_arts(f))
    return release_dir


def _release_id(config: Config) -> str:
    with connect(config) as conn:
        return str(conn.execute("SELECT id FROM releases").fetchone()["id"])


def test_reflush_releases_extract_covers(config: Config) -> None:
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    embed_art(release_dir / "01.m4a", PNG)
    embed_art(release_dir / "02.m4a", PNG)
    update_cache(config)
    release_id = _release_id(config)

    # Embedded cover arts are left alone unless extraction is turned on by the config or the argument.
    reflush_releases(config, release_ids=[release_id])
    reflush_releases(dataclasses.replace(config, extract_embedded_cover_arts=True), extract_covers=False)
    assert not (release_dir / "cover.png").exists()
    assert read_embedded_arts(release_dir / "01.m4a") == [PNG]

    reflush_releases(dataclasses.replace(config, extract_embedded_cover_arts=True), release_ids=[release_id])
    assert (release_dir / "cover.png").read_bytes() == PNG
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert read_embedded_arts(release_dir / "02.m4a") == []
    release = get_release(config, release_id)
    assert release is not None
    assert release.cover_image_path == release_dir / "cover.png"
    assert len(get_tracks_of_release(config, release)) == 2

    # A second run is a no-op.
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert (release_dir / "cover.png").read_bytes() == PNG


def test_reflush_releases_extract_covers_does_not_write_through_symlink(
    config: Config, tmp_path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    embed_art(release_dir / "01.m4a", PNG)
    outside = tmp_path / "outside.png"
    (release_dir / "cover.png").symlink_to(outside)
    update_cache(config)

    # A dangling symlink at the cover art's path is neither followed nor replaced.
    reflush_releases(config, extract_covers=True)
    assert "Skipped extracting" in caplog.text
    assert not outside.exists()
    assert (release_dir / "cover.png").is_symlink()
    assert read_embedded_arts(release_dir / "01.m4a") == [PNG]


def test_reflush_releases_extract_covers_external_cover(config: Config, caplog: pytest.LogCaptureFixture) -> None:
    # The cache finds cover arts in the release's subdirectories too, so they count as external covers.
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    (release_dir / "Scans").mkdir()
    (release_dir / "Scans" / "folder.jpg").write_bytes(JPEG + b" that is larger")
    embed_art(release_dir / "01.m4a", PNG)
    embed_art(release_dir / "02.m4a", JPEG)
    embed_art(release_dir / "02.m4a", b"a back cover")
    update_cache(config)
    release_id = _release_id(config)
    files_before = sorted(release_dir.rglob("*"))

    # The external cover is larger than the embedded ones: it is kept and every embedded image is removed.
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert read_embedded_arts(release_dir / "02.m4a") == []
    assert sorted(release_dir.rglob("*")) == files_before
    assert (release_dir / "Scans" / "folder.jpg").read_bytes() == JPEG + b" that is larger"

    # Later runs have nothing to do.
    caplog.clear()
    reflush_releases(config, extract_covers=True)
    assert "Reflushed 0 of 1 releases" in caplog.text

    # An embedded cover of the same size does not replace the external cover.
    (release_dir / "Scans" / "folder.jpg").write_bytes(b"x" * len(PNG))
    embed_art(release_dir / "01.m4a", PNG)
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert sorted(release_dir.rglob("*")) == files_before

    # An embedded cover that is larger than every external cover replaces them.
    (release_dir / "front.png").write_bytes(b"small")
    embed_art(release_dir / "01.m4a", JPEG)
    embed_art(release_dir / "02.m4a", PNG + b" that is larger")
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert read_embedded_arts(release_dir / "02.m4a") == []
    assert not (release_dir / "Scans" / "folder.jpg").exists()
    assert not (release_dir / "front.png").exists()
    assert (release_dir / "cover.png").read_bytes() == PNG + b" that is larger"
    release = get_release(config, release_id)
    assert release is not None
    assert release.cover_image_path == release_dir / "cover.png"

    # The larger embedded cover can replace the cover art file that it is written to.
    embed_art(release_dir / "01.m4a", PNG + b" that is even larger")
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert (release_dir / "cover.png").read_bytes() == PNG + b" that is even larger"


def test_reflush_releases_extract_covers_differing_embedded_covers(config: Config) -> None:
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    embed_art(release_dir / "01.m4a", JPEG)
    embed_art(release_dir / "02.m4a", PNG)
    update_cache(config)

    # The largest embedded cover wins, and the others are removed with it.
    reflush_releases(config, extract_covers=True)
    assert (release_dir / "cover.png").read_bytes() == PNG
    assert not (release_dir / "cover.jpg").exists()
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert read_embedded_arts(release_dir / "02.m4a") == []


def test_reflush_releases_extract_covers_unsupported_image(config: Config, caplog: pytest.LogCaptureFixture) -> None:
    gif = b"GIF89a a gif that is larger than the other images"
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    embed_art(release_dir / "01.m4a", gif)
    update_cache(config)
    files_before = sorted(release_dir.iterdir())
    release_id = _release_id(config)

    # An image that is not a JPEG or a PNG cannot be extracted. It is kept, as the release has no other cover art.
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert "Skipped extracting" in caplog.text
    assert read_embedded_arts(release_dir / "01.m4a") == [gif]
    assert sorted(release_dir.iterdir()) == files_before

    # It never becomes the cover art, whatever its size: it is removed once the release has another cover art.
    embed_art(release_dir / "02.m4a", JPEG)
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert (release_dir / "cover.jpg").read_bytes() == JPEG
    assert read_embedded_arts(release_dir / "01.m4a") == []
    assert read_embedded_arts(release_dir / "02.m4a") == []


def test_reflush_releases_extract_covers_configured_stems_and_exts(
    config: Config, caplog: pytest.LogCaptureFixture
) -> None:
    # Without a cover art stem, no file that we could write would be recognized as a cover art.
    config = dataclasses.replace(config, cover_art_stems=[])
    release_dir = _copy_release_without_arts(config, TEST_RELEASE_1)
    embed_art(release_dir / "01.m4a", JPEG)
    update_cache(config)
    files_before = sorted(release_dir.iterdir())
    release_id = _release_id(config)
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert "Skipped extracting" in caplog.text
    assert read_embedded_arts(release_dir / "01.m4a") == [JPEG]
    assert sorted(release_dir.iterdir()) == files_before

    # The cover art is written with a configured stem and extension.
    config = dataclasses.replace(config, cover_art_stems=["front"], valid_art_exts=["jpeg"])
    update_cache(config)
    reflush_releases(config, release_ids=[release_id], extract_covers=True)
    assert (release_dir / "front.jpeg").read_bytes() == JPEG
    assert read_embedded_arts(release_dir / "01.m4a") == []
    release = get_release(config, release_id)
    assert release is not None
    assert release.cover_image_path == release_dir / "front.jpeg"


def test_edit_release(config: Config, source_dir: Path) -> None:
    release_path = source_dir / TEST_RELEASE_1.name
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases WHERE source_path = ?", (str(release_path),))
        release_id = cursor.fetchone()["id"]
        cursor = conn.execute("SELECT id FROM tracks WHERE release_id = ? ORDER BY tracknumber", (str(release_id),))
        track_ids = [r["id"] for r in cursor]
        assert len(track_ids) == 2

    new_toml = f"""
        title = "I Really Love Blackpink"
        new = false
        favorite = false
        releasetype = "single"
        releasedate = "2222"
        originaldate = "2000"
        compositiondate = "1800"
        recordingdate = ""
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
            {{ name = "JISOO", role = "main" }},
        ]
        catalognumber = "Lalala"
        edition = "Blabla"
        media = "Vinyl"
        labels = [
            "YG Entertainment",
        ]
        genres = [
            "J-Pop",
            "Pop Rap",
        ]
        secondary_genres = [
            "Twerk",
        ]
        descriptors = [
            "Playful",
            "Cryptic",
        ]

        [tracks.{track_ids[0]}]
        discnumber = "1"
        tracknumber = "1"
        title = "I Do Like That"
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
        ]

        [tracks.{track_ids[1]}]
        discnumber = "1"
        tracknumber = "2"
        title = "All Eyes On Me"
        artists = [
            {{ name = "JISOO", role = "main" }},
        ]
    """
    upsert_release_metadata(config, release_id, new_toml)
    release = get_release(config, release_id)
    assert release is not None
    assert release == Release(
        id=release_id,
        source_path=release_path,
        cover_image_path=None,
        added_at=release.added_at,
        datafile_mtime=release.datafile_mtime,
        releasetitle="I Really Love Blackpink",
        releasetype="single",
        releasedate=MusicDate(2222),
        originaldate=MusicDate(2000),
        compositiondate=MusicDate(1800),
        recordingdate=None,
        catalognumber="Lalala",
        media="Vinyl",
        edition="Blabla",
        new=False,
        favorite=False,
        rating=None,
        disctotal=1,
        genres=["J-Pop", "Pop Rap"],
        parent_genres=["Hip Hop", "Pop"],
        secondary_genres=["Twerk"],
        parent_secondary_genres=[
            "Dance",
            "Electronic",
            "Electronic Dance Music",
            "Trap [EDM]",
        ],
        descriptors=["Playful", "Cryptic"],
        labels=["YG Entertainment"],
        releaseartists=ArtistMapping(main=[Artist("BLACKPINK"), Artist("JISOO")]),
        metahash=release.metahash,
    )
    tracks = get_tracks_of_release(config, release)
    assert tracks == [
        Track(
            id=track_ids[0],
            source_path=release_path / "01.m4a",
            source_mtime=tracks[0].source_mtime,
            tracktitle="I Do Like That",
            tracknumber="1",
            tracktotal=2,
            discnumber="1",
            duration_seconds=2,
            trackartists=ArtistMapping(main=[Artist("BLACKPINK")]),
            metahash=tracks[0].metahash,
            release=release,
        ),
        Track(
            id=track_ids[1],
            source_path=release_path / "02.m4a",
            source_mtime=tracks[1].source_mtime,
            tracktitle="All Eyes On Me",
            tracknumber="2",
            tracktotal=2,
            discnumber="1",
            duration_seconds=2,
            trackartists=ArtistMapping(main=[Artist("JISOO")]),
            metahash=tracks[1].metahash,
            release=release,
        ),
    ]


def test_serialize_release_metadata_mismatched_release_tags(config: Config, source_dir: Path) -> None:
    """
    When release tags differ between tracks, the TOML takes them from the same file as the cache,
    so that applying an unrelated edit does not replace the release tags shown in the cache.
    """
    release_path = source_dir / TEST_RELEASE_1.name
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases WHERE source_path = ?", (str(release_path),))
        release_id = cursor.fetchone()["id"]

    # Make the first file in path order the last track in track number order.
    first_file, second_file = sorted(p for p in release_path.iterdir() if p.suffix == ".m4a")
    tags = AudioTags.from_file(first_file)
    tags.releasetitle = "Original"
    tags.tracknumber = "2"
    tags.flush(config)
    # Touch only the second file afterwards, so that an unforced cache update rereads it alone.
    update_cache_for_releases(config, [release_path])
    tags = AudioTags.from_file(second_file)
    tags.releasetitle = "Alternate"
    tags.tracknumber = "1"
    tags.flush(config)

    toml = serialize_release_metadata(config, release_id)
    metadata = MetadataRelease.from_toml(toml)
    release = get_release(config, release_id)
    assert release is not None
    tracks = get_tracks_of_release(config, release)
    assert [t.source_path for t in tracks] == [second_file, first_file]
    assert metadata.title == "Original"
    assert release.releasetitle == "Original"

    # An edit to a track title alone keeps the release title that the cache displayed.
    metadata.tracks[tracks[0].id].title = "New Title"
    upsert_release_metadata(config, release_id, metadata.serialize())
    release = get_release(config, release_id)
    assert release is not None
    assert release.releasetitle == "Original"
    assert AudioTags.from_file(first_file).releasetitle == "Original"
    assert AudioTags.from_file(second_file).releasetitle == "Original"
    assert AudioTags.from_file(second_file).tracktitle == "New Title"


def test_edit_release_modified_during_edit(config: Config, source_dir: Path) -> None:
    release_path = source_dir / TEST_RELEASE_1.name
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases WHERE source_path = ?", (str(release_path),))
        release_id = cursor.fetchone()["id"]

    original = serialize_release_metadata(config, release_id)
    assert 'title = "I Love Blackpink"' in original
    # The release is rated while the edit is in progress. The edit fails instead of undoing it.
    set_release_rating(config, release_id, 5)
    with pytest.raises(ReleaseEditFailedError, match="modified while it was being edited"):
        upsert_release_metadata(
            config,
            release_id,
            original.replace('title = "I Love Blackpink"', 'title = "Edited"'),
            original_toml=original,
        )
    release = get_release(config, release_id)
    assert release is not None
    assert release.rating == 5
    assert release.releasetitle == "I Love Blackpink"

    # Without a concurrent change, the same edit applies.
    original = serialize_release_metadata(config, release_id)
    upsert_release_metadata(
        config,
        release_id,
        original.replace('title = "I Love Blackpink"', 'title = "Edited"'),
        original_toml=original,
    )
    release = get_release(config, release_id)
    assert release is not None
    assert release.rating == 5
    assert release.releasetitle == "Edited"


def test_edit_release_failure_and_resume(config: Config, source_dir: Path) -> None:
    release_path = source_dir / TEST_RELEASE_1.name
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM releases WHERE source_path = ?", (str(release_path),))
        release_id = cursor.fetchone()["id"]
        cursor = conn.execute("SELECT id FROM tracks WHERE release_id = ? ORDER BY tracknumber", (str(release_id),))
        track_ids = [r["id"] for r in cursor]
        assert len(track_ids) == 2

    # The release has a media tag, written by another tagger before the field existed here.
    for f in release_path.glob("*.m4a"):
        af = AudioTags.from_file(f)
        af.media = "CD"
        af.flush(config)
    update_cache(config)

    # Notice the bullshit releasetype.
    bad_toml = f"""
        title = "I Really Love Blackpink"
        new = false
        favorite = false
        releasetype = "bullshit"
        releasedate = "2222"
        originaldate = ""
        compositiondate = ""
        recordingdate = ""
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
            {{ name = "JISOO", role = "main" }},
        ]
        catalognumber = ""
        edition = ""
        labels = [
            "YG Entertainment",
        ]
        genres = [
            "J-Pop",
            "Pop Rap",
        ]
        secondary_genres = []
        descriptors = []

        [tracks.{track_ids[0]}]
        discnumber = "1"
        tracknumber = "1"
        title = "I Do Like That"
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
        ]

        [tracks.{track_ids[1]}]
        discnumber = "1"
        tracknumber = "2"
        title = "All Eyes On Me"
        artists = [
            {{ name = "JISOO", role = "main" }},
        ]
    """
    with pytest.raises(ReleaseEditFailedError) as exc:
        upsert_release_metadata(config, release_id, bad_toml)
    errmsg = str(exc.value)
    match = re.search(r"--resume ([^ ]+)", errmsg)
    assert match is not None
    resume_file = Path(match[1])

    # The corrected TOML omits `media`: resume files from before the field existed must still load,
    # and must leave the release's media tag untouched.
    correct_toml = f"""
        title = "I Really Love Blackpink"
        new = false
        favorite = false
        releasetype = "single"
        releasedate = "2222"
        originaldate = ""
        compositiondate = ""
        recordingdate = ""
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
            {{ name = "JISOO", role = "main" }},
        ]
        catalognumber = ""
        edition = ""
        labels = [
            "YG Entertainment",
        ]
        genres = [
            "J-Pop",
            "Pop Rap",
        ]
        secondary_genres = []
        descriptors = []

        [tracks.{track_ids[0]}]
        discnumber = "1"
        tracknumber = "1"
        title = "I Do Like That"
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
        ]

        [tracks.{track_ids[1]}]
        discnumber = "1"
        tracknumber = "2"
        title = "All Eyes On Me"
        artists = [
            {{ name = "JISOO", role = "main" }},
        ]
    """

    # An edit that lacks one of the release's tracks fails before any tag is written.
    partial_toml = correct_toml[: correct_toml.index(f"[tracks.{track_ids[1]}]")]
    with pytest.raises(ReleaseEditFailedError):
        upsert_release_metadata(config, release_id, partial_toml)
    release = get_release(config, release_id)
    assert release is not None
    assert [t.tracktitle for t in get_tracks_of_release(config, release)] == ["Track 1", "Track 2"]
    assert AudioTags.from_file(release_path / "01.m4a").releasetitle == "I Love Blackpink"

    # Reattempt the first failed edit.
    resume_file.write_text(bad_toml)
    assert serialize_release_metadata(config, release_id, resume_file=resume_file) == bad_toml
    upsert_release_metadata(config, release_id, correct_toml, resume_file=resume_file)

    # Assert the file got deleted.
    assert not resume_file.exists()

    release = get_release(config, release_id)
    assert release is not None
    assert release == Release(
        id=release_id,
        source_path=release_path,
        cover_image_path=None,
        added_at=release.added_at,
        datafile_mtime=release.datafile_mtime,
        releasetitle="I Really Love Blackpink",
        releasetype="single",
        releasedate=MusicDate(2222),
        originaldate=None,
        compositiondate=None,
        recordingdate=None,
        catalognumber=None,
        media="CD",
        edition=None,
        new=False,
        favorite=False,
        rating=None,
        disctotal=1,
        genres=["J-Pop", "Pop Rap"],
        parent_genres=["Hip Hop", "Pop"],
        labels=["YG Entertainment"],
        secondary_genres=[],
        parent_secondary_genres=[],
        descriptors=[],
        releaseartists=ArtistMapping(main=[Artist("BLACKPINK"), Artist("JISOO")]),
        metahash=release.metahash,
    )
    tracks = get_tracks_of_release(config, release)
    assert tracks == [
        Track(
            id=track_ids[0],
            source_path=release_path / "01.m4a",
            source_mtime=tracks[0].source_mtime,
            tracktitle="I Do Like That",
            tracknumber="1",
            tracktotal=2,
            discnumber="1",
            duration_seconds=2,
            trackartists=ArtistMapping(main=[Artist("BLACKPINK")]),
            metahash=tracks[0].metahash,
            release=release,
        ),
        Track(
            id=track_ids[1],
            source_path=release_path / "02.m4a",
            source_mtime=tracks[1].source_mtime,
            tracktitle="All Eyes On Me",
            tracknumber="2",
            tracktotal=2,
            discnumber="1",
            duration_seconds=2,
            trackartists=ArtistMapping(main=[Artist("JISOO")]),
            metahash=tracks[1].metahash,
            release=release,
        ),
    ]


def test_reflush_releases_only_rewrites_noncanonical_tracks(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)
    reflush_releases(config)

    # Tracks that are already in the canonical format are not rewritten.
    mtimes = {f: f.stat().st_mtime_ns for f in release_dir.glob("*.m4a")}
    reflush_releases(config)
    assert {f: f.stat().st_mtime_ns for f in release_dir.glob("*.m4a")} == mtimes

    # A track that another tool wrote in a different format is rewritten, even though the cache has
    # not been updated since. The other track is still left alone.
    m = mutagen.File(release_dir / "01.m4a")  # type: ignore
    m.tags["\xa9ART"] = "BLACKPINK / JISOO"
    m.save()
    reflush_releases(config)
    assert mutagen.File(release_dir / "01.m4a").tags["\xa9ART"] == ["BLACKPINK;JISOO"]  # type: ignore
    assert (release_dir / "02.m4a").stat().st_mtime_ns == mtimes[release_dir / "02.m4a"]


def test_reflush_releases_ignores_empty_and_missing_tags(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)
    reflush_releases(config)

    # Make the tracks look like an older version flushed them: empty tags for the unset fields, and
    # no tag for a field that did not exist yet.
    for f in release_dir.glob("*.m4a"):
        m = mutagen.File(f)  # type: ignore
        m.tags["----:net.sunsetglow.rose:EDITION"] = b""
        m.tags["----:com.apple.iTunes:CATALOGNUMBER"] = b""
        m.tags.pop("----:com.apple.iTunes:MEDIA", None)
        m.save()
    update_cache(config)
    contents = {f: f.read_bytes() for f in release_dir.glob("*.m4a")}
    mtimes = {f: f.stat().st_mtime_ns for f in release_dir.glob("*.m4a")}

    reflush_releases(config)
    assert {f: f.read_bytes() for f in release_dir.glob("*.m4a")} == contents
    assert {f: f.stat().st_mtime_ns for f in release_dir.glob("*.m4a")} == mtimes

    # A track that is rewritten for another reason loses its empty tags.
    m = mutagen.File(release_dir / "01.m4a")  # type: ignore
    m.tags["\xa9ART"] = "BLACKPINK / JISOO"
    m.save()
    reflush_releases(config)
    tags = mutagen.File(release_dir / "01.m4a").tags  # type: ignore
    assert tags["\xa9ART"] == ["BLACKPINK;JISOO"]
    assert "----:net.sunsetglow.rose:EDITION" not in tags
    assert "----:com.apple.iTunes:CATALOGNUMBER" not in tags
    assert "----:com.apple.iTunes:MEDIA" not in tags
    assert (release_dir / "02.m4a").read_bytes() == contents[release_dir / "02.m4a"]


def test_reflush_releases_enforces_max_len(config: Config) -> None:
    """Test that renamed directories and files respect max_filename_bytes."""
    config = dataclasses.replace(config, rename_source_files=True, max_filename_bytes=15)
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / "a")
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / "b")
    shutil.copy(TEST_RELEASE_1 / "01.m4a", config.music_source_dir / "b" / "03.m4a")
    update_cache(config)
    reflush_releases(config)
    assert {p for p in config.music_source_dir.iterdir() if not p.name.startswith("!")} == {
        config.music_source_dir / "BLACKPINK - 199",
        config.music_source_dir / "BLACKPINK - [2]",
    }
    # Nondeterministic: Pick the one with the extra file.
    children_1 = set((config.music_source_dir / "BLACKPINK - 199").iterdir())
    children_2 = set((config.music_source_dir / "BLACKPINK - [2]").iterdir())
    files = children_1 if len(children_1) > len(children_2) else children_2
    release_dir = next(iter(files)).parent
    assert release_dir / "01. Track 1.m4a" in files
    assert release_dir / "01. Tra [2].m4a" in files


def test_reflush_releases_rename_source_files(config: Config) -> None:
    """Test that we properly rename the source directory on reflush."""
    config = dataclasses.replace(config, rename_source_files=True)
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    (config.music_source_dir / TEST_RELEASE_1.name / "cover.jpg").touch()
    update_cache(config)
    reflush_releases(config)

    expected_dir = config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW]"
    assert expected_dir in list(config.music_source_dir.iterdir())

    files_in_dir = list(expected_dir.iterdir())
    assert expected_dir / "01. Track 1.m4a" in files_in_dir
    assert expected_dir / "02. Track 2.m4a" in files_in_dir

    with connect(config) as conn:
        cursor = conn.execute("SELECT source_path, cover_image_path FROM releases")
        row = cursor.fetchone()
        assert Path(row["source_path"]) == expected_dir
        assert Path(row["cover_image_path"]) == expected_dir / "cover.jpg"
        cursor = conn.execute("SELECT source_path FROM tracks")
        assert {Path(r[0]) for r in cursor} == {
            expected_dir / "01. Track 1.m4a",
            expected_dir / "02. Track 2.m4a",
        }


def test_releases_with_differing_unicode_normalization(config: Config) -> None:
    """Test that two releases whose tags differ only in NFC vs. NFD belong to the same artist."""
    nfc, nfd = "Hallé", unicodedata.normalize("NFD", "Hallé")
    for dirname, name in [("nfc", nfc), ("nfd", nfd)]:
        shutil.copytree(TEST_RELEASE_1, config.music_source_dir / dirname)
        for f in (config.music_source_dir / dirname).glob("*.m4a"):
            af = AudioTags.from_file(f)
            af.releaseartists = ArtistMapping(main=[Artist(name)])
            af.trackartists = ArtistMapping(main=[Artist(name)])
            af.flush(config)
    update_cache(config)

    assert list_artists(config) == [nfc]
    # Either encoding finds both releases.
    assert len(find_releases_matching_rule(config, Matcher.parse(f"releaseartist:^{nfc}$"))) == 2
    assert len(find_releases_matching_rule(config, Matcher.parse(f"releaseartist:^{nfd}$"))) == 2


def test_reflush_releases_rename_unnormalized_source_files(config: Config) -> None:
    """Test that a release does not collide with itself where NFC and NFD names are the same file (MacOS)."""
    name = "블랙핑크"
    source_path = config.music_source_dir / unicodedata.normalize("NFD", f"{name} - 1990. {name} [NEW]")
    shutil.copytree(TEST_RELEASE_1, source_path)
    for f in source_path.glob("*.m4a"):
        af = AudioTags.from_file(f)
        af.releasetitle = name
        af.tracktitle = name
        af.releaseartists = ArtistMapping(main=[Artist(name)])
        af.flush(config)
        assert af.tracknumber is not None
        f.rename(f.with_name(unicodedata.normalize("NFD", f"{af.tracknumber.zfill(2)}. {name}.m4a")))
    update_cache(config)
    reflush_releases(config, rename=True)

    [release] = list_releases(config)
    assert unicodedata.normalize("NFC", release.source_path.name) == f"{name} - 1990. {name} [NEW]"
    assert {unicodedata.normalize("NFC", f.name) for f in release.source_path.glob("*.m4a")} == {
        f"01. {name}.m4a",
        f"02. {name}.m4a",
    }


def test_reflush_releases_rename_release_tag_change(config: Config) -> None:
    """A release tag changed in one track's file renames the release's other tracks too."""
    track_template = PathTemplate("{{ tracknumber }}. {{ tracktitle }}{% if media %} [{{ media }}]{% endif %}")
    source = dataclasses.replace(config.path_templates.source, track=track_template)
    config = dataclasses.replace(
        config,
        rename_source_files=True,
        path_templates=dataclasses.replace(config.path_templates, source=source),
    )
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    reflush_releases(config)
    release_dir = config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW]"
    assert {f.name for f in release_dir.glob("*.m4a")} == {"1. Track 1.m4a", "2. Track 2.m4a"}

    af = AudioTags.from_file(release_dir / "1. Track 1.m4a")
    af.media = "Vinyl"
    af.flush(config)
    update_cache(config)
    reflush_releases(config)

    assert {f.name for f in release_dir.glob("*.m4a")} == {"1. Track 1 [Vinyl].m4a", "2. Track 2 [Vinyl].m4a"}
    with connect(config) as conn:
        cursor = conn.execute("SELECT source_path FROM tracks")
        assert {Path(r[0]) for r in cursor} == {
            release_dir / "1. Track 1 [Vinyl].m4a",
            release_dir / "2. Track 2 [Vinyl].m4a",
        }


def test_reflush_releases_rename_ignores_artist_aliases(config: Config) -> None:
    """Test that artist aliases do not leak into the source path templates."""
    config = dataclasses.replace(
        config,
        rename_source_files=True,
        artist_aliases_map={"Alias Group": ["BLACKPINK"]},
        artist_aliases_parents_map={"BLACKPINK": ["Alias Group"]},
        path_templates=dataclasses.replace(
            config.path_templates,
            source=dataclasses.replace(
                config.path_templates.source,
                release=PathTemplate(
                    "{{ releaseartists.main | map(attribute='name') | join(', ') }} - {{ releasetitle }}"
                ),
                track=PathTemplate(
                    "{{ trackartists.main | map(attribute='name') | join(', ') }} - {{ tracktitle }}"
                    " ({{ releaseartists.main | length }})"
                ),
            ),
        ),
    )
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    reflush_releases(config)

    expected_dir = config.music_source_dir / "BLACKPINK - I Love Blackpink"
    assert expected_dir.is_dir()
    assert {p.name for p in expected_dir.iterdir() if p.suffix == ".m4a"} == {
        "BLACKPINK - Track 1 (1).m4a",
        "BLACKPINK - Track 2 (1).m4a",
    }


def test_reflush_releases_rename_source_files_nested_file_directories(config: Config) -> None:
    """Test that we properly rename arbitrarily nested files and clean up the empty dirs."""
    config = dataclasses.replace(config, rename_source_files=True)
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    (config.music_source_dir / TEST_RELEASE_1.name / "lala").mkdir()
    (config.music_source_dir / TEST_RELEASE_1.name / "01.m4a").rename(
        config.music_source_dir / TEST_RELEASE_1.name / "lala" / "1.m4a"
    )
    update_cache(config)
    reflush_releases(config)

    expected_dir = config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW]"
    assert expected_dir in list(config.music_source_dir.iterdir())

    files_in_dir = list(expected_dir.iterdir())
    assert expected_dir / "01. Track 1.m4a" in files_in_dir
    assert expected_dir / "02. Track 2.m4a" in files_in_dir
    assert expected_dir / "lala" not in files_in_dir

    with connect(config) as conn:
        cursor = conn.execute("SELECT source_path FROM releases")
        assert Path(cursor.fetchone()[0]) == expected_dir
        cursor = conn.execute("SELECT source_path FROM tracks")
        assert {Path(r[0]) for r in cursor} == {
            expected_dir / "01. Track 1.m4a",
            expected_dir / "02. Track 2.m4a",
        }


def test_reflush_releases_rename_source_files_collisions(config: Config) -> None:
    """Test that name collisions between releases and between tracks get a numeric suffix."""
    config = dataclasses.replace(config, rename_source_files=True)
    # Three copies of the same directory, and two instances of Track 1.
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    shutil.copyfile(
        config.music_source_dir / TEST_RELEASE_1.name / "01.m4a",
        config.music_source_dir / TEST_RELEASE_1.name / "haha.m4a",
    )
    shutil.copytree(config.music_source_dir / TEST_RELEASE_1.name, config.music_source_dir / "Number 2")
    shutil.copytree(config.music_source_dir / TEST_RELEASE_1.name, config.music_source_dir / "Number 3")
    update_cache(config)
    reflush_releases(config)

    release_dirs = list(config.music_source_dir.iterdir())
    for expected_dir in [
        config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW]",
        config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW] [2]",
        config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW] [3]",
    ]:
        assert expected_dir in release_dirs

        files_in_dir = list(expected_dir.iterdir())
        assert expected_dir / "01. Track 1.m4a" in files_in_dir
        assert expected_dir / "01. Track 1 [2].m4a" in files_in_dir
        assert expected_dir / "02. Track 2.m4a" in files_in_dir

        with connect(config) as conn:
            cursor = conn.execute("SELECT id FROM releases WHERE source_path = ?", (str(expected_dir),))
            release_id = cursor.fetchone()[0]
            assert release_id
            cursor = conn.execute("SELECT source_path FROM tracks WHERE release_id = ?", (release_id,))
            assert {Path(r[0]) for r in cursor} == {
                expected_dir / "01. Track 1.m4a",
                expected_dir / "01. Track 1 [2].m4a",
                expected_dir / "02. Track 2.m4a",
            }


def test_reflush_releases_rewrites_tags(config: Config) -> None:
    """Test that reflush rewrites tags in Music's canonical format and does not rename by default."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)
    release_id = next(r.id for r in list_releases(config))
    # Tag a producer in a role-specific field, as an external tagger would. The cache update reads
    # it but leaves the file's tags alone.
    m = mutagen.File(release_dir / "01.m4a")  # type: ignore
    m.tags["----:com.apple.iTunes:PRODUCER"] = b"Teddy"
    m.save()
    update_cache(config)
    assert "----:com.apple.iTunes:PRODUCER" in mutagen.File(release_dir / "01.m4a").tags  # type: ignore

    reflush_releases(config, release_ids=[release_id])

    # The producer is now encoded in the main artist tag and the role-specific field is gone.
    m = mutagen.File(release_dir / "01.m4a")  # type: ignore
    assert "----:com.apple.iTunes:PRODUCER" not in m.tags
    assert m.tags["\xa9ART"] == ["BLACKPINK produced by Teddy"]
    expected_artists = ArtistMapping(main=[Artist("BLACKPINK")], producer=[Artist("Teddy")])
    assert AudioTags.from_file(release_dir / "01.m4a").trackartists == expected_artists
    # And nothing was renamed.
    assert {f.name for f in release_dir.iterdir() if f.suffix == ".m4a"} == {"01.m4a", "02.m4a"}
    release = get_release(config, release_id)
    assert release is not None
    assert release.source_path == release_dir
    tracks = get_tracks_of_release(config, release)
    assert {t.source_path for t in tracks} == {release_dir / "01.m4a", release_dir / "02.m4a"}
    assert next(t for t in tracks if t.source_path.name == "01.m4a").trackartists == expected_artists


def test_reflush_releases_rename_flag_overrides_config(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    expected_dir = config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW]"

    reflush_releases(dataclasses.replace(config, rename_source_files=True), rename=False)
    assert not expected_dir.exists()

    reflush_releases(config, rename=True)
    assert expected_dir.is_dir()
    assert (expected_dir / "01. Track 1.m4a").is_file()
    # A second reflush is a no-op for the paths.
    reflush_releases(config, rename=True)
    assert (expected_dir / "01. Track 1.m4a").is_file()
    assert not (config.music_source_dir / "BLACKPINK - 1990. I Love Blackpink [NEW] [2]").exists()


def test_reflush_releases_nonexistent_release(config: Config) -> None:
    with pytest.raises(ReleaseDoesNotExistError):
        reflush_releases(config, release_ids=["lalala"])


def test_extract_single_release(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    cover_art_path = config.music_source_dir / TEST_RELEASE_1.name / "cover.jpg"
    cover_art_path.touch()
    update_cache(config)
    # The single of a read-only track is writable: its tags are rewritten.
    (config.music_source_dir / TEST_RELEASE_1.name / "02.m4a").chmod(0o444)
    create_single_release(config, config.music_source_dir / TEST_RELEASE_1.name / "02.m4a")
    # Assert nothing happened to the files we "extracted."
    assert (config.music_source_dir / TEST_RELEASE_1.name / "02.m4a").is_file()
    assert cover_art_path.is_file()
    # Assert that we've successfully written/copied our files.
    source_path = config.music_source_dir / "BLACKPINK - 1990. Track 2"
    assert source_path.is_dir()
    assert (source_path / "01. Track 2.m4a").is_file()
    assert (source_path / "cover.jpg").is_file()
    af = AudioTags.from_file(source_path / "01. Track 2.m4a")
    assert af.releasetitle == "Track 2"
    assert af.tracknumber == "1"
    assert af.discnumber == "1"
    assert af.releasetype == "single"
    assert af.releaseartists == af.trackartists


def test_extract_single_release_with_trailing_space(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    af = AudioTags.from_file(release_dir / "02.m4a")
    af.tracktitle = "Trailing Space "
    af.flush(config)
    update_cache(config)
    create_single_release(config, release_dir / "02.m4a")
    # Assert that we've successfully written/copied our files.
    source_path = config.music_source_dir / "BLACKPINK - 1990. Trailing Space"
    assert source_path.is_dir()
    assert (source_path / "01. Trailing Space.m4a").is_file()


def test_extract_single_release_update_references(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    # Get the track ID of the track we're about to extract.
    track_path = config.music_source_dir / TEST_RELEASE_1.name / "02.m4a"
    af = AudioTags.from_file(track_path)
    old_track_id = af.id
    assert old_track_id is not None
    # Create a playlist containing that track.
    playlists_dir = config.music_source_dir / "!playlists"
    playlists_dir.mkdir(parents=True, exist_ok=True)
    playlist_toml = playlists_dir / "Test Playlist.toml"
    import tomli_w

    with playlist_toml.open("wb") as fp:
        tomli_w.dump({"tracks": [{"uuid": old_track_id, "description_meta": "test track"}]}, fp)
    update_cache(config)
    # Create single with update_references=True.
    create_single_release(config, track_path, update_references=True)
    # Read the playlist TOML and assert the track reference was updated.
    with playlist_toml.open("rb") as fp:
        data = tomllib.load(fp)
    assert len(data["tracks"]) == 1
    new_track_id = data["tracks"][0]["uuid"]
    assert new_track_id != old_track_id
    # Verify the new track ID corresponds to the newly created single's track.
    source_path = config.music_source_dir / "BLACKPINK - 1990. Track 2"
    new_af = AudioTags.from_file(source_path / "01. Track 2.m4a")
    assert new_af.id == new_track_id


def test_extract_single_release_update_references_no_match(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    track_path = config.music_source_dir / TEST_RELEASE_1.name / "02.m4a"
    # Create a playlist with a different track UUID.
    playlists_dir = config.music_source_dir / "!playlists"
    playlists_dir.mkdir(parents=True, exist_ok=True)
    playlist_toml = playlists_dir / "Test Playlist.toml"
    import tomli_w

    with playlist_toml.open("wb") as fp:
        tomli_w.dump({"tracks": [{"uuid": "some-other-uuid", "description_meta": "other track"}]}, fp)
    update_cache(config)
    # Create single with update_references=True. Playlist should be unchanged.
    create_single_release(config, track_path, update_references=True)
    with playlist_toml.open("rb") as fp:
        data = tomllib.load(fp)
    assert len(data["tracks"]) == 1
    assert data["tracks"][0]["uuid"] == "some-other-uuid"


def test_run_action_on_release(config: Config, source_dir: Path) -> None:
    action = Action.parse("tracktitle/replace:Bop")
    run_actions_on_release(config, "ilovecarly", [action])
    af = AudioTags.from_file(source_dir / "Test Release 2" / "01.m4a")
    assert af.tracktitle == "Bop"


@pytest.mark.usefixtures("seeded_cache")
def test_find_matching_releases(config: Config) -> None:
    results = find_releases_matching_rule(config, Matcher.parse("'releasetitle:Release 2'"))
    assert {r.id for r in results} == {"r2"}
    results = find_releases_matching_rule(config, Matcher.parse("'artist:^Techno Man$'"))
    assert {r.id for r in results} == {"r1"}
    results = find_releases_matching_rule(config, Matcher.parse("'artist:Techno Man'"))
    assert {r.id for r in results} == {"r1"}
    results = find_releases_matching_rule(config, Matcher.parse("'genre:^Deep House$'"))
    assert {r.id for r in results} == {"r1"}
    results = find_releases_matching_rule(config, Matcher.parse("'genre:Deep House'"))
    assert {r.id for r in results} == {"r1"}
    results = find_releases_matching_rule(config, Matcher.parse("descriptor:^Wet$"))
    assert {r.id for r in results} == {"r2"}
    results = find_releases_matching_rule(config, Matcher.parse("descriptor:Wet"))
    assert {r.id for r in results} == {"r2"}
    results = find_releases_matching_rule(config, Matcher.parse("'label:^Native State$'"))
    assert {r.id for r in results} == {"r2"}
    results = find_releases_matching_rule(config, Matcher.parse("'label:Native State'"))
    assert {r.id for r in results} == {"r2"}
    # Strict matchers respect case insensitivity, and do not treat an empty needle as no filter.
    results = find_releases_matching_rule(config, Matcher.parse("'label:^native state$:i'"))
    assert {r.id for r in results} == {"r2"}
    # They also match child genres and aliases, like the case sensitive ones do.
    aliased = dataclasses.replace(
        config,
        artist_aliases_map={"Abakus": ["Techno Man"]},
        label_aliases_map={"Group": ["Native State"]},
    )
    for matcher, ids in [
        ("genre:^electronic$", {"r1"}),
        ("artist:^abakus$", {"r1"}),
        ("releaseartist:^abakus$", {"r1"}),
        ("label:^group$", {"r2"}),
    ]:
        assert find_releases_matching_rule(aliased, Matcher.parse(matcher)) == []
        results = find_releases_matching_rule(aliased, Matcher.parse(f"{matcher}:i"))
        assert {r.id for r in results} == ids
    # Track tags are rejected, whether or not the artist exists.
    for artist in ["techno man", "lalala"]:
        with pytest.raises(TrackTagNotAllowedError):
            find_releases_matching_rule(config, Matcher.parse(f"'trackartist:^{artist}$:i'"))
    results = find_releases_matching_rule(config, Matcher.parse("'label:^native state$'"))
    assert results == []
    results = find_releases_matching_rule(config, Matcher.parse("label:^$"))
    assert results == []


@pytest.mark.usefixtures("seeded_cache")
def test_find_matching_releases_boolean_expression(config: Config) -> None:
    def find(matcher: str, *, include_loose_tracks: bool = True) -> set[str]:
        releases = find_releases_matching_rule(
            config, Matcher.parse(matcher), include_loose_tracks=include_loose_tracks
        )
        return {r.id for r in releases}

    everything = {r.id for r in list_releases(config)}
    assert find("'artist:^Techno Man$'") == {"r1"}
    assert find("descriptor:^Wet$") == {"r2"}

    assert find("'artist:^Techno Man$' or descriptor:^Wet$") == {"r1", "r2"}
    assert find("'artist:^Techno Man$' and descriptor:^Wet$") == set()
    assert find("'artist:^Techno Man$' and 'genre:Deep House'") == {"r1"}
    assert find("not 'artist:^Techno Man$'") == everything - {"r1"}
    assert find("not ('artist:^Techno Man$' or descriptor:^Wet$)") == everything - {"r1", "r2"}
    assert find("not not descriptor:^Wet$") == {"r2"}
    assert find("not not not descriptor:^Wet$") == everything - {"r2"}
    # De Morgan: negating a group is the same as negating its matchers and swapping the operator.
    assert find("not ('artist:^Techno Man$' and 'genre:Deep House')") == everything - {"r1"}
    assert find("not 'artist:^Techno Man$' or not 'genre:Deep House'") == everything - {"r1"}
    assert find("not ('artist:^Techno Man$' and descriptor:^Wet$)") == everything
    assert find("not 'artist:^Techno Man$' and not descriptor:^Wet$") == everything - {"r1", "r2"}
    assert find("not (not 'artist:^Techno Man$' or not 'genre:Deep House')") == {"r1"}
    assert find("not (not 'artist:^Techno Man$' and not descriptor:^Wet$)") == {"r1", "r2"}
    # A contradiction matches nothing and a tautology matches everything.
    assert find("descriptor:^Wet$ and not descriptor:^Wet$") == set()
    assert find("descriptor:^Wet$ or not descriptor:^Wet$") == everything
    assert find("releasetitle:Release and not descriptor:^Wet$") == find("releasetitle:Release") - {"r2"}
    assert find("not releasetitle:lalala", include_loose_tracks=False) == {
        r.id for r in list_releases(config, include_loose_tracks=False)
    }
    assert find("disctotal:^1$") == everything
    assert find("not disctotal:^1$") == set()
    # Track tags are rejected anywhere in the expression.
    with pytest.raises(TrackTagNotAllowedError):
        find("descriptor:^Wet$ or not tracktitle:x")
    # Unless the search is for the releases with a matching track.
    results = find_releases_with_matching_track(config, Matcher.parse("descriptor:^Wet$ or 'tracktitle:^Track 2$'"))
    assert {r.id for r in results} == {"r1", "r2"}
    results = find_releases_with_matching_track(config, Matcher.parse("not descriptor:^Wet$ and not genre:House"))
    assert {r.id for r in results} == everything - {"r1", "r2"}
    results = find_releases_with_matching_track(config, Matcher.parse("not (descriptor:^Wet$ or genre:House)"))
    assert {r.id for r in results} == everything - {"r1", "r2"}
    # A release is found if any of its tracks match, so a negated track matcher excludes a release
    # only if all of its tracks match the negated matcher.
    results = find_releases_with_matching_track(config, Matcher.parse("not 'tracktitle:^Track 2$'"))
    assert {r.id for r in results} == everything
    results = find_releases_with_matching_track(config, Matcher.parse("not tracktitle:Track"))
    assert "r1" not in {r.id for r in results}


@pytest.mark.usefixtures("seeded_cache")
def test_find_releases_with_matching_track(config: Config) -> None:
    def find(matcher: str) -> set[str]:
        return {r.id for r in find_releases_with_matching_track(config, Matcher.parse(matcher))}

    # A single matching track is enough.
    assert find("'tracktitle:^Track 2$'") == {"r1"}
    assert find("trackartist[guest]:Conductor") == {"r2"}
    assert find("tracktitle:lalala") == set()
    # Release tags, also when they are mixed with track tags.
    assert find("genre:^Techno$") == {"r1"}
    assert find("releasetitle,tracktitle:2") == {"r1", "r2"}
    # Collages and playlists, also when they are mixed with other tags.
    assert find("'collage:^Rose Gold$'") == {"r1", "r2"}
    assert find("'collage:^Ruby Red$'") == find("collage:^Rose$") == find("collage:^$") == set()
    assert find("'playlist:^Lala Lisa$'") == find("playlist:lala:i") == {"r1", "r2"}
    assert find("collage,catalognumber:^DG-002$") == {"r3", "r4"}
    assert find("collage,releasetitle:R") == {"r1", "r2", "r3", "r4"}
    # Loose tracks are included.
    assert find("tracknumber:^01$") == {"r1", "r2", "r3", "r4"}


@pytest.mark.usefixtures("seeded_cache")
def test_list_tag_entities_of_releases(config: Config) -> None:
    config = dataclasses.replace(
        config,
        artist_aliases_map={"Abakus": ["Techno Man"]},
        artist_aliases_parents_map={"Techno Man": ["Abakus"]},
        label_aliases_map={"Group": ["Silk"], "Silk": ["Silk Music"]},
        label_aliases_parents_map={"Silk Music": ["Silk"], "Silk": ["Group"]},
    )
    r1 = [r for r in list_releases(config) if r.id == "r1"]
    assert list_tag_entities_of_releases(config, "artist", r1) == {"Techno Man", "Bass Man", "Abakus"}
    assert list_tag_entities_of_releases(config, "descriptor", r1) == {"Warm", "Hot"}
    assert list_tag_entities_of_releases(config, "label", r1) == {"Silk Music", "Silk", "Group"}
    genres = list_tag_entities_of_releases(config, "genre", r1)
    assert genres >= {"Techno", "Deep House", "House", "Electronic", "Rominimal", "Ambient"}
    assert "Modern Classical" not in genres
    # Every listed genre finds the release again.
    for g in genres:
        assert "r1" in {r.id for r in find_releases_matching_rule(config, Matcher(["genre"], Pattern(g, strict=True)))}
    assert list_tag_entities_of_releases(config, "artist", []) == set()


def test_edit_release_compositiondate_range(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)

    files = ["01.m4a", "02.m4a"]

    def edit(compositiondate: str) -> str:
        toml = serialize_release_metadata(config, release.id)
        current = tomllib.loads(toml)["compositiondate"]
        assert toml.count(f'compositiondate = "{current}"') == 1
        upsert_release_metadata(
            config,
            release.id,
            toml.replace(f'compositiondate = "{current}"', f'compositiondate = "{compositiondate}"'),
        )
        return tomllib.loads(serialize_release_metadata(config, release.id))["compositiondate"]  # type: ignore[no-any-return]

    def read_everywhere() -> list[MusicDate | MusicDateRange | None]:
        cached = get_release(config, release.id)
        assert cached is not None
        return [cached.compositiondate, *[AudioTags.from_file(release_dir / f).compositiondate for f in files]]

    assert tomllib.loads(serialize_release_metadata(config, release.id))["compositiondate"] == ""

    # A range is written to every track and to the cache, and shows up in the next edit.
    assert edit("1804-1808") == "1804-1808"
    assert read_everywhere() == [MusicDateRange(MusicDate(1804), MusicDate(1808))] * 3
    # The range is normalized into its canonical format.
    assert edit("1804 – 1810") == "1804-1810"
    assert read_everywhere() == [MusicDateRange(MusicDate(1804), MusicDate(1810))] * 3
    assert edit("1804-03-01/1808") == "1804-03-01/1808"
    assert read_everywhere() == [MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808))] * 3
    # A range can be narrowed back to a date, and cleared.
    assert edit("1808") == "1808"
    assert read_everywhere() == [MusicDate(1808)] * 3
    assert edit("1804-1808") == "1804-1808"
    # A year does not need to be quoted.
    toml = serialize_release_metadata(config, release.id)
    upsert_release_metadata(config, release.id, toml.replace('compositiondate = "1804-1808"', "compositiondate = 1810"))
    assert read_everywhere() == [MusicDate(1810)] * 3
    assert edit("") == ""
    assert read_everywhere() == [None] * 3
    # The cleared date leaves no tag behind in the files.
    for f in files:
        assert "----:net.sunsetglow.rose:COMPOSITIONDATE" not in mutagen.File(release_dir / f).tags  # type: ignore


def test_edit_release_recordingdate(config: Config, source_dir: Path) -> None:
    release_dir = source_dir / TEST_RELEASE_1.name
    release = next(r for r in list_releases(config) if r.source_path == release_dir)

    files = ["01.m4a", "02.m4a"]

    def edit(recordingdate: str) -> str:
        toml = serialize_release_metadata(config, release.id)
        current = tomllib.loads(toml)["recordingdate"]
        assert toml.count(f'recordingdate = "{current}"') == 1
        upsert_release_metadata(
            config,
            release.id,
            toml.replace(f'recordingdate = "{current}"', f'recordingdate = "{recordingdate}"'),
        )
        return tomllib.loads(serialize_release_metadata(config, release.id))["recordingdate"]  # type: ignore[no-any-return]

    def read_everywhere() -> list[MusicDate | MusicDateRange | None]:
        cached = get_release(config, release.id)
        assert cached is not None
        return [cached.recordingdate, *[AudioTags.from_file(release_dir / f).recordingdate for f in files]]

    assert tomllib.loads(serialize_release_metadata(config, release.id))["recordingdate"] == ""

    # A range is written to every track and to the cache, and shows up in the next edit.
    assert edit("1955-1959") == "1955-1959"
    assert read_everywhere() == [MusicDateRange(MusicDate(1955), MusicDate(1959))] * 3
    # The range is normalized into its canonical format.
    assert edit("1955 – 1961") == "1955-1961"
    assert read_everywhere() == [MusicDateRange(MusicDate(1955), MusicDate(1961))] * 3
    assert edit("1955-03-01/1959") == "1955-03-01/1959"
    assert read_everywhere() == [MusicDateRange(MusicDate(1955, 3, 1), MusicDate(1959))] * 3
    # A range can be narrowed back to a date, and cleared.
    assert edit("1959") == "1959"
    assert read_everywhere() == [MusicDate(1959)] * 3
    assert edit("1955-1959") == "1955-1959"
    # A year does not need to be quoted.
    toml = serialize_release_metadata(config, release.id)
    upsert_release_metadata(config, release.id, toml.replace('recordingdate = "1955-1959"', "recordingdate = 1961"))
    assert read_everywhere() == [MusicDate(1961)] * 3
    assert edit("") == ""
    assert read_everywhere() == [None] * 3
    # The cleared date leaves no tag behind in the files.
    for f in files:
        assert "----:net.sunsetglow.rose:RECORDINGDATE" not in mutagen.File(release_dir / f).tags  # type: ignore

    # A recording date that another tagger wrote in a format that we cannot read is not shown in
    # the edit, and is left in the files when the edit changes something else.
    for f in files:
        m = mutagen.File(release_dir / f)  # type: ignore
        m.tags["----:net.sunsetglow.rose:RECORDINGDATE"] = b"June 1955"
        m.save()
    update_cache(config)
    toml = serialize_release_metadata(config, release.id)
    assert tomllib.loads(toml)["recordingdate"] == ""
    assert toml.count('title = "I Love Blackpink"') == 1
    upsert_release_metadata(config, release.id, toml.replace('title = "I Love Blackpink"', 'title = "Changed"'))
    for f in files:
        tags = mutagen.File(release_dir / f).tags  # type: ignore
        assert tags["----:net.sunsetglow.rose:RECORDINGDATE"] == [b"June 1955"]
        assert AudioTags.from_file(release_dir / f).releasetitle == "Changed"
    assert read_everywhere() == [None] * 3
    # Setting the recording date in the edit replaces it.
    assert edit("1955-06-10/1955-06-16") == "1955-06-10/1955-06-16"
    assert read_everywhere() == [MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16))] * 3
    for f in files:
        tags = mutagen.File(release_dir / f).tags  # type: ignore
        assert tags["----:net.sunsetglow.rose:RECORDINGDATE"] == [b"1955-06-10/1955-06-16"]
    # The composition date is a separate field.
    assert tomllib.loads(serialize_release_metadata(config, release.id))["compositiondate"] == ""
