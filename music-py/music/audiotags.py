"""
The audiotags module abstracts over tag reading and writing for five different audio formats,
exposing a single standard interface for all audio files.

The audiotags module also handles Music-specific tagging semantics, such as multi-valued tags,
normalization, artist formatting, and enum validation.
"""

from __future__ import annotations

import base64
import contextlib
import dataclasses
import logging
import re
import sys
import typing
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, no_type_check

from music.common import (
    Artist,
    ArtistMapping,
    MusicError,
    MusicExpectedError,
    flatten,
    normalize_unicode,
    uniq,
)
from music.genre_hierarchy import TRANSITIVE_PARENT_GENRES

if TYPE_CHECKING:
    from music.config import Config

if typing.TYPE_CHECKING:
    pass

logger = logging.getLogger(__name__)


TAG_SPLITTER_REGEX = re.compile(r"\\\\| / |; ?| vs\. ")
YEAR_REGEX = re.compile(r"\d{4}$")
DATE_REGEX = re.compile(r"(\d{4})-(\d{2})-(\d{2})")
# The dash may also be an en dash, which is how a range of years is typeset.
YEAR_RANGE_REGEX = re.compile(r"(\d{4})\s*[-–]\s*(\d{4})")

SUPPORTED_AUDIO_EXTENSIONS = [
    ".mp3",
    ".m4a",
    ".ogg",
    ".opus",
    ".flac",
]

SUPPORTED_RELEASE_TYPES = [
    "album",
    "single",
    "ep",
    "compilation",
    "anthology",
    "soundtrack",
    "live",
    "remix",
    "djmix",
    "mixtape",
    "other",
    "bootleg",
    "loosetrack",
    "demo",
    "unknown",
]


def _normalize_rtype(x: str | None) -> str:
    """Determine the release type of a release."""
    if not x:
        return "unknown"
    x = x.lower()
    if x in SUPPORTED_RELEASE_TYPES:
        return x
    return "unknown"


class UnsupportedFiletypeError(MusicExpectedError):
    pass


class UnsupportedTagValueTypeError(MusicExpectedError):
    pass


@dataclass(frozen=True)
class MusicDate:
    year: int
    month: int | None = None
    day: int | None = None

    @classmethod
    def parse(cls, value: str | None) -> MusicDate | None:
        if not value:
            return None
        with contextlib.suppress(ValueError):
            return MusicDate(year=int(value), month=None, day=None)
        # There may be a time value after the date... allow that and other crap.
        if m := DATE_REGEX.match(value):
            return MusicDate(year=int(m[1]), month=int(m[2]), day=int(m[3]))
        return None

    def __str__(self) -> str:
        if self.month is None and self.day is None:
            return f"{self.year:04}"
        return f"{self.year:04}-{self.month or 1:02}-{self.day or 1:02}"


@dataclass(frozen=True)
class MusicDateRange:
    """
    A span between two dates, for works that were composed over several years. The string format is
    `YYYY-YYYY` if both dates are years, and otherwise the two dates separated by a slash, as in ISO
    8601 (`YYYY-MM-DD/YYYY-MM-DD`).
    """

    start: MusicDate
    end: MusicDate

    @classmethod
    def parse(cls, value: str | None) -> MusicDate | MusicDateRange | None:
        """
        Parse a tag that holds either a date or a date range. A range that starts and ends on the
        same date is that date. A range that ends before it starts is not a range.
        """
        if not value:
            return None
        # An unquoted year in an edited TOML is an integer.
        if not isinstance(value, str):
            return MusicDate.parse(value)
        if m := YEAR_RANGE_REGEX.fullmatch(value.strip()):
            start: MusicDate | None = MusicDate(year=int(m[1]))
            end: MusicDate | None = MusicDate(year=int(m[2]))
        elif "/" in value:
            raw_start, raw_end = value.split("/", 1)
            start = MusicDate.parse(raw_start.strip())
            end = MusicDate.parse(raw_end.strip())
        else:
            return MusicDate.parse(value)
        if start is None or end is None:
            return None
        if start == end:
            return start
        if _date_sort_key(start) > _date_sort_key(end):
            return None
        return MusicDateRange(start=start, end=end)

    # The parts of the start date, so that a path template can read the year of a tag that holds
    # either a date or a date range.
    @property
    def year(self) -> int:
        return self.start.year

    @property
    def month(self) -> int | None:
        return self.start.month

    @property
    def day(self) -> int | None:
        return self.start.day

    def __str__(self) -> str:
        if self.start.month is None and self.start.day is None and self.end.month is None and self.end.day is None:
            return f"{self.start}-{self.end}"
        return f"{self.start}/{self.end}"


def _date_sort_key(d: MusicDate) -> tuple[int, int, int]:
    return (d.year, d.month or 0, d.day or 0)


def _format_date_tag(d: MusicDate | MusicDateRange | None) -> str | None:
    return str(d) if d else None


@dataclass
class AudioTags:
    id: str | None
    release_id: str | None

    tracktitle: str | None
    tracknumber: str | None
    tracktotal: int | None
    discnumber: str | None
    disctotal: int | None
    trackartists: ArtistMapping

    releasetitle: str | None
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    genre: list[str]
    secondarygenre: list[str]
    descriptor: list[str]
    edition: str | None
    label: list[str]
    catalognumber: str | None
    media: str | None
    releaseartists: ArtistMapping

    duration_sec: int
    path: Path

    @classmethod
    def from_file(cls, p: Path) -> AudioTags:
        """Read the tags of an audio file on disk."""
        return cls._from_mutagen(_open_audio_file(p), p)  # type: ignore[no-untyped-call]

    @classmethod
    def _from_mutagen(cls, m: Any, p: Path) -> AudioTags:
        import mutagen.flac
        import mutagen.mp3
        import mutagen.mp4
        import mutagen.oggopus
        import mutagen.oggvorbis

        if isinstance(m, mutagen.mp3.MP3):
            # ID3 returns trackno/discno tags as no/total. We have to parse.
            tracknumber = discnumber = tracktotal = disctotal = None
            if tracknos := _get_tag(m.tags, ["TRCK"]):
                try:
                    tracknumber, tracktotalstr = tracknos.split("/", 1)
                    tracktotal = _parse_int(tracktotalstr)
                except ValueError:
                    tracknumber = tracknos
            if discnos := _get_tag(m.tags, ["TPOS"]):
                try:
                    discnumber, disctotalstr = discnos.split("/", 1)
                    disctotal = _parse_int(disctotalstr)
                except ValueError:
                    discnumber = discnos

            def _get_paired_frame(x: str) -> str | None:
                if not m.tags:
                    return None
                for tag in ["TIPL", "IPLS"]:
                    try:
                        frame = m.tags[tag]
                    except KeyError:
                        continue
                    people = [p[1] for p in frame.people if p[0].lower() == x.lower()]
                    return normalize_unicode(r" \\ ".join(people))
                return None

            return AudioTags(
                id=_get_tag(m.tags, ["TXXX:ROSEID"], first=True),
                release_id=_get_tag(m.tags, ["TXXX:ROSERELEASEID"], first=True),
                tracktitle=_get_tag(m.tags, ["TIT2"]),
                releasedate=MusicDate.parse(_get_tag(m.tags, ["TDRC", "TYER", "TDAT"])),
                originaldate=MusicDate.parse(_get_tag(m.tags, ["TDOR", "TORY"])),
                compositiondate=MusicDateRange.parse(_get_tag(m.tags, ["TXXX:COMPOSITIONDATE"], first=True)),
                recordingdate=MusicDateRange.parse(_get_tag(m.tags, ["TXXX:RECORDINGDATE"], first=True)),
                tracknumber=tracknumber,
                tracktotal=tracktotal,
                discnumber=discnumber,
                disctotal=disctotal,
                releasetitle=_get_tag(m.tags, ["TALB"]),
                genre=_split_genre_tag(_get_tag(m.tags, ["TCON"], split=True)),
                secondarygenre=_split_genre_tag(_get_tag(m.tags, ["TXXX:SECONDARYGENRE"], split=True)),
                descriptor=_split_tag(_get_tag(m.tags, ["TXXX:DESCRIPTOR"], split=True)),
                label=_split_tag(_get_tag(m.tags, ["TPUB"], split=True)),
                catalognumber=_get_tag(m.tags, ["TXXX:CATALOGNUMBER"], first=True),
                media=_get_tag(m.tags, ["TMED"]),
                edition=_get_tag(m.tags, ["TXXX:EDITION"], first=True),
                releasetype=_normalize_rtype(
                    _get_tag(m.tags, ["TXXX:RELEASETYPE", "TXXX:MusicBrainz Album Type"], first=True)
                ),
                releaseartists=parse_artist_string(main=_get_tag(m.tags, ["TPE2"], split=True)),
                trackartists=parse_artist_string(
                    main=_get_tag(m.tags, ["TPE1"], split=True),
                    remixer=_get_tag(m.tags, ["TPE4"], split=True),
                    composer=_get_tag(m.tags, ["TCOM"], split=True),
                    conductor=_get_tag(m.tags, ["TPE3"], split=True),
                    producer=_get_paired_frame("producer"),
                    dj=_get_paired_frame("DJ-mix"),
                ),
                duration_sec=round(m.info.length),
                path=p,
            )
        if isinstance(m, mutagen.mp4.MP4):
            tracknumber = discnumber = tracktotal = disctotal = None
            with contextlib.suppress(ValueError):
                tracknumber, tracktotalstr = _get_tuple_tag(m.tags, ["trkn"])  # type: ignore
                tracktotal = _parse_int(tracktotalstr)
            with contextlib.suppress(ValueError):
                discnumber, disctotalstr = _get_tuple_tag(m.tags, ["disk"])  # type: ignore
                disctotal = _parse_int(disctotalstr)

            return AudioTags(
                id=_get_tag(m.tags, ["----:net.sunsetglow.rose:ID"]),
                release_id=_get_tag(m.tags, ["----:net.sunsetglow.rose:RELEASEID"]),
                tracktitle=_get_tag(m.tags, ["\xa9nam"]),
                releasedate=MusicDate.parse(_get_tag(m.tags, ["\xa9day"])),
                originaldate=MusicDate.parse(
                    _get_tag(
                        m.tags,
                        [
                            "----:net.sunsetglow.rose:ORIGINALDATE",
                            "----:com.apple.iTunes:ORIGINALDATE",
                            "----:com.apple.iTunes:ORIGINALYEAR",
                        ],
                    )
                ),
                compositiondate=MusicDateRange.parse(_get_tag(m.tags, ["----:net.sunsetglow.rose:COMPOSITIONDATE"])),
                recordingdate=MusicDateRange.parse(_get_tag(m.tags, ["----:net.sunsetglow.rose:RECORDINGDATE"])),
                tracknumber=str(tracknumber),
                tracktotal=tracktotal,
                discnumber=str(discnumber),
                disctotal=disctotal,
                releasetitle=_get_tag(m.tags, ["\xa9alb"]),
                genre=_split_genre_tag(_get_tag(m.tags, ["\xa9gen"], split=True)),
                secondarygenre=_split_genre_tag(
                    _get_tag(m.tags, ["----:net.sunsetglow.rose:SECONDARYGENRE"], split=True)
                ),
                descriptor=_split_tag(_get_tag(m.tags, ["----:net.sunsetglow.rose:DESCRIPTOR"], split=True)),
                label=_split_tag(_get_tag(m.tags, ["----:com.apple.iTunes:LABEL"], split=True)),
                catalognumber=_get_tag(m.tags, ["----:com.apple.iTunes:CATALOGNUMBER"]),
                media=_get_tag(m.tags, ["----:com.apple.iTunes:MEDIA"]),
                edition=_get_tag(m.tags, ["----:net.sunsetglow.rose:EDITION"]),
                releasetype=_normalize_rtype(
                    _get_tag(
                        m.tags,
                        [
                            "----:com.apple.iTunes:RELEASETYPE",
                            "----:com.apple.iTunes:MusicBrainz Album Type",
                        ],
                        first=True,
                    )
                ),
                releaseartists=parse_artist_string(main=_get_tag(m.tags, ["aART"], split=True)),
                trackartists=parse_artist_string(
                    main=_get_tag(m.tags, ["\xa9ART"], split=True),
                    remixer=_get_tag(m.tags, ["----:com.apple.iTunes:REMIXER"], split=True),
                    producer=_get_tag(m.tags, ["----:com.apple.iTunes:PRODUCER"], split=True),
                    composer=_get_tag(m.tags, ["\xa9wrt"], split=True),
                    conductor=_get_tag(m.tags, ["----:com.apple.iTunes:CONDUCTOR"], split=True),
                    dj=_get_tag(m.tags, ["----:com.apple.iTunes:DJMIXER"], split=True),
                ),
                duration_sec=round(m.info.length),  # type: ignore
                path=p,
            )
        if isinstance(m, mutagen.flac.FLAC | mutagen.oggvorbis.OggVorbis | mutagen.oggopus.OggOpus):
            return AudioTags(
                id=_get_tag(m.tags, ["roseid"]),
                release_id=_get_tag(m.tags, ["rosereleaseid"]),
                tracktitle=_get_tag(m.tags, ["title"]),
                releasedate=MusicDate.parse(_get_tag(m.tags, ["date", "year"])),
                originaldate=MusicDate.parse(_get_tag(m.tags, ["originaldate", "originalyear"])),
                compositiondate=MusicDateRange.parse(_get_tag(m.tags, ["compositiondate"])),
                recordingdate=MusicDateRange.parse(_get_tag(m.tags, ["recordingdate"])),
                tracknumber=_get_tag(m.tags, ["tracknumber"], first=True),
                tracktotal=_parse_int(_get_tag(m.tags, ["tracktotal"], first=True)),
                discnumber=_get_tag(m.tags, ["discnumber"], first=True),
                disctotal=_parse_int(_get_tag(m.tags, ["disctotal"], first=True)),
                releasetitle=_get_tag(m.tags, ["album"]),
                genre=_split_genre_tag(_get_tag(m.tags, ["genre"], split=True)),
                secondarygenre=_split_genre_tag(_get_tag(m.tags, ["secondarygenre"], split=True)),
                descriptor=_split_tag(_get_tag(m.tags, ["descriptor"], split=True)),
                label=_split_tag(_get_tag(m.tags, ["label", "organization", "recordlabel"], split=True)),
                catalognumber=_get_tag(m.tags, ["catalognumber"]),
                media=_get_tag(m.tags, ["media"]),
                edition=_get_tag(m.tags, ["edition"]),
                releasetype=_normalize_rtype(_get_tag(m.tags, ["releasetype"], first=True)),
                releaseartists=parse_artist_string(main=_get_tag(m.tags, ["albumartist"], split=True)),
                trackartists=parse_artist_string(
                    main=_get_tag(m.tags, ["artist"], split=True),
                    remixer=_get_tag(m.tags, ["remixer"], split=True),
                    producer=_get_tag(m.tags, ["producer"], split=True),
                    composer=_get_tag(m.tags, ["composer"], split=True),
                    conductor=_get_tag(m.tags, ["conductor"], split=True),
                    dj=_get_tag(m.tags, ["djmixer"], split=True),
                ),
                duration_sec=round(m.info.length),  # type: ignore
                path=p,
            )
        raise UnsupportedFiletypeError(f"{p} is not a supported audio file")

    @no_type_check
    def flush(self, c: Config, *, validate: bool = True) -> None:
        """
        Flush the current tags to the file on disk. The file is left untouched, and keeps its mtime,
        if it already stores exactly these tags in the canonical format.
        """
        import mutagen

        m = mutagen.File(self.path)
        before = _snapshot_tags(m)
        self._write_to_mutagen(c, m, validate=validate)
        if _snapshot_tags(m) == before:
            logger.debug(f"No-Op: The tags of {self.path} are already flushed")
            return
        m.save()

    @no_type_check
    def _write_to_mutagen(self, c: Config, m: Any, *, validate: bool = True) -> None:
        """
        Set the current tags on the in-memory mutagen file, without saving it.

        The recording date is only written when it differs from the date that the file's tag reads
        as. Other taggers write this tag too, in formats that we read leniently or not at all, and
        the tag is left as they wrote it until the recording date is set to another date.
        """
        import mutagen.flac
        import mutagen.id3
        import mutagen.mp3
        import mutagen.mp4
        import mutagen.oggopus
        import mutagen.oggvorbis

        if not validate and "pytest" not in sys.modules:
            raise Exception("Validate can only be turned off by tests.")

        self.releasetype = (self.releasetype or "unknown").lower()
        if validate and self.releasetype not in SUPPORTED_RELEASE_TYPES:
            raise UnsupportedTagValueTypeError(
                f"Release type {self.releasetype} is not a supported release type.\n"
                f"Supported release types: {', '.join(SUPPORTED_RELEASE_TYPES)}"
            )

        if isinstance(m, mutagen.mp3.MP3):
            if m.tags is None:
                m.tags = mutagen.id3.ID3()

            def _write_standard_tag(key: str, value: str | None) -> None:
                m.tags.delall(key)
                if value:
                    frame = getattr(mutagen.id3, key)(text=value)
                    m.tags.add(frame)

            def _write_tag_with_description(name: str, value: str | None) -> None:
                key, desc = name.split(":", 1)
                # Since the ID3 tags work with the shared prefix key before `:`, manually preserve
                # the other tags with the shared prefix key.
                keep_fields = [f for f in m.tags.getall(key) if getattr(f, "desc", None) != desc]
                m.tags.delall(key)
                if value:
                    frame = getattr(mutagen.id3, key)(desc=desc, text=[value])
                    m.tags.add(frame)
                for f in keep_fields:
                    m.tags.add(f)

            _write_tag_with_description("TXXX:ROSEID", self.id)
            _write_tag_with_description("TXXX:ROSERELEASEID", self.release_id)
            _write_standard_tag("TIT2", self.tracktitle)
            _write_standard_tag("TDRC", _format_date_tag(self.releasedate))
            _write_standard_tag("TDOR", _format_date_tag(self.originaldate))
            _write_tag_with_description("TXXX:COMPOSITIONDATE", _format_date_tag(self.compositiondate))
            if MusicDateRange.parse(_get_tag(m.tags, ["TXXX:RECORDINGDATE"], first=True)) != self.recordingdate:
                _write_tag_with_description("TXXX:RECORDINGDATE", _format_date_tag(self.recordingdate))
            # We also read the dates from these tags. Without a date tag to shadow them, they would
            # bring a cleared date back.
            if not self.releasedate:
                m.tags.delall("TYER")
                m.tags.delall("TDAT")
            if not self.originaldate:
                m.tags.delall("TORY")
            # ID3 stores the totals in the same frames as the numbers. Like for MP4, we preserve the
            # previous tracktotal/disctotal, as Music does not care about those values.
            _write_standard_tag("TRCK", _with_previous_total(self.tracknumber, _get_tag(m.tags, ["TRCK"])))
            _write_standard_tag("TPOS", _with_previous_total(self.discnumber, _get_tag(m.tags, ["TPOS"])))
            _write_standard_tag("TALB", self.releasetitle)
            _write_standard_tag("TCON", _format_genre_tag(c, self.genre))
            _write_tag_with_description("TXXX:SECONDARYGENRE", _format_genre_tag(c, self.secondarygenre))
            _write_tag_with_description("TXXX:DESCRIPTOR", ";".join(self.descriptor))
            _write_standard_tag("TPUB", ";".join(self.label))
            _write_tag_with_description("TXXX:CATALOGNUMBER", self.catalognumber)
            _write_standard_tag("TMED", self.media)
            _write_tag_with_description("TXXX:EDITION", self.edition)
            _write_tag_with_description("TXXX:RELEASETYPE", self.releasetype)
            _write_standard_tag("TPE2", format_artist_string(self.releaseartists))
            _write_standard_tag("TPE1", format_artist_string(self.trackartists))
            # Wipe the alt. role artist tags, since we encode the full artist into the main tag.
            m.tags.delall("TPE4")
            m.tags.delall("TCOM")
            m.tags.delall("TPE3")
            # Delete all paired text frames, since these represent additional artist roles. We don't
            # want to preserve them.
            m.tags.delall("TIPL")
            m.tags.delall("IPLS")
            return
        if isinstance(m, mutagen.mp4.MP4):
            if m.tags is None:
                m.tags = mutagen.mp4.MP4Tags()

            def _write_text_tag(key: str, value: str | None) -> None:
                if value:
                    m.tags[key] = value
                else:
                    m.tags.pop(key, None)

            def _write_freeform_tag(key: str, value: str | None) -> None:
                if value:
                    m.tags[key] = value.encode()
                else:
                    m.tags.pop(key, None)

            _write_freeform_tag("----:net.sunsetglow.rose:ID", self.id)
            _write_freeform_tag("----:net.sunsetglow.rose:RELEASEID", self.release_id)
            _write_text_tag("\xa9nam", self.tracktitle)
            _write_text_tag("\xa9day", _format_date_tag(self.releasedate))
            _write_freeform_tag("----:net.sunsetglow.rose:ORIGINALDATE", _format_date_tag(self.originaldate))
            _write_freeform_tag("----:net.sunsetglow.rose:COMPOSITIONDATE", _format_date_tag(self.compositiondate))
            if MusicDateRange.parse(_get_tag(m.tags, ["----:net.sunsetglow.rose:RECORDINGDATE"])) != self.recordingdate:
                _write_freeform_tag("----:net.sunsetglow.rose:RECORDINGDATE", _format_date_tag(self.recordingdate))
            if not self.originaldate:
                # We also read the original date from these tags. Without a date tag to shadow them,
                # they would bring a cleared date back.
                m.tags.pop("----:com.apple.iTunes:ORIGINALDATE", None)
                m.tags.pop("----:com.apple.iTunes:ORIGINALYEAR", None)
            _write_text_tag("\xa9alb", self.releasetitle)
            _write_text_tag("\xa9gen", _format_genre_tag(c, self.genre))
            _write_freeform_tag("----:net.sunsetglow.rose:SECONDARYGENRE", _format_genre_tag(c, self.secondarygenre))
            _write_freeform_tag("----:net.sunsetglow.rose:DESCRIPTOR", ";".join(self.descriptor))
            _write_freeform_tag("----:com.apple.iTunes:LABEL", ";".join(self.label))
            _write_freeform_tag("----:com.apple.iTunes:CATALOGNUMBER", self.catalognumber)
            _write_freeform_tag("----:com.apple.iTunes:MEDIA", self.media)
            _write_freeform_tag("----:net.sunsetglow.rose:EDITION", self.edition)
            _write_freeform_tag("----:com.apple.iTunes:RELEASETYPE", self.releasetype)
            _write_text_tag("aART", format_artist_string(self.releaseartists))
            _write_text_tag("\xa9ART", format_artist_string(self.trackartists))
            # Wipe the alt. role artist tags, since we encode the full artist into the main tag.
            with contextlib.suppress(KeyError):
                del m.tags["----:com.apple.iTunes:REMIXER"]
            with contextlib.suppress(KeyError):
                del m.tags["----:com.apple.iTunes:PRODUCER"]
            with contextlib.suppress(KeyError):
                del m.tags["\xa9wrt"]
            with contextlib.suppress(KeyError):
                del m.tags["----:com.apple.iTunes:CONDUCTOR"]
            with contextlib.suppress(KeyError):
                del m.tags["----:com.apple.iTunes:DJMIXER"]

            # The track and disc numbers in MP4 are a bit annoying, because they must be a
            # single-element list of 2-tuple ints. We preserve the previous tracktotal/disctotal (as
            # Music does not care about those values), and then attempt to write our own tracknumber
            # and discnumber.
            try:
                prev_tracktotal = m.tags["trkn"][0][1]
            except (KeyError, IndexError):
                prev_tracktotal = 1
            try:
                prev_disctotal = m.tags["disk"][0][1]
            except (KeyError, IndexError):
                prev_disctotal = 1
            try:
                # Not sure why they can be a None string, but whatever...
                if self.tracknumber == "None":
                    self.tracknumber = None
                if self.discnumber == "None":
                    self.discnumber = None
                m.tags["trkn"] = [(int(self.tracknumber or "0"), prev_tracktotal)]
                m.tags["disk"] = [(int(self.discnumber or "0"), prev_disctotal)]
            except ValueError as e:
                raise UnsupportedTagValueTypeError(
                    "Could not write m4a trackno/discno tags: must be integers. "
                    f"Got: {self.tracknumber=} / {self.discnumber=}"
                ) from e

            return
        if isinstance(m, mutagen.flac.FLAC | mutagen.oggvorbis.OggVorbis | mutagen.oggopus.OggOpus):
            if m.tags is None:
                if isinstance(m, mutagen.flac.FLAC):
                    m.tags = mutagen.flac.VCFLACDict()
                elif isinstance(m, mutagen.oggvorbis.OggVorbis):
                    m.tags = mutagen.oggvorbis.OggVCommentDict()
                else:
                    m.tags = mutagen.oggopus.OggOpusVComment()
            assert not isinstance(m.tags, mutagen.flac.MetadataBlock)

            def _write_tag(key: str, value: str | None) -> None:
                if value:
                    m.tags[key] = value
                else:
                    with contextlib.suppress(KeyError):
                        del m.tags[key]

            _write_tag("roseid", self.id)
            _write_tag("rosereleaseid", self.release_id)
            _write_tag("title", self.tracktitle)
            _write_tag("date", _format_date_tag(self.releasedate))
            _write_tag("originaldate", _format_date_tag(self.originaldate))
            _write_tag("compositiondate", _format_date_tag(self.compositiondate))
            if MusicDateRange.parse(_get_tag(m.tags, ["recordingdate"])) != self.recordingdate:
                _write_tag("recordingdate", _format_date_tag(self.recordingdate))
            # We also read the dates from these tags. Without a date tag to shadow them, they would
            # bring a cleared date back.
            if not self.releasedate:
                _write_tag("year", None)
            if not self.originaldate:
                _write_tag("originalyear", None)
            _write_tag("tracknumber", self.tracknumber)
            _write_tag("discnumber", self.discnumber)
            _write_tag("album", self.releasetitle)
            _write_tag("genre", _format_genre_tag(c, self.genre))
            _write_tag("secondarygenre", _format_genre_tag(c, self.secondarygenre))
            _write_tag("descriptor", ";".join(self.descriptor))
            _write_tag("label", ";".join(self.label))
            if not self.label:
                # We also read the label from these tags. Without a label tag to shadow them, they
                # would bring a cleared label back.
                for key in ["organization", "recordlabel"]:
                    with contextlib.suppress(KeyError):
                        del m.tags[key]
            _write_tag("catalognumber", self.catalognumber)
            _write_tag("media", self.media)
            _write_tag("edition", self.edition)
            _write_tag("releasetype", self.releasetype)
            _write_tag("albumartist", format_artist_string(self.releaseartists))
            _write_tag("artist", format_artist_string(self.trackartists))
            # Wipe the alt. role artist tags, since we encode the full artist into the main tag.
            with contextlib.suppress(KeyError):
                del m.tags["remixer"]
            with contextlib.suppress(KeyError):
                del m.tags["producer"]
            with contextlib.suppress(KeyError):
                del m.tags["composer"]
            with contextlib.suppress(KeyError):
                del m.tags["conductor"]
            with contextlib.suppress(KeyError):
                del m.tags["djmixer"]
            return

        raise MusicError(f"Impossible: unknown mutagen type: {type(m)=} ({repr(m)=})")


@dataclass
class AudioFileState:
    """What the read cache remembers about an audio file so that a reflush can skip it."""

    tags: AudioTags
    # Whether flushing the tags back unmodified would change the file, meaning that the file does not
    # yet store its tags in the canonical format.
    needs_tag_flush: bool
    has_embedded_art: bool


def read_audio_file_state(c: Config, p: Path) -> AudioFileState:
    """Read an audio file's tags and whether a reflush has anything to do on the file."""
    m = _open_audio_file(p)  # type: ignore[no-untyped-call]
    tags = AudioTags._from_mutagen(m, p)
    has_embedded_art = bool(_embedded_arts(m, p))  # type: ignore[no-untyped-call]
    # Replay the flush on the in-memory file and see if it changes anything.
    before = _snapshot_tags(m)
    try:
        # Replay on a copy, as writing may normalize the fields of the tags.
        dataclasses.replace(tags)._write_to_mutagen(c, m)
        needs_tag_flush = _snapshot_tags(m) != before
    except UnsupportedTagValueTypeError:
        # The flush would fail. Leave the track reflushable so that the reflush reports the error.
        needs_tag_flush = True
    return AudioFileState(tags=tags, needs_tag_flush=needs_tag_flush, has_embedded_art=has_embedded_art)


@no_type_check
def _open_audio_file(p: Path, *, check_extension: bool = True) -> Any:
    import mutagen

    if check_extension and p.suffix.lower() not in SUPPORTED_AUDIO_EXTENSIONS:
        raise UnsupportedFiletypeError(f"{p.suffix} not a supported filetype")
    try:
        return mutagen.File(p)
    except mutagen.MutagenError as e:
        raise UnsupportedFiletypeError(f"Failed to open file: {e}") from e


def _snapshot_tags(m: Any) -> Any:
    """
    Capture the tags of an in-memory mutagen file as a value that compares equal to another
    snapshot only if the two would be saved as the same tags. Embedded images are left out: we never
    modify them when writing tags, and they are large.

    Tags that only have empty values are left out too. We do not write them, but files that older versions flushed have
    them, and stripping them is not worth rewriting those files for. They are stripped whenever the
    file is rewritten for another change. The same goes for the date tags that older versions wrote
    as the string `None` when the date was not set.

    Vorbis comment keys are case-insensitive, so they are compared in lowercase. We write lowercase
    keys, but changing the case of a key is not worth rewriting a file for either.
    """
    import mutagen.mp3
    import mutagen.mp4

    if m.tags is None:
        return None
    if isinstance(m, mutagen.mp3.MP3):
        # Mutagen does not save empty ID3 frames, so there are none to leave out.
        return sorted(
            (k, repr(frame))
            for k, frame in m.tags.items()
            if not k.startswith("APIC")
            and not (k in _ID3_DATE_TAGS and all(_is_unset_tag_value(k, str(v), _ID3_DATE_TAGS) for v in frame.text))
        )
    if isinstance(m, mutagen.mp4.MP4):
        # Mutagen reads every value as a list, but accepts single values on write.
        snapshot = {}
        for k, v in m.tags.items():
            values = v if isinstance(v, list) else [v]
            if k != "covr" and not all(_is_unset_tag_value(k, x, _MP4_DATE_TAGS) for x in values):
                snapshot[k] = values
        return snapshot
    # A tag with multiple values is only empty if all of its values are.
    nonempty_keys = {k.lower() for k, v in m.tags if not _is_unset_tag_value(k.lower(), v, _VORBIS_DATE_TAGS)}
    return sorted(
        (k.lower(), v) for k, v in m.tags if k.lower() in nonempty_keys and k.lower() != "metadata_block_picture"
    )


# The tags that we write dates to, which older versions wrote as the string `None` for a date that
# was not set.
_ID3_DATE_TAGS = frozenset({"TDRC", "TDOR", "TXXX:COMPOSITIONDATE"})
_MP4_DATE_TAGS = frozenset({
    "\xa9day",
    "----:net.sunsetglow.rose:ORIGINALDATE",
    "----:net.sunsetglow.rose:COMPOSITIONDATE",
})
_VORBIS_DATE_TAGS = frozenset({"date", "originaldate", "compositiondate"})


def _is_unset_tag_value(key: str, value: Any, date_tags: frozenset[str]) -> bool:
    """Whether a tag value stores nothing, and so is equivalent to the tag being absent."""
    if not value:
        return True
    return key in date_tags and value in ("None", b"None")


def _with_previous_total(number: str | None, previous: str | None) -> str | None:
    """Carry the `/total` suffix of an ID3 track or disc number frame over to a new number."""
    if not number or "/" in number or not previous or "/" not in previous:
        return number
    return f"{number}/{previous.split('/', 1)[1]}"


# ID3 and FLAC share the same picture type enum, where 3 is the front cover.
_FRONT_COVER_PICTURE_TYPE = 3


def read_embedded_arts(p: Path) -> list[bytes]:
    """
    Read the images embedded in an audio file. The front cover is returned first if the file marks
    one; the other images follow in their on-disk order.
    """
    return _embedded_arts(_open_audio_file(p, check_extension=False), p)  # type: ignore[no-untyped-call,no-any-return]


@no_type_check
def _embedded_arts(m: Any, p: Path) -> list[bytes]:
    import mutagen.flac
    import mutagen.mp3
    import mutagen.mp4
    import mutagen.oggopus
    import mutagen.oggvorbis

    if isinstance(m, mutagen.mp4.MP4):
        return [bytes(x) for x in (m.tags or {}).get("covr", [])]
    if isinstance(m, mutagen.mp3.MP3):
        pictures = m.tags.getall("APIC") if m.tags is not None else []
    elif isinstance(m, mutagen.flac.FLAC):
        pictures = m.pictures
    elif isinstance(m, mutagen.oggvorbis.OggVorbis | mutagen.oggopus.OggOpus):
        pictures = []
        for encoded in (m.tags or {}).get("metadata_block_picture", []):
            with contextlib.suppress(Exception):
                pictures.append(mutagen.flac.Picture(base64.b64decode(encoded)))
    else:
        raise UnsupportedFiletypeError(f"{p} is not a supported audio file")
    # The sort is stable, so the other images keep their on-disk order.
    return [pic.data for pic in sorted(pictures, key=lambda pic: pic.type != _FRONT_COVER_PICTURE_TYPE)]


@no_type_check
def remove_embedded_arts(p: Path, arts: list[bytes]) -> bool:
    """
    Remove the embedded images whose bytes equal one of `arts` from an audio file. Other embedded
    images are kept. Returns whether the file was modified.
    """
    import mutagen
    import mutagen.flac
    import mutagen.mp3
    import mutagen.mp4
    import mutagen.oggopus
    import mutagen.oggvorbis

    try:
        m = mutagen.File(p)
    except mutagen.MutagenError as e:
        raise UnsupportedFiletypeError(f"Failed to open file: {e}") from e
    if isinstance(m, mutagen.mp3.MP3):
        if m.tags is None:
            return False
        frames = m.tags.getall("APIC")
        keep = [f for f in frames if f.data not in arts]
        if len(keep) == len(frames):
            return False
        m.tags.delall("APIC")
        for f in keep:
            m.tags.add(f)
    elif isinstance(m, mutagen.flac.FLAC):
        pictures = m.pictures
        keep = [pic for pic in pictures if pic.data not in arts]
        if len(keep) == len(pictures):
            return False
        m.clear_pictures()
        for pic in keep:
            m.add_picture(pic)
    elif isinstance(m, mutagen.oggvorbis.OggVorbis | mutagen.oggopus.OggOpus):
        if m.tags is None:
            return False
        encodeds = m.tags.get("metadata_block_picture", [])
        keep = []
        for encoded in encodeds:
            try:
                if mutagen.flac.Picture(base64.b64decode(encoded)).data in arts:
                    continue
            except Exception:
                pass
            keep.append(encoded)
        if len(keep) == len(encodeds):
            return False
        if keep:
            m.tags["metadata_block_picture"] = keep
        else:
            del m.tags["metadata_block_picture"]
    elif isinstance(m, mutagen.mp4.MP4):
        if m.tags is None:
            return False
        covers = m.tags.get("covr", [])
        keep = [x for x in covers if bytes(x) not in arts]
        if len(keep) == len(covers):
            return False
        if keep:
            m.tags["covr"] = keep
        else:
            del m.tags["covr"]
    else:
        raise UnsupportedFiletypeError(f"{p} is not a supported audio file")
    try:
        m.save()
    except mutagen.MutagenError as e:
        raise OSError(f"Failed to write file: {e}") from e
    return True


def _split_tag(t: str | None) -> list[str]:
    return TAG_SPLITTER_REGEX.split(t) if t else []


def _split_genre_tag(t: str | None) -> list[str]:
    if not t:
        return []
    with contextlib.suppress(ValueError):
        t, _ = t.split("\\\\PARENTS:\\\\", 1)
    return TAG_SPLITTER_REGEX.split(t)


def _format_genre_tag(c: Config, t: list[str]) -> str:
    if not c.write_parent_genres:
        return ";".join(t)
    if parent_genres := set(flatten([TRANSITIVE_PARENT_GENRES.get(g, []) for g in t])) - set(t):
        return ";".join(t) + "\\\\PARENTS:\\\\" + ";".join(sorted(parent_genres))
    return ";".join(t)


def _get_tag(t: Any, keys: list[str], *, split: bool = False, first: bool = False) -> str | None:
    import mutagen.id3

    if not t:
        return None
    for k in keys:
        try:
            values: list[str] = []
            raw_values = t[k].text if isinstance(t, mutagen.id3.ID3) else t[k]
            for val in raw_values:
                if isinstance(val, str):
                    values.extend(_split_tag(val) if split else [val])
                elif isinstance(val, bytes):
                    values.extend(_split_tag(val.decode()) if split else [val.decode()])
                elif isinstance(val, mutagen.id3.ID3TimeStamp):  # type: ignore
                    values.extend(_split_tag(val.text) if split else [val.text])
                else:
                    raise UnsupportedTagValueTypeError(f"Encountered a tag value of type {type(val)}")
            if first:
                return (normalize_unicode(values[0]) or None) if values else None
            return normalize_unicode(r" \\ ".join(values)) or None
        except (KeyError, ValueError):
            pass
    return None


def _get_tuple_tag(t: Any, keys: list[str]) -> tuple[str, str] | tuple[None, None]:
    import mutagen.id3

    if not t:
        return None, None
    for k in keys:
        try:
            raw_values = t[k].text if isinstance(t, mutagen.id3.ID3) else t[k]
            for val in raw_values:
                if isinstance(val, tuple):
                    return val
                else:
                    raise UnsupportedTagValueTypeError(f"Encountered a tag value of type {type(val)}: expected tuple")
        except (KeyError, ValueError):
            pass
    return None, None


def _parse_int(x: str | None) -> int | None:
    if x is None:
        return None
    try:
        return int(x)
    except ValueError:
        return None


TAG_SPLITTER_REGEX = re.compile(r" \\\\ | / |; ?| vs\. ")


def parse_artist_string(
    main: str | None,
    *,
    remixer: str | None = None,
    composer: str | None = None,
    conductor: str | None = None,
    producer: str | None = None,
    dj: str | None = None,
) -> ArtistMapping:
    def _split_tag(t: str | None) -> list[str]:
        return TAG_SPLITTER_REGEX.split(t) if t else []

    li_main = []
    li_conductor = _split_tag(conductor)
    li_guests = []
    li_remixer = _split_tag(remixer)
    li_composer = _split_tag(composer)
    li_producer = _split_tag(producer)
    li_dj = _split_tag(dj)
    if main and "produced by " in main:
        main, producer = re.split(r" ?produced by ", main, maxsplit=1)
        li_producer.extend(_split_tag(producer))
    if main and "remixed by " in main:
        main, remixer = re.split(r" ?remixed by ", main, maxsplit=1)
        li_remixer.extend(_split_tag(remixer))
    if main and "feat. " in main:
        main, guests = re.split(r" ?feat. ", main, maxsplit=1)
        li_guests.extend(_split_tag(guests))
    if main and "pres. " in main:
        dj, main = re.split(r" ?pres. ", main, maxsplit=1)
        li_dj.extend(_split_tag(dj))
    if main and "performed by " in main:
        composer, main = re.split(r" ?performed by ", main, maxsplit=1)
        li_composer.extend(_split_tag(composer))
    if main and "under. " in main:
        main, conductor = re.split(r" ?under. ", main, maxsplit=1)
        li_conductor.extend(_split_tag(conductor))
    if main:
        li_main.extend(_split_tag(main))

    def to_artist(xs: list[str]) -> list[Artist]:
        return [Artist(name=x, alias=False) for x in xs]

    rval = ArtistMapping(
        main=to_artist(uniq(li_main)),
        guest=to_artist(uniq(li_guests)),
        remixer=to_artist(uniq(li_remixer)),
        composer=to_artist(uniq(li_composer)),
        conductor=to_artist(uniq(li_conductor)),
        producer=to_artist(uniq(li_producer)),
        djmixer=to_artist(uniq(li_dj)),
    )
    # logger.debug(
    #     f"Parsed args {main=} {remixer=} {composer=} {conductor=} {producer=} {dj=} as {rval=}"
    # )
    return rval


def format_artist_string(mapping: ArtistMapping) -> str:
    def format_role(xs: list[Artist]) -> str:
        return ";".join([x.name for x in xs if not x.alias])

    r = format_role(mapping.main)
    if mapping.composer:
        r = format_role(mapping.composer) + " performed by " + r
    if mapping.djmixer:
        r = format_role(mapping.djmixer) + " pres. " + r
    if mapping.conductor:
        r += " under. " + format_role(mapping.conductor)
    if mapping.guest:
        r += " feat. " + format_role(mapping.guest)
    if mapping.remixer:
        r += " remixed by " + format_role(mapping.remixer)
    if mapping.producer:
        r += " produced by " + format_role(mapping.producer)
    # logger.debug(f"Formatted {mapping} as {r}")
    return r
