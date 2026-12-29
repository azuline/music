"""
The releases module provides functions for interacting with releases.
"""

from __future__ import annotations

import tomllib
from dataclasses import asdict, dataclass
from typing import Literal

import tomli_w

from music._rust import (
    InvalidCoverArtFileError as InvalidCoverArtFileError,
    InvalidRatingValueError as InvalidRatingValueError,
    InvalidReleaseEditResumeFileError as InvalidReleaseEditResumeFileError,
    ReleaseDoesNotExistError as ReleaseDoesNotExistError,
    ReleaseEditFailedError as ReleaseEditFailedError,
    UnknownArtistRoleError as UnknownArtistRoleError,
    create_single_release as create_single_release,
    delete_release as delete_release,
    delete_release_cover_art as delete_release_cover_art,
    find_releases_matching_rule as find_releases_matching_rule,
    find_releases_with_matching_track as find_releases_with_matching_track,
    list_tag_entities_of_releases as list_tag_entities_of_releases,
    reflush_releases as reflush_releases,
    run_actions_on_release as run_actions_on_release,
    serialize_release_metadata as serialize_release_metadata,
    set_release_cover_art as set_release_cover_art,
    set_release_rating as set_release_rating,
    toggle_release_favorite as toggle_release_favorite,
    toggle_release_new as toggle_release_new,
    upsert_release_metadata as upsert_release_metadata,
)
from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.cache import Release, Track
from music.common import Artist, ArtistMapping


@dataclass
class MetadataArtist:
    name: str
    role: str

    @staticmethod
    def from_mapping(mapping: ArtistMapping) -> list[MetadataArtist]:
        return [
            MetadataArtist(name=art.name, role=role)
            for role, artists in mapping.items()
            for art in artists
            if not art.alias
        ]

    @staticmethod
    def to_mapping(artists: list[MetadataArtist]) -> ArtistMapping:
        m = ArtistMapping()
        for a in artists:
            try:
                getattr(m, a.role.lower()).append(Artist(name=a.name))
            except AttributeError as e:
                raise UnknownArtistRoleError(f"Failed to write tags: Unknown role for artist {a.name}: {a.role}") from e
        return m


@dataclass
class MetadataTrack:
    discnumber: str
    tracknumber: str
    title: str
    artists: list[MetadataArtist]


@dataclass
class MetadataRelease:
    title: str
    new: bool
    favorite: bool
    rating: int | None
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    artists: list[MetadataArtist]
    edition: str | None
    catalognumber: str | None
    media: str | None
    labels: list[str]
    genres: list[str]
    secondary_genres: list[str]
    descriptors: list[str]
    tracks: dict[str, MetadataTrack]

    @classmethod
    def from_audiotags(cls, release: Release, tracks: list[Track], audiotags: list[AudioTags]) -> MetadataRelease:
        """
        Build the editable metadata from the audio tags on disk. Release-level tags are read from
        the first audio file in source path order, which is the file that the cache update reads
        them from. `tracks` is ordered by disc and track number, so its first element may be a
        different file. `new`, `favorite`, and `rating` live in the datafile rather than in the
        tags, so they are taken from `release`.
        """
        _, first_tags = min(zip(tracks, audiotags, strict=True), key=lambda x: x[0].source_path)
        return MetadataRelease(
            title=first_tags.releasetitle or "",
            new=release.new,
            favorite=release.favorite,
            rating=release.rating,
            releasetype=first_tags.releasetype,
            releasedate=first_tags.releasedate,
            originaldate=first_tags.originaldate,
            compositiondate=first_tags.compositiondate,
            recordingdate=first_tags.recordingdate,
            edition=first_tags.edition,
            catalognumber=first_tags.catalognumber,
            media=first_tags.media,
            labels=first_tags.label,
            genres=first_tags.genre,
            secondary_genres=first_tags.secondarygenre,
            descriptors=first_tags.descriptor,
            artists=MetadataArtist.from_mapping(first_tags.releaseartists),
            tracks={
                t.id: MetadataTrack(
                    discnumber=tags.discnumber or "1",
                    tracknumber=tags.tracknumber or "1",
                    title=tags.tracktitle or "",
                    artists=MetadataArtist.from_mapping(tags.trackartists),
                )
                for t, tags in zip(tracks, audiotags, strict=True)
            },
        )

    def serialize(self) -> str:
        # TOML does not have a Null Type.
        data = asdict(self)
        data["releasedate"] = str(self.releasedate) if self.releasedate else ""
        data["originaldate"] = str(self.originaldate) if self.originaldate else ""
        data["compositiondate"] = str(self.compositiondate) if self.compositiondate else ""
        data["recordingdate"] = str(self.recordingdate) if self.recordingdate else ""
        data["edition"] = self.edition or ""
        data["catalognumber"] = self.catalognumber or ""
        data["media"] = self.media or ""
        data["rating"] = self.rating if self.rating is not None else -1
        return tomli_w.dumps(data)

    @classmethod
    def from_toml(cls, toml: str, *, current_media: str | None = None) -> MetadataRelease:
        d = tomllib.loads(toml)
        return MetadataRelease(
            title=d["title"],
            new=d["new"],
            favorite=d["favorite"],
            rating=d["rating"] if d.get("rating", -1) != -1 else None,
            releasetype=d["releasetype"],
            originaldate=MusicDate.parse(d["originaldate"]),
            releasedate=MusicDate.parse(d["releasedate"]),
            compositiondate=MusicDateRange.parse(d["compositiondate"]),
            recordingdate=MusicDateRange.parse(d["recordingdate"]),
            genres=d["genres"],
            secondary_genres=d["secondary_genres"],
            descriptors=d["descriptors"],
            labels=d["labels"],
            catalognumber=d["catalognumber"] or None,
            # Resume files written before the media field existed do not have this key. A missing key
            # leaves the release's media as it is; only an explicit empty string clears it.
            media=(d["media"] or None) if "media" in d else current_media,
            edition=d["edition"] or None,
            artists=[MetadataArtist(name=a["name"], role=a["role"]) for a in d["artists"]],
            tracks={
                tid: MetadataTrack(
                    tracknumber=t["tracknumber"],
                    discnumber=t["discnumber"],
                    title=t["title"],
                    artists=[MetadataArtist(name=a["name"], role=a["role"]) for a in t["artists"]],
                )
                for tid, t in d["tracks"].items()
            },
        )


TagEntity = Literal["artist", "genre", "descriptor", "label"]
