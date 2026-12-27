"""
A side-by-side comparison of the two implementations of the audiotags module: the Python one, which
reads and writes tags with mutagen, and the Rust one, which does so with lofty.

An implementation is selected when `music` is imported, so the two cannot run in one process. Each
one runs the same operations over the same corpus of audio files in a process of its own, and
reports what it observed. The tests compare the reports, and then let the implementation under test
loose on the files that the other one flushed.

The corpus is every tag layout that we know to exist in the wild, written with mutagen onto the
files in `testdata/Tagger`.
"""

import base64
import dataclasses
import fcntl
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
from collections.abc import Callable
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
    read_audio_file_state,
    read_embedded_arts,
    remove_embedded_arts,
)
from music.common import IMPLEMENTATION, Artist, ArtistMapping, MusicExpectedError
from music.config import Config

FLAC = "track1.flac"
M4A = "track2.m4a"
MP3 = "track3.mp3"
VORBIS = "track4.vorbis.ogg"
OPUS = "track5.opus.ogg"
VORBIS_COMMENT_FILES = [FLAC, VORBIS, OPUS]
ALL_FILES = [FLAC, M4A, MP3, VORBIS, OPUS]

# Larger than the 16 MiB that lofty allocates for one item by default.
LARGE_ART = bytes(range(256)) * (17 * 1024 * 1024 // 256)


@no_type_check
def _id3_frame(key: str, text: list[str], encoding: int = 3) -> Any:
    if key.startswith("TXXX:"):
        return mutagen.id3.TXXX(encoding=encoding, desc=key.removeprefix("TXXX:"), text=text)
    return getattr(mutagen.id3, key)(encoding=encoding, text=text)


@no_type_check
def _set_id3(
    frames: dict[str, list[str]], *, encoding: int = 3, version: int = 4, v1: int = 0
) -> Callable[[Path], None]:
    """Replace the given frames. An empty list of values deletes a frame."""

    def mutate(p: Path) -> None:
        m = mutagen.File(p)
        assert m is not None
        if m.tags is None:
            m.add_tags()
        for key, text in frames.items():
            m.tags.delall(key)
            if text:
                m.tags.add(_id3_frame(key, text, encoding))
        m.save(v2_version=version, v1=v1, v23_sep=None if version == 4 else "/")

    return mutate


@no_type_check
def _id3_people(frame: str, people: list[list[str]], *, version: int = 4) -> Callable[[Path], None]:
    def mutate(p: Path) -> None:
        m = mutagen.File(p)
        assert m is not None
        for key in ["TPE1", "TIPL", "IPLS"]:
            m.tags.delall(key)
        m.tags.add(mutagen.id3.TPE1(encoding=3, text=["Main"]))
        m.tags.add(getattr(mutagen.id3, frame)(encoding=3, people=people))
        m.save(v2_version=version)

    return mutate


def _non_iso_id3_date(p: Path) -> None:
    _set_id3({"TDRC": ["2020-05-17"]}, encoding=0)(p)
    # Mutagen only writes ISO 8601 dates.
    data = p.read_bytes()
    assert data.count(b"2020-05-17") == 1
    p.write_bytes(data.replace(b"2020-05-17", b"2020/05/17"))


@no_type_check
def _id3v1_only(p: Path) -> None:
    _set_id3({"TIT2": ["From ID3v1"], "TCON": ["Rock"], "TDRC": ["1999"]}, v1=2)(p)
    mutagen.id3.delete(p, delete_v1=False, delete_v2=True)


def _id3v1_comment(p: Path) -> None:
    """A comment that takes the place of the track number in an ID3v1 tag, and that is in no other tag."""
    _id3v1_only(p)
    data = p.read_bytes()
    assert data[-128:-125] == b"TAG"
    comment = b"A comment of 29 characters..."
    assert len(comment) == 29
    p.write_bytes(data[:-31] + comment + b"\x00" + data[-1:])


@no_type_check
def _set_mp4(atoms: dict[str, Any]) -> Callable[[Path], None]:
    """Replace the given atoms. Strings are stored as freeform atoms are: as bytes. None deletes."""

    def mutate(p: Path) -> None:
        m = mutagen.File(p)
        assert m is not None
        if m.tags is None:
            m.add_tags()
        for key, value in atoms.items():
            if value is None:
                m.tags.pop(key, None)
            elif key.startswith("----"):
                m.tags[key] = [v.encode() for v in value]
            else:
                m.tags[key] = value
        m.save()

    return mutate


@no_type_check
def _implicit_mp4_text(p: Path) -> None:
    _set_mp4({"\xa9nam": ["Implicit Title"], "\xa9alb": ["Implicit Album"]})(p)
    # Mutagen marks the text that it writes as UTF-8. Other taggers leave the type of a value out.
    data = p.read_bytes()
    for text in [b"Implicit Title", b"Implicit Album"]:
        typed = b"data" + bytes([0, 0, 0, 1, 0, 0, 0, 0]) + text
        assert data.count(typed) == 1
        data = data.replace(typed, b"data" + bytes(8) + text)
    p.write_bytes(data)


@no_type_check
def _set_vorbis(comments: list[tuple[str, str | None]], *, keep_case: bool = False) -> Callable[[Path], None]:
    """Replace the given comments. None deletes. A key given more than once gets multiple values."""

    def mutate(p: Path) -> None:
        m = mutagen.File(p)
        assert m is not None
        if m.tags is None:
            m.add_tags()
        for key in {k.lower() for k, _ in comments}:
            if key in m.tags:
                del m.tags[key]
        for key, value in comments:
            if value is not None:
                # Appending to the tags keeps the case of the key, which assigning to a key does not.
                m.tags.append((key if keep_case else key.lower(), value))
        m.save()

    return mutate


@no_type_check
def _delete_tags(p: Path) -> None:
    m = mutagen.File(p)
    assert m is not None
    m.delete()
    if isinstance(m, mutagen.flac.FLAC):
        m.clear_pictures()
        m.save()


@no_type_check
def _embed_arts(*arts: tuple[bytes, int]) -> Callable[[Path], None]:
    """Embed images of the given picture types, after the images that are already embedded."""

    def mutate(p: Path) -> None:
        m = mutagen.File(p)
        assert m is not None
        for i, (data, picture_type) in enumerate(arts):
            if p.suffix == ".mp3":
                desc = f"new {i}"
                m.tags.add(mutagen.id3.APIC(encoding=3, mime="image/jpeg", type=picture_type, desc=desc, data=data))
            elif p.suffix == ".m4a":
                m.tags["covr"] = [*m.tags.get("covr", []), mutagen.mp4.MP4Cover(data)]
            else:
                pic = mutagen.flac.Picture()
                pic.type = picture_type
                pic.mime = "image/jpeg"
                pic.data = data
                if p.suffix == ".flac":
                    m.add_picture(pic)
                else:
                    encoded = base64.b64encode(pic.write()).decode("ascii")
                    m.tags["metadata_block_picture"] = [*m.tags.get("metadata_block_picture", []), encoded]
        m.save()

    return mutate


@no_type_check
def _prepend_id3(p: Path) -> None:
    tag = mutagen.id3.ID3()
    tag.add(mutagen.id3.TIT2(encoding=3, text=["From a prepended ID3 tag"]))
    tag.save(p)


def _all_of(*mutations: Callable[[Path], None]) -> Callable[[Path], None]:
    def mutate(p: Path) -> None:
        for mutation in mutations:
            mutation(p)

    return mutate


VORBIS_COMMENT_CASES: dict[str, Callable[[Path], None]] = {
    "no tags": _delete_tags,
    "uppercase keys": _set_vorbis(
        [("TITLE", "Loud Title"), ("ALBUM", "Loud Album"), ("ARTIST", "Loud Artist"), ("DATE", "1990-02-05")],
        keep_case=True,
    ),
    "keys in two cases": _set_vorbis([("Title", "First"), ("TITLE", "Second"), ("title", "Third")], keep_case=True),
    "number with total": _set_vorbis([("tracknumber", "3/12"), ("discnumber", "1/2")]),
    "totals": _set_vorbis([("tracktotal", "12"), ("disctotal", "2"), ("TRACKTOTAL", "13")], keep_case=True),
    "multiple values": _set_vorbis([
        ("artist", "A"),
        ("artist", "B"),
        ("genre", "House"),
        ("genre", "Techno; Trance"),
        ("label", "L1"),
        ("label", "L2"),
    ]),
    "multiple numbers": _set_vorbis([("tracknumber", "8"), ("tracknumber", "9")]),
    "fallback dates": _set_vorbis([("date", None), ("year", "1987"), ("originaldate", None), ("originalyear", "1985")]),
    "shadowed fallback dates": _set_vorbis([("date", "2001"), ("year", "1987"), ("originalyear", "1985")]),
    "fallback labels": _set_vorbis([("label", None), ("organization", "Org"), ("recordlabel", "Rec")]),
    "empty label and fallback label": _set_vorbis([("label", ""), ("organization", "Org")]),
    "empty values": _set_vorbis([("title", ""), ("album", ""), ("edition", ""), ("catalognumber", ""), ("media", "")]),
    "empty and nonempty values": _set_vorbis([
        ("genre", ""),
        ("genre", "House"),
        ("descriptor", ""),
        ("descriptor", ""),
    ]),
    "unset dates": _set_vorbis([("date", "None"), ("originaldate", "None"), ("compositiondate", "None")]),
    "unparseable date": _set_vorbis([("date", "sometime in 1990")]),
    "composition date range": _set_vorbis([("compositiondate", "1780/1790-03")]),
    "roles": _set_vorbis([
        ("artist", "Main"),
        ("remixer", "Remixer"),
        ("producer", "Producer"),
        ("composer", "Composer"),
        ("conductor", "Conductor"),
        ("djmixer", "DJ"),
    ]),
    "roles in artist": _set_vorbis([
        ("artist", "DJ pres. Composer performed by Main under. Conductor feat. Guest remixed by R produced by P")
    ]),
    "release types": _set_vorbis([("releasetype", "EP"), ("releasetype", "single")]),
    "unknown release type": _set_vorbis([("releasetype", "bananas")]),
    "decomposed unicode": _set_vorbis([("title", "Cafe\u0301"), ("artist", "Bjo\u0308rk")]),
    "unmanaged tags": _set_vorbis(
        [("comment", "Hello"), ("REPLAYGAIN_TRACK_GAIN", "-3.2 dB"), ("lyrics", "")], keep_case=True
    ),
    "front cover last": _embed_arts((b"back", 4), (b"front", 3), (b"other", 0)),
}

CASES: dict[str, dict[str, Callable[[Path], None]]] = {
    FLAC: {**VORBIS_COMMENT_CASES, "prepended id3": _prepend_id3},
    VORBIS: VORBIS_COMMENT_CASES,
    # A FLAC file cannot hold an image this large, and an Ogg Vorbis file stores it like an Opus file.
    OPUS: {**VORBIS_COMMENT_CASES, "large art": _embed_arts((LARGE_ART, 3))},
    MP3: {
        "no tags": _delete_tags,
        "id3v2.3": _set_id3({}, version=3),
        "id3v2.3 multiple values": _set_id3({"TPE1": ["A", "B"], "TCON": ["House", "Techno"]}, version=3),
        "id3v2.3 dates": _set_id3({"TDRC": ["1990-02-05"], "TDOR": ["1985"]}, version=3),
        "id3v2.3 date frames in id3v2.4": _set_id3({
            "TDRC": [],
            "TDOR": [],
            "TYER": ["1990"],
            "TDAT": ["0502"],
            "TORY": ["1985"],
        }),
        "id3v2.3 date frames shadowed": _set_id3({"TDRC": ["2001"], "TYER": ["1990"], "TORY": ["1985"]}),
        "id3v2.4 multiple values": _set_id3({
            "TPE1": ["A", "B"],
            "TCON": ["House", "Techno; Trance"],
            "TPUB": ["L1", "L2"],
            "TXXX:DESCRIPTOR": ["x", "y"],
        }),
        "latin1": _set_id3(
            {"TIT2": ["Latin"], "TALB": ["Album"], "TPE1": ["Artist"], "TXXX:EDITION": ["Ed"]}, encoding=0
        ),
        "utf16": _set_id3(
            {"TIT2": ["Sixteen"], "TALB": ["Album"], "TPE1": ["Artist"], "TXXX:EDITION": ["Ed"]}, encoding=1
        ),
        "utf16be": _set_id3({"TIT2": ["Sixteen"], "TALB": ["Album"]}, encoding=2),
        "number with total": _set_id3({"TRCK": ["3/12"], "TPOS": ["1/2"]}),
        "number without total": _set_id3({"TRCK": ["3"], "TPOS": []}),
        "empty values": _set_id3({
            "TIT2": [""],
            "TALB": [""],
            "TXXX:EDITION": [""],
            "TMED": [""],
            "TXXX:CATALOGNUMBER": [""],
        }),
        "empty and nonempty values": _set_id3({"TCON": ["", "House"], "TXXX:DESCRIPTOR": ["", ""]}),
        "unset dates": _set_id3({"TXXX:COMPOSITIONDATE": ["None"], "TDRC": [], "TDOR": []}),
        "non-ISO date": _non_iso_id3_date,
        "date with time": _set_id3({"TDRC": ["1990-02-05 10:11:12"]}),
        "composition date range": _set_id3({"TXXX:COMPOSITIONDATE": ["1780/1790-03"]}),
        "numeric genres": _set_id3({"TCON": ["(17)", "(4)Eurodisco", "52", "House"]}),
        "role frames": _set_id3({"TPE1": ["Main"], "TPE4": ["Remixer"], "TCOM": ["Composer"], "TPE3": ["Conductor"]}),
        "involved people": _id3_people(
            "TIPL", [["producer", "P1"], ["DJ-mix", "DJ"], ["Producer", "P2"], ["engineer", "E"]]
        ),
        "id3v2.3 involved people": _id3_people("IPLS", [["producer", "P1"], ["DJ-mix", "DJ"]], version=3),
        "roles in artist": _set_id3({
            "TPE1": ["DJ pres. Composer performed by Main under. Conductor feat. Guest remixed by R produced by P"]
        }),
        "id3v2.3 involved people in id3v2.4": _id3_people("IPLS", [["producer", "P1"], ["DJ-mix", "DJ"]]),
        "musicbrainz release type": _set_id3({"TXXX:RELEASETYPE": [], "TXXX:MusicBrainz Album Type": ["EP"]}),
        "unknown release type": _set_id3({"TXXX:RELEASETYPE": ["bananas"]}),
        "decomposed unicode": _set_id3({"TIT2": ["Cafe\u0301"], "TPE1": ["Bjo\u0308rk"]}),
        "unmanaged frames": _set_id3({"TXXX:replaygain_track_gain": ["-3.2 dB"], "TBPM": ["120"], "TSRC": [""]}),
        "id3v1 and id3v2": _set_id3({"TIT2": ["In Both"]}, v1=2),
        "id3v1 fills in id3v2": _all_of(
            _set_id3({"TIT2": ["In Both"], "TCON": ["Rock"]}, v1=2), _set_id3({"TIT2": []}, v1=1)
        ),
        "id3v1 only": _id3v1_only,
        "id3v1 comment": _id3v1_comment,
        "front cover last": _embed_arts((b"back", 4), (b"front", 3), (b"other", 0)),
        "large art": _embed_arts((LARGE_ART, 3)),
    },
    M4A: {
        "no tags": _delete_tags,
        "legacy original date": _set_mp4({
            "----:net.sunsetglow.rose:ORIGINALDATE": None,
            "----:com.apple.iTunes:ORIGINALDATE": ["1985-01-02"],
        }),
        "legacy original year": _set_mp4({
            "----:net.sunsetglow.rose:ORIGINALDATE": None,
            "----:com.apple.iTunes:ORIGINALYEAR": ["1985"],
        }),
        "shadowed legacy original date": _set_mp4({
            "----:net.sunsetglow.rose:ORIGINALDATE": ["2001"],
            "----:com.apple.iTunes:ORIGINALYEAR": ["1985"],
        }),
        "musicbrainz release type": _set_mp4({
            "----:com.apple.iTunes:RELEASETYPE": None,
            "----:com.apple.iTunes:MusicBrainz Album Type": ["EP"],
        }),
        "unknown release type": _set_mp4({"----:com.apple.iTunes:RELEASETYPE": ["bananas"]}),
        "number and total": _set_mp4({"trkn": [(3, 12)], "disk": [(1, 2)]}),
        "number without total": _set_mp4({"trkn": [(3, 0)], "disk": [(1, 0)]}),
        "no numbers": _set_mp4({"trkn": None, "disk": None}),
        "multiple values": _set_mp4({
            "\xa9ART": ["A", "B"],
            "\xa9gen": ["House", "Techno; Trance"],
            "----:com.apple.iTunes:LABEL": ["L1", "L2"],
            "----:net.sunsetglow.rose:DESCRIPTOR": ["x", "y"],
        }),
        "empty values": _set_mp4({
            "\xa9nam": [""],
            "\xa9alb": [""],
            "----:net.sunsetglow.rose:EDITION": [""],
            "----:com.apple.iTunes:MEDIA": [""],
        }),
        "empty and nonempty values": _set_mp4({
            "\xa9gen": ["", "House"],
            "----:net.sunsetglow.rose:DESCRIPTOR": ["", ""],
        }),
        "unset dates": _set_mp4({
            "\xa9day": ["None"],
            "----:net.sunsetglow.rose:ORIGINALDATE": ["None"],
            "----:net.sunsetglow.rose:COMPOSITIONDATE": ["None"],
        }),
        "unparseable date": _set_mp4({"\xa9day": ["sometime in 1990"]}),
        "composition date range": _set_mp4({"----:net.sunsetglow.rose:COMPOSITIONDATE": ["1780/1790-03"]}),
        "roles": _set_mp4({
            "\xa9ART": ["Main"],
            "----:com.apple.iTunes:REMIXER": ["Remixer"],
            "----:com.apple.iTunes:PRODUCER": ["Producer"],
            "\xa9wrt": ["Composer"],
            "----:com.apple.iTunes:CONDUCTOR": ["Conductor"],
            "----:com.apple.iTunes:DJMIXER": ["DJ"],
        }),
        "roles in artist": _set_mp4({
            "\xa9ART": ["DJ pres. Composer performed by Main under. Conductor feat. Guest remixed by R produced by P"]
        }),
        "decomposed unicode": _set_mp4({"\xa9nam": ["Cafe\u0301"], "\xa9ART": ["Bjo\u0308rk"]}),
        "unmanaged atoms": _set_mp4({
            "\xa9cmt": ["Hello"],
            "tmpo": [120],
            "cpil": True,
            "----:com.apple.iTunes:replaygain_track_gain": ["-3.2 dB"],
        }),
        "implicit text": _implicit_mp4_text,
        "more arts": _embed_arts((b"second", 3), (b"third", 3)),
        "large art": _embed_arts((LARGE_ART, 3)),
    },
}

ALL_CASES = [(filename, "as is") for filename in ALL_FILES] + [
    (filename, case) for filename, cases in CASES.items() for case in cases
]


def _case_path(directory: Path, filename: str, case: str) -> Path:
    return directory / f"{case.replace(' ', '-')}.{filename}"


def _ogg_packets(data: bytes) -> list[bytes]:
    packets = []
    segments = []
    i = 0
    while i < len(data):
        assert data[i : i + 4] == b"OggS"
        nsegments = data[i + 26]
        lacing = data[i + 27 : i + 27 + nsegments]
        i += 27 + nsegments
        for size in lacing:
            segments.append(data[i : i + size])
            i += size
            if size < 255:
                packets.append(b"".join(segments))
                segments = []
    return packets


def audio_stream(p: Path) -> str:
    """A hash of everything in an audio file that is not a tag: the audio and how to decode it."""
    data = p.read_bytes()
    if data[:3] == b"ID3":
        size = data[6] << 21 | data[7] << 14 | data[8] << 7 | data[9]
        data = data[10 + size :]
    if p.suffix == ".mp3":
        if data[-128:-125] == b"TAG":
            data = data[:-128]
        # The padding that follows a tag.
        stream = data.lstrip(b"\x00")
    elif p.suffix == ".flac":
        assert data[:4] == b"fLaC"
        i = 4
        streaminfo = b""
        last = False
        while not last:
            last = bool(data[i] & 0x80)
            size = int.from_bytes(data[i + 1 : i + 4], "big")
            if data[i] & 0x7F == 0:
                streaminfo = data[i + 4 : i + 4 + size]
            i += 4 + size
        stream = streaminfo + data[i:]
    elif p.suffix == ".m4a":
        stream = b""
        i = 0
        while i < len(data):
            size, kind = struct.unpack(">I4s", data[i : i + 8])
            if kind == b"mdat":
                stream += data[i + 8 : i + size]
            i += size
    else:
        packets = _ogg_packets(data)
        # The second packet is the comment header.
        stream = b"".join([packets[0], *packets[2:]])
    assert stream
    return hashlib.sha256(stream).hexdigest()


def _digest(arts: list[bytes]) -> list[str]:
    return [art.decode() if len(art) < 16 else f"{len(art)} bytes {hashlib.sha256(art).hexdigest()}" for art in arts]


def _tags_report(tags: AudioTags) -> dict[str, Any]:
    report = dataclasses.asdict(tags)
    for key in ["releasedate", "originaldate", "compositiondate"]:
        report[key] = repr(getattr(tags, key))
    del report["path"]
    return report


def _flush_is_noop(c: Config, p: Path) -> bool:
    """Whether flushing the tags that a file has leaves the file alone."""
    before = (p.read_bytes(), p.stat().st_mtime_ns)
    AudioTags.from_file(p).flush(c)
    return before == (p.read_bytes(), p.stat().st_mtime_ns)


def observe(c: Config, p: Path) -> dict[str, Any]:
    """Run every operation of the audiotags module on a file, and report what the outcomes were."""
    original = p.read_bytes()
    original_audio = audio_stream(p)
    try:
        state = read_audio_file_state(c, p)
    except MusicExpectedError as e:
        return {"error": type(e).__name__}
    report: dict[str, Any] = {
        "tags": _tags_report(state.tags),
        "from_file": _tags_report(AudioTags.from_file(p)),
        "needs_tag_flush": state.needs_tag_flush,
        "has_embedded_art": state.has_embedded_art,
        "embedded_arts": _digest(read_embedded_arts(p)),
        "reading_modifies_file": p.read_bytes() != original,
    }

    # Flush the tags as they are.
    state.tags.flush(c)
    report["flush_modifies_file"] = p.read_bytes() != original
    flushed = read_audio_file_state(c, p)
    report["flushed_tags"] = _tags_report(flushed.tags)
    report["flushed_needs_tag_flush"] = flushed.needs_tag_flush
    report["flushed_embedded_arts"] = _digest(read_embedded_arts(p))
    report["second_flush_is_noop"] = _flush_is_noop(c, p)
    report["flush_keeps_audio"] = audio_stream(p) == original_audio
    shutil.copyfile(p, p.with_name(f"flushed.{p.name}"))

    # Change and clear tags.
    tags = AudioTags.from_file(p)
    tags.tracktitle = "Edited Títle"
    tags.tracknumber = "7"
    tags.discnumber = "2"
    tags.releasetitle = None
    tags.releasetype = "EP"
    tags.releasedate = MusicDate(2001, 2, 3)
    tags.originaldate = None
    tags.compositiondate = MusicDateRange(MusicDate(1780), MusicDate(1790, 3))
    tags.genre = ["Deep House", "Ambient"]
    tags.secondarygenre = []
    tags.label = []
    tags.edition = "Deluxe"
    tags.catalognumber = None
    tags.trackartists = ArtistMapping(
        main=[Artist("Main A"), Artist("Main B")],
        guest=[Artist("Guest")],
        remixer=[Artist("Remixer")],
        producer=[Artist("Producer")],
        composer=[Artist("Composer")],
        conductor=[Artist("Conductor")],
        djmixer=[Artist("DJ")],
    )
    tags.releaseartists = ArtistMapping()
    tags.flush(c)
    edited = read_audio_file_state(c, p)
    report["edited_tags"] = _tags_report(edited.tags)
    report["edited_needs_tag_flush"] = edited.needs_tag_flush
    report["edited_embedded_arts"] = _digest(read_embedded_arts(p))
    report["edited_second_flush_is_noop"] = _flush_is_noop(c, p)
    report["edit_keeps_audio"] = audio_stream(p) == original_audio
    shutil.copyfile(p, p.with_name(f"edited.{p.name}"))

    # Remove the embedded images, one at a time.
    arts = read_embedded_arts(p)
    report["removals"] = []
    for art in [b"not embedded", *arts]:
        modified = remove_embedded_arts(p, [art])
        report["removals"].append([modified, _digest(read_embedded_arts(p))])
    report["removed_tags"] = _tags_report(AudioTags.from_file(p))
    report["removal_keeps_audio"] = audio_stream(p) == original_audio
    return report


def _observe_all(c: Config, directory: Path) -> dict[str, Any]:
    return {f"{filename}: {case}": observe(c, _case_path(directory, filename, case)) for filename, case in ALL_CASES}


@dataclasses.dataclass
class Observations:
    # The directories of files that each implementation worked on. Next to each file are the copies
    # of it that the implementation flushed (`flushed.{name}`) and edited (`edited.{name}`).
    directories: dict[str, Path]
    reports: dict[str, dict[str, Any]]


@pytest.fixture(scope="session")
def observations(tmp_path_factory: pytest.TempPathFactory, worker_id: str) -> Observations:
    # The test processes of a parallel run share one set of observations, which the first of them
    # to get here makes.
    root = tmp_path_factory.getbasetemp()
    if worker_id != "master":
        root = root.parent
    root /= "audiotags-differential"
    root.mkdir(exist_ok=True)
    with (root / "lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (root / "reports.json").exists():
            _make_observations(root)
    with (root / "reports.json").open() as fp:
        reports = json.load(fp)
    return Observations(
        directories={implementation: root / implementation for implementation in reports}, reports=reports
    )


def _make_observations(root: Path) -> None:
    # Another test process may have failed partway through.
    for directory in ["corpus", "python", "rust"]:
        shutil.rmtree(root / directory, ignore_errors=True)
    corpus = root / "corpus"
    corpus.mkdir()
    for filename, case in ALL_CASES:
        p = _case_path(corpus, filename, case)
        shutil.copyfile(TEST_TAGGER / filename, p)
        if case != "as is":
            CASES[filename][case](p)

    reports = {}
    for implementation in ["python", "rust"]:
        shutil.copytree(corpus, root / implementation)
        result = subprocess.run(
            [sys.executable, __file__, str(root / implementation)],
            env={**os.environ, "MUSIC_IMPL": implementation},
            cwd=Path(__file__).parents[2],
            capture_output=True,
            text=True,
            check=False,
        )
        assert result.returncode == 0, result.stderr
        output = json.loads(result.stdout)
        assert output["implementation"] == implementation
        reports[implementation] = output["reports"]
    with (root / "reports.json.tmp").open("w") as fp:
        json.dump(reports, fp)
    (root / "reports.json.tmp").rename(root / "reports.json")


# The cases in which the two implementations are known to behave differently.
KNOWN_DIFFERENCES = {
    # Mutagen reads the text of a date frame as it is. Lofty only reads ISO 8601 dates, and drops
    # the frame otherwise.
    (MP3, "non-ISO date"),
}


@pytest.mark.parametrize(("filename", "case"), ALL_CASES)
def test_implementations_agree(observations: Observations, filename: str, case: str) -> None:
    python = observations.reports["python"][f"{filename}: {case}"]
    rust = observations.reports["rust"][f"{filename}: {case}"]
    if (filename, case) in KNOWN_DIFFERENCES:
        assert rust != python
        return
    assert rust == python


@pytest.mark.parametrize(("filename", "case"), ALL_CASES)
def test_invariants(observations: Observations, filename: str, case: str) -> None:
    """What must hold for any file, whichever implementation handles it."""
    for implementation in ["python", "rust"]:
        report = observations.reports[implementation][f"{filename}: {case}"]
        assert "error" not in report
        assert not report["reading_modifies_file"]
        # A file is only written if its tags are not yet in the canonical format, and then they are.
        assert report["flush_modifies_file"] == report["needs_tag_flush"]
        assert not report["flushed_needs_tag_flush"]
        assert report["second_flush_is_noop"]
        assert not report["edited_needs_tag_flush"]
        assert report["edited_second_flush_is_noop"]
        # Writing tags touches neither the images nor the audio.
        assert report["flushed_embedded_arts"] == report["embedded_arts"]
        assert report["edited_embedded_arts"] == report["embedded_arts"]
        assert report["has_embedded_art"] == bool(report["embedded_arts"])
        assert report["flush_keeps_audio"]
        assert report["edit_keeps_audio"]
        assert report["removal_keeps_audio"]
        # Each image is removed on its own, and the tags stay.
        arts = report["embedded_arts"]
        assert report["removals"] == [[False, arts], *([True, arts[i + 1 :]] for i in range(len(arts)))]
        assert report["removed_tags"] == report["edited_tags"]


@pytest.mark.parametrize(("filename", "case"), ALL_CASES)
def test_files_of_other_implementation(config: Config, observations: Observations, filename: str, case: str) -> None:
    """
    The files that one implementation flushed are flushed to the other one. A reflush of a library
    that the other implementation wrote must not rewrite it.
    """
    for implementation in ["python", "rust"]:
        report = observations.reports[implementation][f"{filename}: {case}"]
        original = _case_path(observations.directories[implementation], filename, case)
        for stage in ["flushed", "edited"]:
            theirs = original.with_name(f"{stage}.{original.name}")
            p = config.music_source_dir / theirs.name
            shutil.copyfile(theirs, p)
            state = read_audio_file_state(config, p)
            assert _tags_report(state.tags) == report[f"{stage}_tags"]
            assert not state.needs_tag_flush
            assert _flush_is_noop(config, p)
            assert _digest(read_embedded_arts(p)) == report["embedded_arts"]


if __name__ == "__main__":
    from conftest import _make_config

    directory = Path(sys.argv[1])
    workdir = directory / "config"
    workdir.mkdir()
    reports = _observe_all(_make_config(workdir), directory)
    print(json.dumps({"implementation": IMPLEMENTATION, "reports": reports}))
