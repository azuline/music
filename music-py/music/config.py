"""
The config module provides the config spec and parsing logic.

We take special care to optimize the configuration experience: Music provides detailed errors when an
invalid configuration is detected, and emits warnings when unrecognized keys are found.
"""

from __future__ import annotations

import functools
from dataclasses import dataclass, field
from pathlib import Path
from typing import Literal

from music import _rust
from music._rust import (
    ConfigDecodeError as ConfigDecodeError,
    ConfigNotFoundError as ConfigNotFoundError,
    InvalidConfigValueError as InvalidConfigValueError,
    MissingConfigKeyError as MissingConfigKeyError,
)
from music.rule_parser import Matcher, MatcherExpression, Pattern, Rule
from music.templates import (
    InvalidPathTemplateError,
    PathTemplateConfig,
    PathTemplateTriad,
)

VirtualViewEntity = Literal["release", "track", "artist", "genre", "descriptor", "label", "collage", "playlist"]

# The path templates that can be set on a view. Tracks and playlists are flat lists of tracks.
VIEW_TEMPLATE_KEYS: dict[VirtualViewEntity, list[str]] = {
    "release": ["release", "track", "all_tracks"],
    "track": ["track"],
    "artist": ["release", "track", "all_tracks"],
    "genre": ["release", "track", "all_tracks"],
    "descriptor": ["release", "track", "all_tracks"],
    "label": ["release", "track", "all_tracks"],
    "collage": ["release", "track", "all_tracks"],
    "playlist": ["track"],
}


@dataclass(frozen=True)
class VirtualViewConfig:
    """
    A top-level directory of the virtual filesystem.

    A view lists every entity of one kind. If it has a matcher, it only lists the releases and tracks
    that match, and the entities that have at least one of them. Collage and playlist views cannot
    have a matcher.
    """

    # The name of the directory.
    name: str
    entity: VirtualViewEntity
    # Views are part of the virtual filesystem's cache keys, so they must be hashable. Names are
    # unique, so we can exclude the unhashable fields.
    matcher: MatcherExpression | None = field(hash=False)
    # Views without release directories only use the `track` template. See VIEW_TEMPLATE_KEYS.
    path_templates: PathTemplateTriad = field(hash=False, repr=False)

    @classmethod
    def defaults(cls, t: PathTemplateConfig) -> list[VirtualViewConfig]:
        """The views to use when none are configured. They are documented in VIRTUAL_FILESYSTEM.md."""

        def strict(tag: Literal["new", "favorite", "releasetype"], value: str) -> Matcher:
            return Matcher([tag], Pattern(value, strict=True))

        return [
            cls("1. Releases", "release", None, t.releases),
            cls("1. Releases - New", "release", strict("new", "true"), t.releases_new),
            cls("1. Releases - Favorites", "release", strict("favorite", "true"), t.releases_favorite),
            cls("1. Releases - Added On", "release", None, t.releases_added_on),
            cls("1. Releases - Released On", "release", None, t.releases_released_on),
            cls("2. Artists", "artist", None, t.artists),
            cls("3. Genres", "genre", None, t.genres),
            cls("4. Descriptors", "descriptor", None, t.descriptors),
            cls("5. Labels", "label", None, t.labels),
            cls("6. Loose Tracks", "release", strict("releasetype", "loosetrack"), t.loose_tracks),
            cls("7. Collages", "collage", None, t.collages),
            cls("8. Playlists", "playlist", None, cls.default_templates("playlist", t)),
        ]

    @staticmethod
    def default_templates(entity: VirtualViewEntity, t: PathTemplateConfig) -> PathTemplateTriad:
        """The templates of a configured view that does not set its own."""
        if entity == "track":
            return PathTemplateTriad(t.releases.release, t.releases.all_tracks, t.releases.all_tracks)
        if entity == "playlist":
            return PathTemplateTriad(t.collages.release, t.playlists, t.playlists)
        return {
            "release": t.releases,
            "artist": t.artists,
            "genre": t.genres,
            "descriptor": t.descriptors,
            "label": t.labels,
            "collage": t.collages,
        }[entity]


@dataclass(frozen=True)
class VirtualFSConfig:
    mount_dir: Path

    # The top-level directories, in order.
    views: list[VirtualViewConfig]

    artists_whitelist: list[str] | None
    genres_whitelist: list[str] | None
    descriptors_whitelist: list[str] | None
    labels_whitelist: list[str] | None
    artists_blacklist: list[str] | None
    genres_blacklist: list[str] | None
    descriptors_blacklist: list[str] | None
    labels_blacklist: list[str] | None
    # Names prefixed with `pinned_prefix` in their virtual filesystem views so that they sort first.
    artists_pinned: list[str]
    genres_pinned: list[str]
    descriptors_pinned: list[str]
    labels_pinned: list[str]
    pinned_prefix: str

    hide_genres_with_only_new_releases: bool
    hide_descriptors_with_only_new_releases: bool
    hide_labels_with_only_new_releases: bool


@dataclass(frozen=True)
class Config:
    music_source_dir: Path
    cache_dir: Path
    # Maximum parallel threads for cache updates and tag writes. Defaults to nproc.
    max_proc: int
    ignore_release_directories: list[str]

    rename_source_files: bool
    extract_embedded_cover_arts: bool
    max_filename_bytes: int
    cover_art_stems: list[str]
    valid_art_exts: list[str]
    write_parent_genres: bool

    # A map from parent artist -> subartists.
    artist_aliases_map: dict[str, list[str]]
    # A map from subartist -> parent artists.
    artist_aliases_parents_map: dict[str, list[str]]

    # A map from parent label -> sublabels.
    label_aliases_map: dict[str, list[str]]
    # A map from sublabel -> parent labels.
    label_aliases_parents_map: dict[str, list[str]]

    path_templates: PathTemplateConfig
    stored_metadata_rules: list[Rule]

    vfs: VirtualFSConfig

    @classmethod
    def parse(cls, config_path_override: Path | None = None) -> Config:
        # As we parse, delete consumed values from the data dictionary. If any are left over at the
        # end of the config, warn that unknown config keys were found.
        return _rust.config_parse(cls, config_path_override)

    @functools.cached_property
    def valid_cover_arts(self) -> list[str]:
        return [s + "." + e for s in self.cover_art_stems for e in self.valid_art_exts]

    @functools.cached_property
    def cache_database_path(self) -> Path:
        return self.cache_dir / "cache.sqlite3"

    @functools.cached_property
    def watchdog_pid_path(self) -> Path:
        return self.cache_dir / "watchdog.pid"

    @functools.cached_property
    def vfs_pids_dir(self) -> Path:
        # One file per mounted virtual filesystem, named after the PID of its process.
        return self.cache_dir / "vfs-pids"

    def validate_path_templates_expensive(self) -> None:
        """
        Validate all the path templates. This is expensive, so we don't do it when reading the
        configuration, only on demand.
        """
        try:
            self.path_templates.parse()
        except InvalidPathTemplateError as e:
            raise InvalidConfigValueError(f"Invalid path template in for template {e.key}: {e}") from e
        for i, view in enumerate(self.vfs.views):
            try:
                view.path_templates.parse()
            except InvalidPathTemplateError as e:
                raise InvalidConfigValueError(
                    f"Invalid path template in vfs.views: view {i + 1} ({view.name}): template {e.key}: {e}"
                ) from e
