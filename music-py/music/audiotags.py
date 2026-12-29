"""
The audiotags module abstracts over tag reading and writing for five different audio formats,
exposing a single standard interface for all audio files.

The audiotags module also handles Music-specific tagging semantics, such as multi-valued tags,
normalization, artist formatting, and enum validation.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

from music import _rust
from music._rust import (
    MusicDate as MusicDate,
    MusicDateRange as MusicDateRange,
    UnsupportedFiletypeError as UnsupportedFiletypeError,
    UnsupportedTagValueTypeError as UnsupportedTagValueTypeError,
    format_artist_string as format_artist_string,
    parse_artist_string as parse_artist_string,
    read_audio_file_state as read_audio_file_state,
    read_embedded_arts as read_embedded_arts,
    remove_embedded_arts as remove_embedded_arts,
)
from music.common import ArtistMapping

if TYPE_CHECKING:
    from music.config import Config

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
        return _rust.audio_tags_from_file(cls, p)

    def flush(self, c: Config, *, validate: bool = True) -> None:
        """
        Flush the current tags to the file on disk. The file is left untouched, and keeps its mtime,
        if it already stores exactly these tags in the canonical format.
        """
        _rust.audio_tags_flush(self, c, validate=validate)


@dataclass
class AudioFileState:
    """What the read cache remembers about an audio file so that a reflush can skip it."""

    tags: AudioTags
    # Whether flushing the tags back unmodified would change the file, meaning that the file does not
    # yet store its tags in the canonical format.
    needs_tag_flush: bool
    has_embedded_art: bool
