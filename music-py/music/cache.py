"""
The cache module encapsulates the read cache and exposes handles for working with the read cache. It
also exposes a locking mechanism that uses the read cache for synchronization.

The SQLite database is considered part of the cache, and so this module encapsulates the SQLite
database too. Though we cheap out a bit, so all the tests freely read from the SQLite database. No
budget!

The read cache is crucial to Music. See `docs/CACHE_MAINTENANCE.md` for more information.

We consider a few problems in the cache update, whose solutions contribute to
the overall complexity of the cache update sequence:

1. **Arbitrary renames:** Files and directories can be arbitrarily renamed in between cache scans.
   We solve for these renames by writing [Stable Identifiers](#release-track-identifiers) to disk.
   For performance, however, a track update ends up as a delete followed by an insert with the
   just-deleted ID.
2. **In-progress directory creation:** We may come across a directory while it is in the process of
   being created. For example, due to `cp -r`. Unless --force is passed, we skip directories that
   lack a `.rose.{uuid}.toml` file, yet have a `Release ID` written syncthing synchronization.
3. **Performance:** We want to minimize file accesses, so we cache heavily and batch operations
   together. This creates a lot of intermediate state that we accumulate throughout the cache
   update.
4. **Duplicate IDs:** File synchronization tools can leave behind copies of datafiles, release
   directories, and tracks, so that multiple paths claim the same ID. The alphanumerically first
   path keeps the ID. We ignore the other paths and log a warning; we never delete them.
"""

from __future__ import annotations

import dataclasses
from pathlib import Path

from music._rust import (
    artist_exists as artist_exists,
    collage_lock_name as collage_lock_name,
    descriptor_exists as descriptor_exists,
    filter_releases as filter_releases,
    filter_tracks as filter_tracks,
    find_release_datafile as find_release_datafile,
    genre_exists as genre_exists,
    get_collage as get_collage,
    get_collage_releases as get_collage_releases,
    get_playlist as get_playlist,
    get_playlist_tracks as get_playlist_tracks,
    get_release as get_release,
    get_release_logtext as get_release_logtext,
    get_track as get_track,
    get_track_logtext as get_track_logtext,
    get_tracks_of_release as get_tracks_of_release,
    get_tracks_of_releases as get_tracks_of_releases,
    label_exists as label_exists,
    list_artists as list_artists,
    list_case_variants as list_case_variants,
    list_collages as list_collages,
    list_descriptors as list_descriptors,
    list_genres as list_genres,
    list_labels as list_labels,
    list_playlists as list_playlists,
    list_reflushable_track_ids as list_reflushable_track_ids,
    list_release_ids_in_collages as list_release_ids_in_collages,
    list_releases as list_releases,
    list_releases_of_tracks as list_releases_of_tracks,
    list_track_ids_in_playlists as list_track_ids_in_playlists,
    list_tracks as list_tracks,
    lock as lock,
    make_release_logtext as make_release_logtext,
    make_track_logtext as make_track_logtext,
    maybe_invalidate_cache_database as maybe_invalidate_cache_database,
    playlist_lock_name as playlist_lock_name,
    release_lock_name as release_lock_name,
    release_within_collage as release_within_collage,
    track_within_playlist as track_within_playlist,
    track_within_release as track_within_release,
    update_cache as update_cache,
    update_cache_evict_nonexistent_collages as update_cache_evict_nonexistent_collages,
    update_cache_evict_nonexistent_playlists as update_cache_evict_nonexistent_playlists,
    update_cache_evict_nonexistent_releases as update_cache_evict_nonexistent_releases,
    update_cache_for_collages as update_cache_for_collages,
    update_cache_for_playlists as update_cache_for_playlists,
    update_cache_for_releases as update_cache_for_releases,
)
from music.audiotags import MusicDate, MusicDateRange
from music.common import ArtistMapping


@dataclasses.dataclass(slots=True)
class Release:
    id: str
    source_path: Path
    cover_image_path: Path | None
    added_at: str  # ISO8601 timestamp
    datafile_mtime: str
    releasetitle: str
    releasetype: str
    releasedate: MusicDate | None
    originaldate: MusicDate | None
    compositiondate: MusicDate | MusicDateRange | None
    recordingdate: MusicDate | MusicDateRange | None
    edition: str | None
    catalognumber: str | None
    media: str | None
    new: bool
    favorite: bool
    rating: int | None
    disctotal: int
    genres: list[str]
    parent_genres: list[str]
    secondary_genres: list[str]
    parent_secondary_genres: list[str]
    descriptors: list[str]
    labels: list[str]
    releaseartists: ArtistMapping
    metahash: str


@dataclasses.dataclass(slots=True)
class Track:
    id: str
    source_path: Path
    source_mtime: str
    tracktitle: str
    tracknumber: str
    tracktotal: int
    discnumber: str
    duration_seconds: int
    trackartists: ArtistMapping
    metahash: str

    release: Release


@dataclasses.dataclass(slots=True)
class Collage:
    name: str
    source_mtime: str


@dataclasses.dataclass(slots=True)
class Playlist:
    name: str
    source_mtime: str
    cover_path: Path | None


@dataclasses.dataclass(slots=True, frozen=True)
class GenreEntry:
    genre: str
    only_new_releases: bool


@dataclasses.dataclass(slots=True, frozen=True)
class DescriptorEntry:
    descriptor: str
    only_new_releases: bool


@dataclasses.dataclass(slots=True, frozen=True)
class LabelEntry:
    label: str
    only_new_releases: bool
