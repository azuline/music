import base64
import shutil
import unicodedata
from dataclasses import replace
from pathlib import Path
from typing import Any, no_type_check

import mutagen
import mutagen.flac
import mutagen.id3
import mutagen.mp4
import pytest

from conftest import TEST_TAGGER
from music.audiotags import (
    AudioTags,
    MusicDate,
    MusicDateRange,
    UnsupportedTagValueTypeError,
    format_artist_string,
    parse_artist_string,
    read_audio_file_state,
    read_embedded_arts,
    remove_embedded_arts,
)
from music.common import Artist, ArtistMapping
from music.config import Config


@pytest.mark.parametrize(
    ("filename", "track_num", "duration"),
    [
        ("track1.flac", "1", 2),
        ("track2.m4a", "2", 2),
        ("track3.mp3", "3", 1),
        ("track4.vorbis.ogg", "4", 1),
        ("track5.opus.ogg", "5", 1),
    ],
)
def test_getters(filename: str, track_num: str, duration: int) -> None:
    af = AudioTags.from_file(TEST_TAGGER / filename)
    assert af.releasetitle == "A Cool Album"
    assert af.releasetype == "album"
    assert af.releasedate == MusicDate(1990, 2, 5)
    assert af.originaldate == MusicDate(1990)
    assert af.compositiondate == MusicDate(1984)
    assert af.genre == ["Electronic", "House"]
    assert af.secondarygenre == ["Minimal", "Ambient"]
    assert af.descriptor == ["Lush", "Warm"]
    assert af.label == ["A Cool Label"]
    assert af.catalognumber == "DN-420"
    assert af.edition == "Japan"
    assert af.media == "CD"
    assert af.releaseartists.main == [Artist("Artist A"), Artist("Artist B")]

    assert af.tracknumber == track_num
    assert af.tracktotal == 5
    assert af.discnumber == "1"
    assert af.disctotal == 1

    assert af.tracktitle == f"Track {track_num}"
    assert af.trackartists == ArtistMapping(
        main=[Artist("Artist A"), Artist("Artist B")],
        guest=[Artist("Artist C"), Artist("Artist D")],
        remixer=[Artist("Artist AB"), Artist("Artist BC")],
        producer=[Artist("Artist CD"), Artist("Artist DE")],
        composer=[Artist("Artist EF"), Artist("Artist FG")],
        conductor=[Artist("Artist GH"), Artist("Artist HI")],
        djmixer=[Artist("Artist IJ"), Artist("Artist JK")],
    )
    assert af.duration_sec == duration


@pytest.mark.parametrize(
    ("filename", "track_num", "duration"),
    [
        ("track1.flac", "1", 2),
        ("track2.m4a", "2", 2),
        ("track3.mp3", "3", 1),
        ("track4.vorbis.ogg", "4", 1),
        ("track5.opus.ogg", "5", 1),
    ],
)
def test_flush(config: Config, isolated_dir: Path, filename: str, track_num: str, duration: int) -> None:
    """Test the flush by flushing the file, then asserting that all the tags still read properly."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    # Inject one special case into here: modify the djmixer artist. This checks that we also clear
    # the original djmixer tag, so that the next read does not contain Artist EF and Artist FG.
    af.trackartists.djmixer = [Artist("New")]
    # Also test date writing.
    af.originaldate = MusicDate(1990, 4, 20)
    assert af.media == "CD"
    af.media = "Vinyl"
    af.flush(config)
    af = AudioTags.from_file(fpath)

    assert af.media == "Vinyl"
    assert af.releasetitle == "A Cool Album"
    assert af.releasetype == "album"
    assert af.releasedate == MusicDate(1990, 2, 5)
    assert af.originaldate == MusicDate(1990, 4, 20)
    assert af.compositiondate == MusicDate(1984)
    assert af.genre == ["Electronic", "House"]
    assert af.secondarygenre == ["Minimal", "Ambient"]
    assert af.descriptor == ["Lush", "Warm"]
    assert af.label == ["A Cool Label"]
    assert af.catalognumber == "DN-420"
    assert af.edition == "Japan"
    assert af.releaseartists.main == [Artist("Artist A"), Artist("Artist B")]

    assert af.tracknumber == track_num
    assert af.tracktotal == 5
    assert af.discnumber == "1"
    assert af.disctotal == 1

    assert af.tracktitle == f"Track {track_num}"
    assert af.trackartists == ArtistMapping(
        main=[Artist("Artist A"), Artist("Artist B")],
        guest=[Artist("Artist C"), Artist("Artist D")],
        remixer=[Artist("Artist AB"), Artist("Artist BC")],
        producer=[Artist("Artist CD"), Artist("Artist DE")],
        composer=[Artist("Artist EF"), Artist("Artist FG")],
        conductor=[Artist("Artist GH"), Artist("Artist HI")],
        djmixer=[Artist("New")],
    )
    assert af.duration_sec == duration


@pytest.mark.parametrize(
    ("filename", "media_key", "edition_key", "catalognumber_key"),
    [
        ("track1.flac", "media", "edition", "catalognumber"),
        (
            "track2.m4a",
            "----:com.apple.iTunes:MEDIA",
            "----:net.sunsetglow.rose:EDITION",
            "----:com.apple.iTunes:CATALOGNUMBER",
        ),
        ("track3.mp3", "TMED", "TXXX:EDITION", "TXXX:CATALOGNUMBER"),
        ("track4.vorbis.ogg", "media", "edition", "catalognumber"),
        ("track5.opus.ogg", "media", "edition", "catalognumber"),
    ],
)
def test_flush_empty_tags(
    config: Config,
    isolated_dir: Path,
    filename: str,
    media_key: str,
    edition_key: str,
    catalognumber_key: str,
) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    AudioTags.from_file(fpath).flush(config)

    # Make the file look like one that an older version flushed: no media tag, and an empty edition
    # tag.
    m = mutagen.File(fpath)  # type: ignore
    del m.tags[media_key]
    if filename.endswith(".mp3"):
        # ID3 cannot store an empty frame.
        del m.tags[edition_key]
    elif filename.endswith(".m4a"):
        m.tags[edition_key] = b""
    else:
        m.tags[edition_key] = ""
    m.save()
    contents = fpath.read_bytes()
    mtime = fpath.stat().st_mtime_ns

    # Neither the missing tag nor the empty tag make the file worth rewriting.
    assert not read_audio_file_state(config, fpath).needs_tag_flush
    af = AudioTags.from_file(fpath)
    assert af.media is None
    assert af.edition is None
    af.flush(config)
    assert fpath.read_bytes() == contents
    assert fpath.stat().st_mtime_ns == mtime

    # Clearing a tag removes it from the file. The rewrite also strips the empty tag and does not
    # add one for the missing tag.
    assert af.catalognumber == "DN-420"
    af.catalognumber = None
    af.flush(config)
    tags = mutagen.File(fpath).tags  # type: ignore
    assert catalognumber_key not in tags
    assert edition_key not in tags
    assert media_key not in tags
    af = AudioTags.from_file(fpath)
    assert af.catalognumber is None
    assert af.edition is None
    assert af.media is None
    assert not read_audio_file_state(config, fpath).needs_tag_flush


DATE_TAG_KEYS = [
    ("track1.flac", "date", "originaldate", "compositiondate"),
    (
        "track2.m4a",
        "\xa9day",
        "----:net.sunsetglow.rose:ORIGINALDATE",
        "----:net.sunsetglow.rose:COMPOSITIONDATE",
    ),
    ("track3.mp3", "TDRC", "TDOR", "TXXX:COMPOSITIONDATE"),
    ("track4.vorbis.ogg", "date", "originaldate", "compositiondate"),
    ("track5.opus.ogg", "date", "originaldate", "compositiondate"),
]


@no_type_check
def _read_raw_tag(fpath: Path, key: str) -> list[str] | None:
    """Read the values of a tag as they are stored in the file, or None if the file does not have the tag."""
    tags = mutagen.File(fpath).tags
    if key not in tags:
        return None
    if isinstance(tags, mutagen.id3.ID3):
        return [str(x) for x in tags[key].text]
    return [x.decode() if isinstance(x, bytes) else x for x in tags[key]]


@pytest.mark.parametrize(("filename", "releasedate_key", "originaldate_key", "compositiondate_key"), DATE_TAG_KEYS)
def test_flush_unset_dates(
    config: Config,
    isolated_dir: Path,
    filename: str,
    releasedate_key: str,
    originaldate_key: str,
    compositiondate_key: str,
) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)

    # A date that is not set is not written to the file.
    af = AudioTags.from_file(fpath)
    af.releasedate = None
    af.originaldate = None
    af.compositiondate = None
    af.flush(config)
    for key in [releasedate_key, originaldate_key, compositiondate_key]:
        assert _read_raw_tag(fpath, key) is None
    af = AudioTags.from_file(fpath)
    assert af.releasedate is None
    assert af.originaldate is None
    assert af.compositiondate is None
    assert not read_audio_file_state(config, fpath).needs_tag_flush

    # Make the file look like one that an older version flushed, which wrote the string `None` for
    # the dates that were not set.
    m = mutagen.File(fpath)  # type: ignore
    if filename.endswith(".mp3"):
        m.tags.add(mutagen.id3.TDRC(text="None"))  # type: ignore
        m.tags.add(mutagen.id3.TDOR(text="None"))  # type: ignore
        m.tags.add(mutagen.id3.TXXX(desc="COMPOSITIONDATE", text=["None"]))  # type: ignore
    elif filename.endswith(".m4a"):
        m.tags[releasedate_key] = "None"
        m.tags[originaldate_key] = b"None"
        m.tags[compositiondate_key] = b"None"
    else:
        m.tags[releasedate_key] = "None"
        m.tags[originaldate_key] = "None"
        m.tags[compositiondate_key] = "None"
    m.save()
    assert _read_raw_tag(fpath, compositiondate_key) == ["None"]
    contents = fpath.read_bytes()
    mtime = fpath.stat().st_mtime_ns

    # Those tags do not make the file worth rewriting.
    assert not read_audio_file_state(config, fpath).needs_tag_flush
    af = AudioTags.from_file(fpath)
    assert af.releasedate is None
    assert af.originaldate is None
    assert af.compositiondate is None
    af.flush(config)
    assert fpath.read_bytes() == contents
    assert fpath.stat().st_mtime_ns == mtime

    # They are stripped when the file is rewritten for another change.
    af.tracktitle = "Changed"
    af.flush(config)
    for key in [releasedate_key, originaldate_key, compositiondate_key]:
        assert _read_raw_tag(fpath, key) is None
    assert AudioTags.from_file(fpath).tracktitle == "Changed"
    assert not read_audio_file_state(config, fpath).needs_tag_flush

    # A date other than the composition date cannot be a range.
    m = mutagen.File(fpath)  # type: ignore
    if filename.endswith(".mp3"):
        m.tags.add(mutagen.id3.TXXX(desc="COMPOSITIONDATE", text=["1804-1808"]))  # type: ignore
        m.tags.add(mutagen.id3.TDOR(text="1804-1808"))  # type: ignore
    elif filename.endswith(".m4a"):
        m.tags[compositiondate_key] = b"1804-1808"
        m.tags[originaldate_key] = b"1804-1808"
    else:
        m.tags[compositiondate_key] = "1804-1808"
        m.tags[originaldate_key] = "1804-1808"
    m.save()
    af = AudioTags.from_file(fpath)
    assert af.compositiondate == MusicDateRange(MusicDate(1804), MusicDate(1808))
    assert af.originaldate is None


@pytest.mark.parametrize(("filename", "compositiondate_key"), [(f, k) for f, _, _, k in DATE_TAG_KEYS])
def test_flush_compositiondate_range(
    config: Config,
    isolated_dir: Path,
    filename: str,
    compositiondate_key: str,
) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    AudioTags.from_file(fpath).flush(config)

    # A range written by another tagger is read as is, and does not make the file worth rewriting.
    m = mutagen.File(fpath)  # type: ignore
    if filename.endswith(".mp3"):
        m.tags.delall(compositiondate_key)
        m.tags.add(mutagen.id3.TXXX(desc="COMPOSITIONDATE", text=["1804-1808"]))  # type: ignore
    elif filename.endswith(".m4a"):
        m.tags[compositiondate_key] = b"1804-1808"
    else:
        m.tags[compositiondate_key] = "1804-1808"
    m.save()
    contents = fpath.read_bytes()
    mtime = fpath.stat().st_mtime_ns
    assert not read_audio_file_state(config, fpath).needs_tag_flush
    af = AudioTags.from_file(fpath)
    assert af.compositiondate == MusicDateRange(MusicDate(1804), MusicDate(1808))
    af.flush(config)
    assert fpath.read_bytes() == contents
    assert fpath.stat().st_mtime_ns == mtime
    # The other dates are untouched.
    assert af.releasedate == MusicDate(1990, 2, 5)
    assert af.originaldate == MusicDate(1990)

    # A range of full dates round trips through the file.
    af.compositiondate = MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808, 12, 22))
    af.flush(config)
    assert _read_raw_tag(fpath, compositiondate_key) == ["1804-03-01/1808-12-22"]
    af = AudioTags.from_file(fpath)
    assert af.compositiondate == MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808, 12, 22))
    assert not read_audio_file_state(config, fpath).needs_tag_flush

    # A range of years is written in the short format.
    af.compositiondate = MusicDateRange(MusicDate(1804), MusicDate(1808))
    af.flush(config)
    assert _read_raw_tag(fpath, compositiondate_key) == ["1804-1808"]
    assert AudioTags.from_file(fpath).compositiondate == MusicDateRange(MusicDate(1804), MusicDate(1808))

    # A range in another accepted format is read, and rewritten in the canonical format on flush.
    m = mutagen.File(fpath)  # type: ignore
    if filename.endswith(".mp3"):
        m.tags.delall(compositiondate_key)
        m.tags.add(mutagen.id3.TXXX(desc="COMPOSITIONDATE", text=["1804 – 1808"]))  # type: ignore
    elif filename.endswith(".m4a"):
        m.tags[compositiondate_key] = "1804 – 1808".encode()
    else:
        m.tags[compositiondate_key] = "1804 – 1808"
    m.save()
    state = read_audio_file_state(config, fpath)
    assert state.tags.compositiondate == MusicDateRange(MusicDate(1804), MusicDate(1808))
    assert state.needs_tag_flush
    state.tags.flush(config)
    assert _read_raw_tag(fpath, compositiondate_key) == ["1804-1808"]
    assert not read_audio_file_state(config, fpath).needs_tag_flush

    # A single date replaces the range, and clearing the date removes the tag.
    af = AudioTags.from_file(fpath)
    af.compositiondate = MusicDate(1808)
    af.flush(config)
    assert _read_raw_tag(fpath, compositiondate_key) == ["1808"]
    assert AudioTags.from_file(fpath).compositiondate == MusicDate(1808)
    af.compositiondate = None
    af.flush(config)
    assert _read_raw_tag(fpath, compositiondate_key) is None
    assert AudioTags.from_file(fpath).compositiondate is None


RECORDINGDATE_TAG_KEYS = [
    ("track1.flac", "recordingdate"),
    ("track2.m4a", "----:net.sunsetglow.rose:RECORDINGDATE"),
    ("track3.mp3", "TXXX:RECORDINGDATE"),
    ("track4.vorbis.ogg", "recordingdate"),
    ("track5.opus.ogg", "recordingdate"),
]


@no_type_check
def _write_raw_recordingdate(fpath: Path, key: str, value: str) -> None:
    """Write the recording date tag as another tagger would, without going through AudioTags."""
    m = mutagen.File(fpath)
    if isinstance(m.tags, mutagen.id3.ID3):
        m.tags.delall(key)
        m.tags.add(mutagen.id3.TXXX(desc="RECORDINGDATE", text=[value]))
    elif isinstance(m, mutagen.mp4.MP4):
        m.tags[key] = value.encode()
    else:
        m.tags[key] = value
    m.save()


@pytest.mark.parametrize(("filename", "recordingdate_key"), RECORDINGDATE_TAG_KEYS)
def test_flush_recordingdate(config: Config, isolated_dir: Path, filename: str, recordingdate_key: str) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    AudioTags.from_file(fpath).flush(config)

    def assert_flush_is_noop() -> None:
        contents = fpath.read_bytes()
        mtime = fpath.stat().st_mtime_ns
        state = read_audio_file_state(config, fpath)
        assert not state.needs_tag_flush
        state.tags.flush(config)
        assert fpath.read_bytes() == contents
        assert fpath.stat().st_mtime_ns == mtime

    # The recording date is optional. A file without one reads as None, and flushing it does not
    # add the tag or rewrite the file.
    af = AudioTags.from_file(fpath)
    assert af.recordingdate is None
    assert _read_raw_tag(fpath, recordingdate_key) is None
    assert_flush_is_noop()
    assert _read_raw_tag(fpath, recordingdate_key) is None

    # A single date round trips through the file, as a year and as a full date.
    for date, raw in [
        (MusicDate(1955), "1955"),
        (MusicDate(1955, 6, 10), "1955-06-10"),
    ]:
        af.recordingdate = date
        af.flush(config)
        assert _read_raw_tag(fpath, recordingdate_key) == [raw]
        af = AudioTags.from_file(fpath)
        assert af.recordingdate == date
        assert_flush_is_noop()

    # So does a range, of full dates and of years.
    af.recordingdate = MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16))
    af.flush(config)
    assert _read_raw_tag(fpath, recordingdate_key) == ["1955-06-10/1955-06-16"]
    af = AudioTags.from_file(fpath)
    assert af.recordingdate == MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16))
    assert_flush_is_noop()
    af.recordingdate = MusicDateRange(MusicDate(1981), MusicDate(1982))
    af.flush(config)
    assert _read_raw_tag(fpath, recordingdate_key) == ["1981-1982"]
    af = AudioTags.from_file(fpath)
    assert af.recordingdate == MusicDateRange(MusicDate(1981), MusicDate(1982))
    assert_flush_is_noop()

    # The other dates are untouched by the recording date.
    assert af.releasedate == MusicDate(1990, 2, 5)
    assert af.originaldate == MusicDate(1990)
    assert af.compositiondate == MusicDate(1984)

    # A date that another tagger wrote in a format that we read, but do not write, is read and left
    # as it is in the file: reformatting it is not worth rewriting the file for.
    lenient: list[tuple[str, MusicDate | MusicDateRange]] = [
        ("1981 – 1982", MusicDateRange(MusicDate(1981), MusicDate(1982))),
        ("1955-06-10T09:30:00", MusicDate(1955, 6, 10)),
    ]
    for raw, lenient_date in lenient:
        _write_raw_recordingdate(fpath, recordingdate_key, raw)
        assert AudioTags.from_file(fpath).recordingdate == lenient_date
        assert_flush_is_noop()
        assert _read_raw_tag(fpath, recordingdate_key) == [raw]
        # It survives a rewrite of the file for another change too.
        af = AudioTags.from_file(fpath)
        af.tracktitle = f"Changed {raw}"
        af.flush(config)
        assert _read_raw_tag(fpath, recordingdate_key) == [raw]
        af = AudioTags.from_file(fpath)
        assert af.tracktitle == f"Changed {raw}"
        assert af.recordingdate == lenient_date
        # And setting the same date again does not rewrite it.
        af.recordingdate = lenient_date
        af.flush(config)
        assert _read_raw_tag(fpath, recordingdate_key) == [raw]

    # A date that we cannot read is None, and is left in the file as well, also when the file is
    # rewritten for another change.
    for raw in ["June 1955", "None", "1955/1954"]:
        _write_raw_recordingdate(fpath, recordingdate_key, raw)
        assert AudioTags.from_file(fpath).recordingdate is None
        assert_flush_is_noop()
        af = AudioTags.from_file(fpath)
        af.tracktitle = f"Changed {raw}"
        af.flush(config)
        assert _read_raw_tag(fpath, recordingdate_key) == [raw]
        af = AudioTags.from_file(fpath)
        assert af.tracktitle == f"Changed {raw}"
        assert af.recordingdate is None

    # Setting the recording date replaces the date that we cannot read.
    af.recordingdate = MusicDate(1955)
    af.flush(config)
    assert _read_raw_tag(fpath, recordingdate_key) == ["1955"]
    assert AudioTags.from_file(fpath).recordingdate == MusicDate(1955)
    assert_flush_is_noop()

    # Clearing the recording date removes the tag.
    af = AudioTags.from_file(fpath)
    af.recordingdate = None
    af.flush(config)
    assert _read_raw_tag(fpath, recordingdate_key) is None
    assert AudioTags.from_file(fpath).recordingdate is None
    assert_flush_is_noop()


@pytest.mark.parametrize("filename", ["track1.flac", "track4.vorbis.ogg", "track5.opus.ogg"])
def test_flush_recordingdate_vorbis_comment_key_case(config: Config, isolated_dir: Path, filename: str) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    AudioTags.from_file(fpath).flush(config)

    # Other taggers write the key in uppercase. It is the same tag.
    m = mutagen.File(fpath)  # type: ignore
    m.tags["RECORDINGDATE"] = "1955-06-10/1955-06-16"
    m.save()
    contents = fpath.read_bytes()
    state = read_audio_file_state(config, fpath)
    assert state.tags.recordingdate == MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16))
    assert not state.needs_tag_flush
    state.tags.flush(config)
    assert fpath.read_bytes() == contents

    # Changing the date replaces the tag instead of adding a second one.
    af = AudioTags.from_file(fpath)
    af.recordingdate = MusicDate(1981)
    af.flush(config)
    assert _read_raw_tag(fpath, "recordingdate") == ["1981"]
    assert AudioTags.from_file(fpath).recordingdate == MusicDate(1981)


@pytest.mark.parametrize("filename", ["track1.flac", "track4.vorbis.ogg", "track5.opus.ogg"])
def test_flush_ignores_vorbis_comment_key_case(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test that a file whose Vorbis comment keys only differ in case from ours is not rewritten."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    af.media = "Digital Media"
    af.flush(config)

    # Rewrite every key in uppercase, as other taggers do.
    m = mutagen.File(fpath)  # type: ignore
    comments = [(k.upper(), v) for k, v in m.tags]
    assert ("MEDIA", "Digital Media") in comments
    m.tags.clear()
    m.tags.extend(comments)
    m.save()
    assert ("MEDIA", "Digital Media") in list(mutagen.File(fpath).tags)  # type: ignore
    contents = fpath.read_bytes()
    mtime = fpath.stat().st_mtime_ns

    assert not read_audio_file_state(config, fpath).needs_tag_flush
    af = AudioTags.from_file(fpath)
    assert af.media == "Digital Media"
    af.flush(config)
    assert fpath.read_bytes() == contents
    assert fpath.stat().st_mtime_ns == mtime

    # A real change still rewrites the file.
    af.media = "CD"
    af.flush(config)
    assert AudioTags.from_file(fpath).media == "CD"
    assert not read_audio_file_state(config, fpath).needs_tag_flush


@pytest.mark.parametrize("filename", ["track1.flac", "track4.vorbis.ogg", "track5.opus.ogg"])
def test_flush_cleared_label_with_alternate_label_tag(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test that a cleared label does not come back from the other tags that we read the label from."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    # The test file stores its label in the organization tag.
    assert "label" not in mutagen.File(fpath).tags  # type: ignore

    af = AudioTags.from_file(fpath)
    assert af.label == ["A Cool Label"]
    af.label = []
    af.flush(config)
    assert AudioTags.from_file(fpath).label == []


@pytest.mark.parametrize("filename", ["track1.flac", "track2.m4a", "track4.vorbis.ogg", "track5.opus.ogg"])
def test_flush_tag_with_empty_and_nonempty_values(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test that an empty value next to a nonempty value of the same tag is not ignored."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    key = "\xa9nam" if filename.endswith(".m4a") else "title"
    m = mutagen.File(fpath)  # type: ignore
    m.tags[key] = ["", "Title"]
    m.save()

    af = AudioTags.from_file(fpath)
    af.tracktitle = "Title"
    af.flush(config)
    assert mutagen.File(fpath).tags[key] == ["Title"]  # type: ignore


def test_write_parent_genres(config: Config, isolated_dir: Path) -> None:
    config = replace(config, write_parent_genres=True)

    filename = "track1.flac"
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    # Inject one special case into here: modify the djmixer artist. This checks that we also clear
    # the original djmixer tag, so that the next read does not contain Artist EF and Artist FG.
    af.trackartists.djmixer = [Artist("New")]
    # Also test date writing.
    af.originaldate = MusicDate(1990, 4, 20)
    af.flush(config)

    # Check that parents show up in raw tags (or not if there are no parents).
    mf = mutagen.File(fpath)  # type: ignore
    assert mf is not None
    assert mf.tags["genre"] == ["Electronic;House\\\\PARENTS:\\\\Dance;Electronic Dance Music"]
    assert mf.tags["secondarygenre"] == ["Minimal;Ambient"]

    af = AudioTags.from_file(fpath)
    assert af.genre == ["Electronic", "House"]
    assert af.secondarygenre == ["Minimal", "Ambient"]


@pytest.mark.parametrize(
    "filename", ["track1.flac", "track2.m4a", "track3.mp3", "track4.vorbis.ogg", "track5.opus.ogg"]
)
def test_unicode_normalization(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test that tags encoded in NFD are read in NFC."""
    nfc, nfd = "Hallé", unicodedata.normalize("NFD", "Hallé")
    assert nfc != nfd
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    af.tracktitle = nfd
    af.releasetitle = nfd
    af.label = [nfd]
    af.edition = nfd
    af.trackartists = ArtistMapping(main=[Artist(nfd)], producer=[Artist(nfd)])
    af.flush(config)

    af = AudioTags.from_file(fpath)
    assert af.tracktitle == nfc
    assert af.releasetitle == nfc
    assert af.label == [nfc]
    assert af.edition == nfc
    assert af.trackartists == ArtistMapping(main=[Artist(nfc)], producer=[Artist(nfc)])


@pytest.mark.parametrize(
    "filename",
    [
        "track1.flac",
        "track2.m4a",
        "track3.mp3",
        "track4.vorbis.ogg",
        "track5.opus.ogg",
    ],
)
def test_id_assignment(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test the read/write for the nonstandard Music ID tags."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)

    af = AudioTags.from_file(fpath)
    af.id = "ahaha"
    af.release_id = "bahaha"
    af.flush(config)

    af = AudioTags.from_file(fpath)
    assert af.id == "ahaha"
    assert af.release_id == "bahaha"


@pytest.mark.parametrize(
    "filename",
    ["track1.flac", "track2.m4a", "track3.mp3", "track4.vorbis.ogg", "track5.opus.ogg"],
)
def test_releasetype_normalization(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test the flush by flushing the file, then asserting that all the tags still read properly."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)

    # Check that release type is read correctly.
    af = AudioTags.from_file(fpath)
    assert af.releasetype == "album"
    # Assert that attempting to flush a stupid value fails.
    af.releasetype = "lalala"
    with pytest.raises(UnsupportedTagValueTypeError):
        af.flush(config)
    # Flush it anyways...
    af.flush(config, validate=False)
    # Check that stupid release type is normalized as unknown.
    af = AudioTags.from_file(fpath)
    assert af.releasetype == "unknown"
    # And now assert that the read is case insensitive.
    af.releasetype = "ALBUM"
    af.flush(config, validate=False)
    af = AudioTags.from_file(fpath)
    assert af.releasetype == "album"


@pytest.mark.parametrize(
    ("value", "expected", "formatted"),
    [
        # Single dates.
        ("1804", MusicDate(1804), "1804"),
        ("1804-03-01", MusicDate(1804, 3, 1), "1804-03-01"),
        ("1804-03-01T00:00:00Z", MusicDate(1804, 3, 1), "1804-03-01"),
        ("0800", MusicDate(800), "0800"),
        # Ranges of years.
        ("1804-1808", MusicDateRange(MusicDate(1804), MusicDate(1808)), "1804-1808"),
        ("1804/1808", MusicDateRange(MusicDate(1804), MusicDate(1808)), "1804-1808"),
        ("1804–1808", MusicDateRange(MusicDate(1804), MusicDate(1808)), "1804-1808"),
        (" 1804 - 1808 ", MusicDateRange(MusicDate(1804), MusicDate(1808)), "1804-1808"),
        ("1804 / 1808", MusicDateRange(MusicDate(1804), MusicDate(1808)), "1804-1808"),
        ("0800-0900", MusicDateRange(MusicDate(800), MusicDate(900)), "0800-0900"),
        # Ranges with full dates.
        (
            "1804-03-01/1808-12-22",
            MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808, 12, 22)),
            "1804-03-01/1808-12-22",
        ),
        ("1804/1808-12-22", MusicDateRange(MusicDate(1804), MusicDate(1808, 12, 22)), "1804/1808-12-22"),
        ("1804-03-01/1808", MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808)), "1804-03-01/1808"),
        (
            "1804-03-01/1804-03-02",
            MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1804, 3, 2)),
            "1804-03-01/1804-03-02",
        ),
        ("1804/1804-03-02", MusicDateRange(MusicDate(1804), MusicDate(1804, 3, 2)), "1804/1804-03-02"),
        # A range that starts and ends on the same date is that date.
        ("1804-1804", MusicDate(1804), "1804"),
        ("1804-03-01/1804-03-01", MusicDate(1804, 3, 1), "1804-03-01"),
        # Not a date or a range.
        (None, None, None),
        ("", None, None),
        ("None", None, None),
        ("c. 1804", None, None),
        ("1804-", None, None),
        ("1804/", None, None),
        ("/1808", None, None),
        ("1804-1806-1808", None, None),
        ("1804/1806/1808", None, None),
        ("1804-08", None, None),
        ("804-808", None, None),
        # Anything after a full date is ignored, as it is for a plain date.
        ("1804-03-01-1808-12-22", MusicDate(1804, 3, 1), "1804-03-01"),
        # A range cannot end before it starts.
        ("1808-1804", None, None),
        ("1804-03-02/1804-03-01", None, None),
        ("1804-03-01/1804", None, None),
    ],
)
def test_parse_date_range(
    value: str | None,
    expected: MusicDate | MusicDateRange | None,
    formatted: str | None,
) -> None:
    parsed = MusicDateRange.parse(value)
    assert parsed == expected
    if parsed is not None:
        assert str(parsed) == formatted
        # The canonical format parses back into the same value.
        assert MusicDateRange.parse(formatted) == expected


def test_date_range_parts() -> None:
    span = MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808))
    assert (span.year, span.month, span.day) == (1804, 3, 1)
    assert (span.end.year, span.end.month, span.end.day) == (1808, None, None)
    # A plain date is never a range.
    assert MusicDate.parse("1804-1808") is None
    assert MusicDate.parse("1804/1808") is None


def test_parse_date_number() -> None:
    """An unquoted year in an edited TOML file is a number."""
    for parse in [MusicDate.parse, MusicDateRange.parse]:
        assert parse(2021) == MusicDate(2021)
        assert parse(2021.0) == MusicDate(2021)
        # Zero is how an absent year is written, as TOML has no null.
        assert parse(0) is None
        # A number that is not a year is an error, and not an absent date that would clear the tag.
        for invalid in [float("nan"), float("inf"), float("-inf")]:
            with pytest.raises((ArithmeticError, TypeError, ValueError)):
                parse(invalid)


def test_split_tag() -> None:
    def split(x: str) -> list[str]:
        return [a.name for a in parse_artist_string(x).main]

    assert split(r"a \\ b") == ["a", "b"]
    assert split(r"a \ b") == [r"a \ b"]
    assert split("a;b") == ["a", "b"]
    assert split("a; b") == ["a", "b"]
    assert split("a vs. b") == ["a", "b"]
    assert split("a / b") == ["a", "b"]


def test_parse_artist_string() -> None:
    assert parse_artist_string("A;B feat. C;D") == ArtistMapping(
        main=[Artist("A"), Artist("B")],
        guest=[Artist("C"), Artist("D")],
    )
    assert parse_artist_string("A pres. C;D") == ArtistMapping(
        djmixer=[Artist("A")],
        main=[Artist("C"), Artist("D")],
    )
    assert parse_artist_string("A performed by C;D") == ArtistMapping(
        composer=[Artist("A")],
        main=[Artist("C"), Artist("D")],
    )
    assert parse_artist_string("A pres. B;C feat. D;E") == ArtistMapping(
        djmixer=[Artist("A")],
        main=[Artist("B"), Artist("C")],
        guest=[Artist("D"), Artist("E")],
    )
    # Test the deduplication handling.
    assert parse_artist_string("A pres. B", dj="A") == ArtistMapping(
        djmixer=[Artist("A")],
        main=[Artist("B")],
    )


def test_format_artist_string() -> None:
    assert (
        format_artist_string(
            ArtistMapping(
                main=[Artist("A"), Artist("B")],
                guest=[Artist("C"), Artist("D")],
            )
        )
        == "A;B feat. C;D"
    )
    assert format_artist_string(ArtistMapping(djmixer=[Artist("A")], main=[Artist("C"), Artist("D")])) == "A pres. C;D"
    assert (
        format_artist_string(ArtistMapping(composer=[Artist("A")], main=[Artist("C"), Artist("D")]))
        == "A performed by C;D"
    )
    assert (
        format_artist_string(
            ArtistMapping(
                djmixer=[Artist("A")],
                main=[Artist("B"), Artist("C")],
                guest=[Artist("D"), Artist("E")],
            )
        )
        == "A pres. B;C feat. D;E"
    )


@no_type_check
def embed_art(path: Path, data: bytes, picture_type: int = 3) -> None:
    """Embed an image into an audio file, in addition to the images that are already embedded."""
    m = mutagen.File(path)
    assert m is not None
    if path.suffix == ".mp3":
        desc = str(len(m.tags.getall("APIC")))
        m.tags.add(mutagen.id3.APIC(encoding=3, mime="image/jpeg", type=picture_type, desc=desc, data=data))
    elif path.suffix == ".m4a":
        m.tags["covr"] = [*m.tags.get("covr", []), mutagen.mp4.MP4Cover(data)]
    else:
        pic = mutagen.flac.Picture()
        pic.type = picture_type
        pic.mime = "image/jpeg"
        pic.data = data
        if path.suffix == ".flac":
            m.add_picture(pic)
        else:
            encoded = base64.b64encode(pic.write()).decode("ascii")
            m.tags["metadata_block_picture"] = [*m.tags.get("metadata_block_picture", []), encoded]
    m.save()


@pytest.mark.parametrize(
    "filename",
    ["track1.flac", "track2.m4a", "track3.mp3", "track4.vorbis.ogg", "track5.opus.ogg"],
)
def test_embedded_arts(isolated_dir: Path, filename: str) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    # Some of the test files come with an embedded image.
    remove_embedded_arts(fpath, read_embedded_arts(fpath))
    assert read_embedded_arts(fpath) == []
    assert not remove_embedded_arts(fpath, [b"front"])

    # MP4 has no picture types: the first image is the cover.
    first, second = (b"front", b"back") if filename.endswith(".m4a") else (b"back", b"front")
    embed_art(fpath, first, picture_type=3 if first == b"front" else 4)
    embed_art(fpath, second, picture_type=3 if second == b"front" else 4)
    assert read_embedded_arts(fpath) == [b"front", b"back"]

    assert not remove_embedded_arts(fpath, [b"other"])
    assert remove_embedded_arts(fpath, [b"front"])
    assert read_embedded_arts(fpath) == [b"back"]
    assert remove_embedded_arts(fpath, [b"back"])
    assert read_embedded_arts(fpath) == []
    # The other tags are untouched.
    assert AudioTags.from_file(fpath).releasetitle == "A Cool Album"


@pytest.mark.parametrize(
    ("filename", "aliases"),
    [
        ("track1.flac", {"year": "1990", "originalyear": "1990"}),
        (
            "track2.m4a",
            {"----:com.apple.iTunes:ORIGINALDATE": b"1990-02-05", "----:com.apple.iTunes:ORIGINALYEAR": b"1990"},
        ),
        ("track3.mp3", {"TYER": "1990", "TORY": "1990"}),
        ("track4.vorbis.ogg", {"year": "1990", "originalyear": "1990"}),
        ("track5.opus.ogg", {"year": "1990", "originalyear": "1990"}),
    ],
)
def test_flush_cleared_dates_stay_cleared(
    config: Config,
    isolated_dir: Path,
    filename: str,
    aliases: dict[str, Any],
) -> None:
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    af.originaldate = MusicDate(1990, 2, 5)
    af.flush(config)

    # Another tagger wrote the dates to the other tags that we read them from.
    m = mutagen.File(fpath)  # type: ignore
    for key, value in aliases.items():
        if filename.endswith(".mp3"):
            m.tags.add(getattr(mutagen.id3, key)(text=value))
        else:
            m.tags[key] = value
    m.save()

    # Clearing the dates clears them from those tags too, so that they do not come back.
    af = AudioTags.from_file(fpath)
    assert af.releasedate == MusicDate(1990, 2, 5)
    assert af.originaldate == MusicDate(1990, 2, 5)
    af.releasedate = None
    af.originaldate = None
    af.flush(config)
    af = AudioTags.from_file(fpath)
    assert af.releasedate is None
    assert af.originaldate is None
    tags = mutagen.File(fpath).tags  # type: ignore
    assert [k for k in aliases if k in tags] == []


def _mutagen_title(fpath: Path) -> str:
    m = mutagen.File(fpath)  # type: ignore[attr-defined]
    assert m is not None
    if isinstance(m, mutagen.flac.FLAC):
        return str(m["title"][0])
    if isinstance(m, mutagen.mp4.MP4):
        return str(m["\xa9nam"][0])
    return str(m["TIT2"].text[0])


@pytest.mark.parametrize("filename", ["track1.flac", "track2.m4a", "track3.mp3"])
def test_flush_writes_in_place(config: Config, isolated_dir: Path, filename: str) -> None:
    """
    Test that a flush writes the tags into the padding of the file, instead of rewriting the file,
    and that the files that it writes that way are well-formed to mutagen.
    """
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    duration = mutagen.File(fpath).info.length  # type: ignore[attr-defined]

    def flush_title(title: str) -> int:
        af = AudioTags.from_file(fpath)
        af.tracktitle = title
        af.flush(config)
        # Our read, the read of another library, and the audio all survive the write.
        assert AudioTags.from_file(fpath) == af
        assert _mutagen_title(fpath) == title
        assert mutagen.File(fpath).info.length == duration  # type: ignore[attr-defined]
        return fpath.stat().st_size

    # The first write may rewrite the file, which leaves padding behind the tags.
    size = flush_title("Title")
    # Tags that grow and shrink within the padding leave the size of the file alone. Each length
    # leaves a different amount of padding, including amounts that are too small to be padding.
    for n in range(48):
        assert flush_title("a" * n + "b") == size
    assert flush_title("Title") == size

    # Tags that outgrow the padding grow the file, and leave new padding for the next writes.
    large = flush_title("c" * 50_000)
    assert large > size + 50_000
    assert flush_title("c" * 50_100) == large
    assert flush_title("Title") == large


@no_type_check
def test_flush_in_place_file_layouts(config: Config, isolated_dir: Path) -> None:
    """Test that a flush handles the files that have no space for the tags where we look for it."""

    def flush_twice(fpath: Path) -> None:
        for title in ["First", "Second Title"]:
            af = AudioTags.from_file(fpath)
            af.tracktitle = title
            af.flush(config)
            assert AudioTags.from_file(fpath).tracktitle == title
            assert _mutagen_title(fpath) == title

    # An MP3 file without tags.
    fpath = isolated_dir / "untagged.mp3"
    shutil.copyfile(TEST_TAGGER / "track3.mp3", fpath)
    mutagen.id3.ID3(fpath).delete()
    untagged = fpath.read_bytes()
    flush_twice(fpath)

    # An MP3 file without tags, whose audio starts behind padding. It is read as what its extension
    # says it is.
    fpath = isolated_dir / "zeros.mp3"
    fpath.write_bytes(bytes(4096) + untagged)
    assert AudioTags.from_file(fpath).tracktitle is None

    # An MP3 file with an ID3v1 tag behind the audio, which is written along with the ID3v2 tag.
    fpath = isolated_dir / "v1.mp3"
    shutil.copyfile(TEST_TAGGER / "track3.mp3", fpath)
    mutagen.id3.ID3(fpath).save(v1=2)
    flush_twice(fpath)
    assert fpath.read_bytes()[-128:].startswith(b"TAGSecond Title\x00")

    # A FLAC file without padding, and one whose only metadata is the stream info.
    fpath = isolated_dir / "unpadded.flac"
    shutil.copyfile(TEST_TAGGER / "track1.flac", fpath)
    mutagen.flac.FLAC(fpath).save(padding=lambda _: 0)
    flush_twice(fpath)
    fpath = isolated_dir / "untagged.flac"
    shutil.copyfile(TEST_TAGGER / "track1.flac", fpath)
    m = mutagen.flac.FLAC(fpath)
    m.delete()
    m.clear_pictures()
    m.save(padding=lambda _: 0)
    flush_twice(fpath)

    # A FLAC file with an ID3v2 tag in front of it, which stays there. The tag has the FLAC marker in
    # its text.
    fpath = isolated_dir / "id3.flac"
    shutil.copyfile(TEST_TAGGER / "track1.flac", fpath)
    id3 = mutagen.id3.ID3()
    id3.add(mutagen.id3.TIT2(encoding=3, text="ID3 fLaC Title"))
    header = isolated_dir / "id3.header"
    header.touch()
    id3.save(header, padding=lambda _: 0)
    fpath.write_bytes(header.read_bytes() + fpath.read_bytes())
    for title in ["First", "Second Title"]:
        af = AudioTags.from_file(fpath)
        af.tracktitle = title
        af.flush(config)
        assert AudioTags.from_file(fpath) == af
        assert fpath.read_bytes().startswith(header.read_bytes() + b"fLaC")

    # An M4A file without padding, and one without tags.
    fpath = isolated_dir / "unpadded.m4a"
    shutil.copyfile(TEST_TAGGER / "track2.m4a", fpath)
    mutagen.mp4.MP4(fpath).save(padding=lambda _: 0)
    flush_twice(fpath)
    fpath = isolated_dir / "untagged.m4a"
    shutil.copyfile(TEST_TAGGER / "track2.m4a", fpath)
    mutagen.mp4.MP4(fpath).delete()
    flush_twice(fpath)


@pytest.mark.parametrize("filename", ["track1.flac", "track2.m4a", "track3.mp3"])
def test_read_large_tags(config: Config, isolated_dir: Path, filename: str) -> None:
    """Test that tags which are larger than the part of the file that we read first are read."""
    fpath = isolated_dir / filename
    shutil.copyfile(TEST_TAGGER / filename, fpath)
    af = AudioTags.from_file(fpath)
    af.tracktitle = "t" * 300_000
    af.genre = ["g" * 300_000, "Last Genre"]
    af.flush(config)

    assert AudioTags.from_file(fpath) == af
    assert _mutagen_title(fpath) == "t" * 300_000
