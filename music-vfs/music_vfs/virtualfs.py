"""
The virtualfs module renders a virtual filesystem from the read cache. It is written in an
Object-Oriented style, against my typical sensibilities, because that's how the FUSE libraries tend
to be implemented. But it's OK :)

Since this is a pretty hefty module, we'll cover the organization. This module contains 9 classes:

1. TTLCache: A wrapper around dict that expires key/value pairs after a given TTL.

2. VirtualPath: A semantic representation of a path in the virtual filesystem along with a parser.
   All virtual filesystem paths are parsed by this class into a far more ergonomic dataclass.

3. VirtualNameGenerator: A class that generates virtual directory and filenames given releases and
   tracks, and maintains inverse mappings for resolving release IDs from virtual paths.

4. Sanitizer: A class that converts artist/genre/descriptor/label names into virtual directory names
   (sanitized, and prefixed with `vfs.pinned_prefix` if pinned) and maintains the inverse mapping for core library
   calls.

5. "CanShow"er: An abstraction that encapsulates the logic of whether an artist, genre, or label
   should be shown in their respective virtual views, based on the whitelist/blacklist configuration
   parameters.

6. FileHandleGenerator: A class that keeps generates new file handles. It is a counter that wraps
   back to 5 when the file handles exceed ~10k, as to avoid any overflows.

7. MusicLogicalCore: A logical representation of Music's filesystem logic, freed from the annoying
   implementation details that a low-level library like `llfuse` comes with.

8. INodeMapper: A class that tracks the INode <-> Path mappings. It is used to convert inodes to
   paths in VirtualFS.

9. VirtualFS: The main Virtual Filesystem class, which manages the annoying implementation details
   of a low-level virtual filesystem, and delegates logic to the above classes. It uses INodeMapper
   and VirtualPath to translate inodes into semantically useful dataclasses, and then passes them
   into MusicLogicalCore.
"""

from __future__ import annotations

import collections
import contextlib
import dataclasses
import errno
import fcntl
import logging
import multiprocessing
import os
import random
import re
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal, TypeVar, cast

import llfuse
from music import (
    SUPPORTED_AUDIO_EXTENSIONS,
    AudioTags,
    Config,
    InvalidConfigValueError,
    Matcher,
    MusicError,
    PathContext,
    PathTemplate,
    Pattern,
    Release,
    TagEntity,
    Track,
    VirtualViewConfig,
    VirtualViewEntity,
    add_release_to_collage,
    add_track_to_playlist,
    artist_exists,
    create_collage,
    create_playlist,
    delete_collage,
    delete_playlist,
    delete_playlist_cover_art,
    delete_release,
    descriptor_exists,
    evaluate_release_template,
    evaluate_track_template,
    find_releases_matching_rule,
    find_releases_with_matching_track,
    find_tracks_matching_rule,
    genre_exists,
    get_collage,
    get_collage_releases,
    get_playlist,
    get_playlist_tracks,
    get_release,
    get_track,
    get_tracks_of_release,
    get_tracks_of_releases,
    label_exists,
    list_artists,
    list_collages,
    list_descriptors,
    list_genres,
    list_labels,
    list_playlists,
    list_releases,
    list_tag_entities_of_releases,
    list_tracks,
    make_release_logtext,
    make_track_logtext,
    matches_pattern,
    maybe_invalidate_cache_database,
    normalize_unicode,
    release_within_collage,
    remove_release_from_collage,
    remove_track_from_playlist,
    rename_collage,
    rename_playlist,
    sanitize_dirname,
    sanitize_filename,
    set_playlist_cover_art,
    set_release_cover_art,
    track_within_playlist,
    track_within_release,
    update_cache,
    update_cache_for_releases,
)

logger = logging.getLogger(__name__)

STORED_DATA_FILE_REGEX = re.compile(r"\.rose\.([^.]+)\.toml")


# The signal that tells a mounted virtual filesystem to reload its configuration. llfuse reserves
# SIGHUP (stop serving and unmount) and SIGUSR1 (internal) while the filesystem is mounted.
RELOAD_SIGNAL = signal.SIGUSR2

K = TypeVar("K")
V = TypeVar("V")
T = TypeVar("T")


class TTLCache[K, V]:
    """
    TTLCache is a dictionary with a time-to-live (TTL) for each key/value pair. After the TTL
    passes, the key/value pair is no longer accessible.

    We do not currently free entries in this cache, because we expect little churn to occur in
    entries in normal operation. We do not have a great time to clear the cache that does not affect
    performance. We will probably implement freeing entries later when we give more of a shit or
    someone complains about the memory usage. I happen to have a lot of free RAM!
    """

    def __init__(self, ttl_seconds: int = 5):
        self.ttl_seconds = ttl_seconds
        self.__backing: dict[K, tuple[V, float]] = {}

    def __contains__(self, key: K) -> bool:
        try:
            _, insert_time = self.__backing[key]
        except KeyError:
            return False
        return time.time() - insert_time <= self.ttl_seconds

    def __getitem__(self, key: K) -> V:
        v, insert_time = self.__backing[key]
        if time.time() - insert_time > self.ttl_seconds:
            raise KeyError(key)
        self.__backing[key] = (v, time.time())
        return v

    def __setitem__(self, key: K, value: V) -> None:
        self.__backing[key] = (value, time.time())

    def __delitem__(self, key: K) -> None:
        del self.__backing[key]

    def get(self, key: K, default: T) -> V | T:
        try:
            return self[key]
        except KeyError:
            return default


ALL_TRACKS = "!All Tracks"

# The levels of the directory tree inside of a view, as fields on VirtualPath.
VIEW_LEVELS: dict[VirtualViewEntity, list[str]] = {
    "release": ["release", "file"],
    "track": ["file"],
    "artist": ["artist", "release", "file"],
    "genre": ["genre", "release", "file"],
    "descriptor": ["descriptor", "release", "file"],
    "label": ["label", "release", "file"],
    "collage": ["collage", "release", "file"],
    "playlist": ["playlist", "file"],
}


@dataclass(frozen=True, slots=True)
class VirtualPath:
    # The view that the path is in. None is the root directory, which lists the views.
    view: VirtualViewConfig | None = None
    artist: str | None = None
    genre: str | None = None
    descriptor: str | None = None
    label: str | None = None
    collage: str | None = None
    playlist: str | None = None
    # Release may be set to `ALL_TRACKS`, in which case it is never attempted to be resolved to a
    # release. Instead, it is treated as a special directory. There may be name conflicts; I don't
    # care.
    release: str | None = None
    file: str | None = None

    @property
    def release_parent(self) -> VirtualPath:
        """Parent path of a release: Used as an input to the VirtualNameGenerator."""
        return VirtualPath(
            view=self.view,
            artist=self.artist,
            genre=self.genre,
            descriptor=self.descriptor,
            label=self.label,
            collage=self.collage,
        )

    @property
    def track_parent(self) -> VirtualPath:
        """Parent path of a track: Used as an input to the VirtualNameGenerator."""
        return VirtualPath(
            view=self.view,
            artist=self.artist,
            genre=self.genre,
            descriptor=self.descriptor,
            label=self.label,
            collage=self.collage,
            playlist=self.playlist,
            release=self.release,
        )

    @property
    def entity_parent(self) -> VirtualPath:
        """Parent path of an artist, genre, descriptor, or label: Used as an input to the Sanitizer."""
        return VirtualPath(view=self.view)

    @classmethod
    def parse(cls, c: Config, path: Path) -> VirtualPath:
        # Do not use `Path.resolve`: these are paths in the virtual filesystem, so they must not
        # follow the symlinks of the host filesystem (e.g. for a view named `bin`).
        parts = os.path.normpath(path).split("/")[1:]  # First part is always empty string.

        if len(parts) == 1 and parts[0] == "":
            return VirtualPath()

        view = next((v for v in c.vfs.views if v.name == parts[0]), None)
        if view is None:
            raise llfuse.FUSEError(errno.ENOENT)

        # Let's abort early if we recognize a path that we _know_ is not valid. This is because
        # invalid file accesses trigger a recalculation of virtual file paths, which we decided to
        # do under the assumption that invalid file accesses would be _rare_. That's not true if we
        # keep getting requests for these stupid paths from shell plugins.
        if len(parts) > 1 and parts[-1] in [".git", ".DS_Store", ".Trash", ".Trash-1000", "HEAD", ".envrc"]:
            logger.debug(
                f"Raising ENOENT early in the VirtualPath parser because last path part {parts[-1]} in blacklist."
            )
            raise llfuse.FUSEError(errno.ENOENT)

        levels = VIEW_LEVELS[view.entity]
        if len(parts) - 1 > len(levels):
            raise llfuse.FUSEError(errno.ENOENT)
        return VirtualPath(view=view, **dict(zip(levels, parts[1:], strict=False)))


class VirtualNameGenerator:
    """
    Generates virtual dirnames and filenames for releases and tracks, and maintains an inverse
    mapping for looking up release/track UUIDs from their virtual paths.

    This object's data has the following lifecycle:

    1. MusicLogicalCore calls `list_virtual_x_paths` to generate all paths in a directory.
    2. Once generated, path->ID can be looked up.

    This means that MusicLogicalCore is responsible for invoking `list_virtual_x_paths` upon cache
    misses / missing file accesses. We end up invoking `list_virtual_x_path` whenever a non-existent
    path is getattr'ed, which is somewhat excessive, however, we can decouple the virtual templates
    from the cache this way, and the lookup _miss_ case should be rather rare in normal operations

    The VirtualNameGenerator also remembers all previous path mappings for 2 hours since last use.
    This allows Music to continue to serving accesses to old paths, even after the file metadata
    changed. This is useful, for example, if a directory or file is renamed (due to a metadata
    change) while its tracks are in a mpv playlist. mpv's requests to the old paths will still
    resolve, but the old paths will not show up in a readdir call. If old paths collide with new
    paths, new paths will take precedence.
    """

    def __init__(self, config: Config, sanitizer: Sanitizer):
        # fmt: off
        self._config = config
        self._sanitizer = sanitizer
        # These are the stateful maps that we use to remember path mappings. They are maps from the
        # (parent_path, virtual path) -> entity ID.
        #
        # Entries expire after 2 hours, which implements the "serve accesses to previous paths"
        # behavior as specified in the class docstring.
        self._release_store: TTLCache[tuple[VirtualPath, str], str] = TTLCache(ttl_seconds=60 * 60 * 2)
        self._track_store: TTLCache[tuple[VirtualPath, str], str] = TTLCache(ttl_seconds=60 * 60 * 2)
        # Cache template evaluations because they're expensive.
        self._release_template_eval_cache: dict[tuple[VirtualPath, PathTemplate, str, str | None], str] = {}
        self._track_template_eval_cache: dict[tuple[VirtualPath, PathTemplate, str, str | None], str] = {}
        # fmt: on

    def list_release_paths(
        self,
        release_parent: VirtualPath,
        releases: list[Release],
    ) -> Iterator[tuple[Release, str]]:
        """
        Given a parent directory and a list of releases, calculates the virtual directory names
        for those releases, and returns a zipped iterator of the releases and their virtual
        directory names.
        """
        assert release_parent.view is not None
        template = release_parent.view.path_templates.release
        # For collision number generation.
        seen: set[str] = {ALL_TRACKS}
        prefix_pad_size = len(str(len(releases)))
        for idx, release in enumerate(releases):
            logtext = make_release_logtext(
                title=release.releasetitle,
                releasedate=release.releasedate,
                artists=release.releaseartists,
            )

            # Generate a position if we're in a collage.
            position = None
            if release_parent.collage:
                position = f"{str(idx + 1).zfill(prefix_pad_size)}"

            # Generate the virtual name.
            time_start = time.time()
            cachekey = (release_parent, template, release.metahash, position)
            try:
                vname = self._release_template_eval_cache[cachekey]
                logger.debug(
                    f"VNAMES: Reused cached virtual dirname {vname} for release {logtext} in {time.time() - time_start} seconds"
                )
            except KeyError:
                context = PathContext(
                    genre=self._sanitizer.unsanitize(
                        "genre",
                        release_parent.genre,
                        release_parent.entity_parent,
                    )
                    if release_parent.genre
                    else None,
                    descriptor=self._sanitizer.unsanitize(
                        "descriptor",
                        release_parent.descriptor,
                        release_parent.entity_parent,
                    )
                    if release_parent.descriptor
                    else None,
                    label=self._sanitizer.unsanitize(
                        "label",
                        release_parent.label,
                        release_parent.entity_parent,
                    )
                    if release_parent.label
                    else None,
                    artist=self._sanitizer.unsanitize(
                        "artist",
                        release_parent.artist,
                        release_parent.entity_parent,
                    )
                    if release_parent.artist
                    else None,
                    collage=release_parent.collage,
                    playlist=None,
                )
                vname = evaluate_release_template(template, release, context, position)
                vname = sanitize_dirname(self._config, vname, False)
                self._release_template_eval_cache[cachekey] = vname
                logger.debug(
                    f"VNAMES: Generated virtual dirname {vname} for release {logtext} in {time.time() - time_start} seconds"
                )

            # Handle name collisions by appending a unique discriminator to the end.
            original_vname = vname
            collision_no = 2
            while True:
                if vname not in seen:
                    break
                vname = f"{original_vname} [{collision_no}]"
                collision_no += 1
                logger.debug(f"VNAMES: Added collision number to virtual dirname {vname}")

            # Store the generated release name in the cache.
            time_start = time.time()
            self._release_store[(release_parent, vname)] = release.id
            seen.add(vname)
            logger.debug(f"VNAMES: Time cost of storing the virtual dirname: {time.time() - time_start=} seconds")

            yield release, vname

    def list_track_paths(
        self,
        track_parent: VirtualPath,
        tracks: list[Track],
    ) -> Iterator[tuple[Track, str]]:
        """
        Given a parent directory and a list of tracks, calculates the virtual filenames for those
        tracks, and returns a zipped iterator of the tracks and their virtual filenames.
        """
        assert track_parent.view is not None
        templates = track_parent.view.path_templates
        template = templates.all_tracks if track_parent.release == ALL_TRACKS else templates.track
        # For collision number generation.
        seen: set[str] = set()
        prefix_pad_size = len(str(len(tracks)))
        for idx, track in enumerate(tracks):
            logtext = make_track_logtext(
                title=track.tracktitle,
                artists=track.trackartists,
                releasedate=track.release.releasedate,
                suffix=track.source_path.suffix,
            )

            # Generate a position if we're in a playlist.
            position = None
            if track_parent.playlist:
                position = f"{str(idx + 1).zfill(prefix_pad_size)}"
            # Generate the virtual filename.
            time_start = time.time()
            cachekey = (track_parent, template, track.metahash, position)
            try:
                vname = self._track_template_eval_cache[cachekey]
            except KeyError:
                context = PathContext(
                    genre=self._sanitizer.unsanitize(
                        "genre",
                        track_parent.genre,
                        track_parent.entity_parent,
                    )
                    if track_parent.genre
                    else None,
                    descriptor=self._sanitizer.unsanitize(
                        "descriptor",
                        track_parent.descriptor,
                        track_parent.entity_parent,
                    )
                    if track_parent.descriptor
                    else None,
                    label=self._sanitizer.unsanitize(
                        "label",
                        track_parent.label,
                        track_parent.entity_parent,
                    )
                    if track_parent.label
                    else None,
                    artist=self._sanitizer.unsanitize(
                        "artist",
                        track_parent.artist,
                        track_parent.entity_parent,
                    )
                    if track_parent.artist
                    else None,
                    collage=track_parent.collage,
                    playlist=track_parent.playlist,
                )
                vname = evaluate_track_template(template, track, context, position)
                vname = sanitize_filename(self._config, vname, False)
                logger.debug(
                    f"VNAMES: Generated virtual filename {vname} for track {logtext} in {time.time() - time_start} seconds"
                )
                self._track_template_eval_cache[cachekey] = vname

            # And in case of a name collision, add an extra number at the end. Iterate to find
            # the first unused number.
            original_vname = vname
            collision_no = 2
            while True:
                if vname not in seen:
                    break
                # Write the collision number before the file extension.
                pov = Path(original_vname)
                vname = f"{pov.stem} [{collision_no}]{pov.suffix}"
                collision_no += 1
                logger.debug(f"VNAMES: Added collision number to virtual filepath {vname}")
            seen.add(vname)

            # Store the generated track name in the cache.
            time_start = time.time()
            self._track_store[(track_parent, vname)] = track.id
            seen.add(vname)
            logger.debug(f"VNAMES: Time cost of storing the virtual filename: {time.time() - time_start=} seconds")

            yield track, vname

    def lookup_release(self, p: VirtualPath) -> str | None:
        """Given a release path, return the associated release ID."""
        assert p.release is not None
        try:
            # Bumps the expiration time for another 15 minutes.
            r = self._release_store[(p.release_parent, p.release)]
            logger.debug(f"VNAMES: Successfully resolved release virtual name {p} to {r}")
            return r
        except KeyError:
            logger.debug(f"VNAMES: Failed to resolve release virtual name {p}")
            return None

    def lookup_track(self, p: VirtualPath) -> str | None:
        """Given a track path, return the associated track ID."""
        assert p.file is not None
        try:
            # Bumps the expiration time for another 15 minutes.
            r = self._track_store[(p.track_parent, p.file)]
            logger.debug(f"VNAMES: Successfully resolved track virtual name {p} to {r}")
            return r
        except KeyError:
            logger.debug(f"VNAMES: Failed to resolve track virtual name {p}")
            return None


class Sanitizer:
    """
    Converts artist/genre/descriptor/label names into their virtual directory names and back. The
    virtual directory name is the sanitized name, prefixed with `vfs.pinned_prefix` if the name is pinned in the
    configuration so that it sorts to the top of its view. The mappings are kept per entity type, as
    the same name may be pinned as an artist but not as a label. The inverse mapping is also kept per
    view, as names that are the same once sanitized may each be listed in a different view.
    """

    def __init__(self, config: Config, music: MusicLogicalCore) -> None:
        self._config = config
        self._music = music
        self._pinned: dict[TagEntity, set[str]] = {
            "artist": set(config.vfs.artists_pinned),
            "genre": set(config.vfs.genres_pinned),
            "descriptor": set(config.vfs.descriptors_pinned),
            "label": set(config.vfs.labels_pinned),
        }
        self._to_sanitized: dict[tuple[TagEntity, str], str] = {}
        self._to_unsanitized: dict[tuple[VirtualPath, TagEntity, str], str] = {}

    def sanitize(self, entity: TagEntity, unsanitized: str, parent: VirtualPath) -> str:
        try:
            sanitized = self._to_sanitized[entity, unsanitized]
        except KeyError:
            sanitized = sanitize_dirname(self._config, unsanitized, enforce_maxlen=True)
            if unsanitized in self._pinned[entity]:
                # Normalize again, as the prefix may combine with the start of the name.
                sanitized = normalize_unicode(self._config.vfs.pinned_prefix + sanitized)
            self._to_sanitized[entity, unsanitized] = sanitized
        self._to_unsanitized[parent, entity, sanitized] = unsanitized
        return sanitized

    def unsanitize(self, entity: TagEntity, sanitized: str, parent: VirtualPath) -> str:
        with contextlib.suppress(KeyError):
            return self._to_unsanitized[parent, entity, sanitized]

        # This should never happen for a valid path.
        logger.debug(f"SANITIZER: Failed to find corresponding unsanitized string for '{sanitized}'.")
        logger.debug(f"SANITIZER: Invoking readdir before retrying unsanitized resolution on {sanitized}")
        # Performant way to consume an iterator completely.
        collections.deque(self._music.readdir(parent), maxlen=0)
        logger.debug(f"SANITIZER: Finished readdir call: retrying file virtual name resolution on {sanitized}")
        try:
            return self._to_unsanitized[parent, entity, sanitized]
        except KeyError as e:
            raise llfuse.FUSEError(errno.ENOENT) from e


class CanShower:
    """
    I'm great at naming things. This is "can show"-er, determining whether we can show an
    artist/genre/label based on the configured whitelists and blacklists.
    """

    def __init__(self, config: Config):
        self._config = config
        self._artist_w = None
        self._artist_b = None
        self._genre_w = None
        self._genre_b = None
        self._descriptor_w = None
        self._descriptor_b = None
        self._label_w = None
        self._label_b = None

        if config.vfs.artists_whitelist:
            self._artist_w = set(config.vfs.artists_whitelist)
        if config.vfs.artists_blacklist:
            self._artist_b = set(config.vfs.artists_blacklist)
        if config.vfs.genres_whitelist:
            self._genre_w = set(config.vfs.genres_whitelist)
        if config.vfs.genres_blacklist:
            self._genre_b = set(config.vfs.genres_blacklist)
        if config.vfs.descriptors_whitelist:
            self._descriptor_w = set(config.vfs.descriptors_whitelist)
        if config.vfs.descriptors_blacklist:
            self._descriptor_b = set(config.vfs.descriptors_blacklist)
        if config.vfs.labels_whitelist:
            self._label_w = set(config.vfs.labels_whitelist)
        if config.vfs.labels_blacklist:
            self._label_b = set(config.vfs.labels_blacklist)

    def artist(self, artist: str) -> bool:
        if self._artist_w:
            return artist in self._artist_w
        elif self._artist_b:
            return artist not in self._artist_b
        return True

    def genre(self, genre: str) -> bool:
        if self._genre_w:
            return genre in self._genre_w
        elif self._genre_b:
            return genre not in self._genre_b
        return True

    def descriptor(self, descriptor: str) -> bool:
        if self._descriptor_w:
            return descriptor in self._descriptor_w
        elif self._descriptor_b:
            return descriptor not in self._descriptor_b
        return True

    def label(self, label: str) -> bool:
        if self._label_w:
            return label in self._label_w
        elif self._label_b:
            return label not in self._label_b
        return True


class FileHandleManager:
    """
    FileDescriptorGenerator generates file descriptors and handles wrapping so that we do not go
    over the int size. Assumes that we do not cycle 10k file descriptors before the first descriptor
    is released.
    """

    def __init__(self) -> None:
        self._state = 10
        # Fake sentinel for file handler. The VirtualFS class implements this file handle as a black
        # hole.
        self.dev_null = 9
        # We translate Music's Virtual Filesystem file handles to the host machine file handles. This
        # means that every file handle from the host system has a corresponding "wrapper" file
        # handle in Music, and we only return Music's file handles from the virtual fs.
        #
        # When we receive a Music file handle that maps to a host filesystem operation, we "unwrap"
        # the file handle back to the host file handle, and then use it.
        #
        # This prevents any accidental collisions, where Music generates a file handle that ends up
        # being the same number as a file handle that the host system generates.
        self._music_to_host_map: dict[int, int] = {}

    def next(self) -> int:
        self._state = max(10, self._state + 1 % 10_000)
        return self._state

    def wrap_host(self, host_fh: int) -> int:
        music_fh = self.next()
        self._music_to_host_map[music_fh] = host_fh
        return music_fh

    def unwrap_host(self, music_fh: int) -> int:
        try:
            return self._music_to_host_map[music_fh]
        except KeyError as e:
            raise llfuse.FUSEError(errno.EBADF) from e


FileCreationSpecialOp = Literal["add-track-to-playlist", "new-cover-art"]


class MusicLogicalCore:
    def __init__(self, config: Config, fhandler: FileHandleManager):
        self.fhandler = fhandler
        self.reload(config)
        # This map stores the state for "file creation" operations. We currently have two file
        # creation operations:
        #
        # 1. Add Track to Playlist: Because track filenames are not globally unique, the best way to
        #    figure out the track ID is to record the data written, and then parse the written bytes
        #    to find the track ID.
        # 2. New Cover Art: When replacing the cover art of a release or playlist, the new cover art
        #    may have a different "filename" from the virtual `cover.{ext}` filename. We accept any
        #    of the supported filenames as configured by the user. When a new file matching the
        #    cover art filenames is written, it replaces the existing cover art.
        #
        # In order to be able to inspect the written bytes, we must store state across several
        # syscalls (open, write, release). So the process goes:
        #
        # 1. Upon file open, if the syscall matches one of the supported file creation operations,
        #    store the file descriptor in this map instead.
        # 2. On subsequent write requests to the same path and sentinel file descriptor, take the
        #    bytes-to-write and store them in the map.
        # 3. On release, process the written bytes and execute the real operation against the music
        #    library.
        #
        # The state is a mapping of fh -> (operation, identifier, ext, bytes). Identifier is typed
        # based on the operation, and is used to identify the playlist/release being modified.
        self.file_creation_special_ops: dict[int, tuple[FileCreationSpecialOp, Any, str, bytearray]] = {}
        # We want to trigger a cache update whenever we notice that a file has been updated through
        # the virtual filesystem. To do this, we insert the file handle and release ID on open, and
        # then trigger the cache update on release. We use this variable to transport that state
        # between the two syscalls.
        self.update_release_on_fh_close: dict[int, str] = {}
        super().__init__()

    def reload(self, config: Config) -> None:
        """
        Swap in a new configuration. Everything derived from the configuration is rebuilt: virtual
        names, sanitized names, and the whitelists and blacklists. The state of open file handles
        is kept, so that a write that started under the old configuration still completes.
        """
        self.config = config
        self.sanitizer = Sanitizer(config, self)
        self.vnames = VirtualNameGenerator(config, self.sanitizer)
        self.can_show = CanShower(config)

    @staticmethod
    def stat(mode: Literal["dir", "file"], realpath: Path | None = None) -> dict[str, Any]:
        attrs: dict[str, Any] = {}
        attrs["st_mode"] = (stat.S_IFDIR | 0o755) if mode == "dir" else (stat.S_IFREG | 0o644)
        attrs["st_nlink"] = 4
        attrs["st_uid"] = os.getuid()
        attrs["st_gid"] = os.getgid()

        attrs["st_size"] = 4096
        attrs["st_atime_ns"] = 0.0
        attrs["st_mtime_ns"] = 0.0
        attrs["st_ctime_ns"] = 0.0
        if realpath:
            with contextlib.suppress(FileNotFoundError):
                s = realpath.stat()
                attrs["st_size"] = s.st_size
                attrs["st_atime_ns"] = s.st_atime
                attrs["st_mtime_ns"] = s.st_mtime
                attrs["st_ctime_ns"] = s.st_ctime

        return attrs

    def _get_track_id(self, p: VirtualPath) -> str:
        """Common logic that gets called for each track."""
        track_id = self.vnames.lookup_track(p)
        if not track_id:
            logger.debug(f"LOGICAL: Invoking readdir before retrying file virtual name resolution on {p}")
            # Performant way to consume an iterator completely.
            collections.deque(self.readdir(p.track_parent), maxlen=0)
            logger.debug(f"LOGICAL: Finished readdir call: retrying file virtual name resolution on {p}")
            track_id = self.vnames.lookup_track(p)
            if not track_id:
                raise llfuse.FUSEError(errno.ENOENT)

        return track_id

    def _getattr_release(self, p: VirtualPath) -> dict[str, Any]:
        """Common logic that gets called for each release."""
        release_id = self.vnames.lookup_release(p)
        if not release_id:
            logger.debug(f"LOGICAL: Invoking readdir before retrying release virtual name resolution on {p}")
            # Performant way to consume an iterator completely.
            collections.deque(self.readdir(p.release_parent), maxlen=0)
            logger.debug(f"LOGICAL: Finished readdir call: retrying release virtual name resolution on {p}")
            release_id = self.vnames.lookup_release(p)
            if not release_id:
                raise llfuse.FUSEError(errno.ENOENT)

        release = get_release(self.config, release_id)
        # Handle a potential release deletion here.
        if release is None:
            logger.debug("LOGICAL: Resolved release_id does not exist in cache")
            raise llfuse.FUSEError(errno.ENOENT)

        # If no file, return stat for the release dir.
        if not p.file:
            return self.stat("dir", release.source_path)
        # Look for files:
        if release.cover_image_path and p.file == f"cover{release.cover_image_path.suffix}":
            return self.stat("file", release.cover_image_path)
        if p.file == f".rose.{release.id}.toml":
            return self.stat("file")
        track_id = self._get_track_id(p)
        if not track_within_release(self.config, track_id, release.id):
            logger.debug("LOGICAL: Resolved track_id not found in the given release")
            raise llfuse.FUSEError(errno.ENOENT)
        if track := get_track(self.config, track_id):
            return self.stat("file", track.source_path)
        raise MusicError("Impossible: Resolved track_id after track_within_release check does not exist")

    def _getattr_track_outside_release(self, p: VirtualPath) -> dict[str, Any]:
        """
        Common logic that gets called for each track in a playlist, a track view, or an `!All Tracks`
        directory. The name stores remember old paths, so test that the track still belongs here.
        """
        assert p.view is not None
        track_id = self._get_track_id(p)
        matchers = [p.view.matcher] if p.view.matcher else []
        if entity := self._get_tag_entity(p):
            tag, name = entity
            matchers.append(Matcher([tag], Pattern(name, strict=True)))
        for matcher in matchers:
            if not find_tracks_matching_rule(self.config, matcher, track_ids=[track_id]):
                logger.debug(f"LOGICAL: Resolved track_id no longer matches {matcher}")
                raise llfuse.FUSEError(errno.ENOENT)
        if track := get_track(self.config, track_id):
            return self.stat("file", track.source_path)
        raise llfuse.FUSEError(errno.ENOENT)

    def getattr(self, p: VirtualPath) -> dict[str, Any]:
        logger.debug(f"LOGICAL: Received getattr for {p=}")

        # Root
        if p.view is None:
            return self.stat("dir")

        # Playlists
        if p.playlist:
            playlist = get_playlist(self.config, p.playlist)
            if not playlist:
                raise llfuse.FUSEError(errno.ENOENT)
            if p.file:
                if playlist.cover_path and f"cover{playlist.cover_path.suffix}" == p.file:
                    return self.stat("file", playlist.cover_path)
                track_id = self._get_track_id(p)
                if not track_within_playlist(self.config, track_id, p.playlist):
                    raise llfuse.FUSEError(errno.ENOENT)
                return self._getattr_track_outside_release(p)
            return self.stat("dir")

        # Collages
        if p.collage:
            if not get_collage(self.config, p.collage):
                raise llfuse.FUSEError(errno.ENOENT)
            if p.release == ALL_TRACKS and p.file:
                track = get_track(self.config, self._get_track_id(p))
                if not track or not release_within_collage(self.config, track.release.id, p.collage):
                    raise llfuse.FUSEError(errno.ENOENT)

        # Artists, Genres, Descriptors, and Labels
        if entity := self._get_tag_entity(p):
            tag, name = entity
            if not self._tag_entity_exists(tag, name):
                raise llfuse.FUSEError(errno.ENOENT)
            # Test the entity against the view's matcher for its own directory and its `!All Tracks`
            # directory. Releases resolve through the name stores, which only contain names that were
            # listed in this view.
            is_entity_dir = not p.file and (p.release is None or p.release == ALL_TRACKS)
            release_ids = self._matching_release_ids(p.view) if is_entity_dir else None
            if release_ids is not None and not any(
                r.id in release_ids
                for r in find_releases_matching_rule(self.config, self._release_matcher_for_tag_entity(tag, name))
            ):
                raise llfuse.FUSEError(errno.ENOENT)

        # Tracks that are listed outside of their release.
        if p.file and (p.release == ALL_TRACKS or p.view.entity == "track"):
            return self._getattr_track_outside_release(p)

        # Releases
        if p.release and p.release != ALL_TRACKS:
            return self._getattr_release(p)

        return self.stat("dir")

    def _get_tag_entity(self, p: VirtualPath) -> tuple[TagEntity, str] | None:
        """Get the kind and unsanitized name of the artist, genre, descriptor, or label that a path is in."""
        if p.artist:
            return "artist", self.sanitizer.unsanitize("artist", p.artist, p.entity_parent)
        if p.genre:
            return "genre", self.sanitizer.unsanitize("genre", p.genre, p.entity_parent)
        if p.descriptor:
            return "descriptor", self.sanitizer.unsanitize("descriptor", p.descriptor, p.entity_parent)
        if p.label:
            return "label", self.sanitizer.unsanitize("label", p.label, p.entity_parent)
        return None

    def _tag_entity_exists(self, tag: TagEntity, name: str) -> bool:
        if tag == "artist":
            return artist_exists(self.config, name) and self.can_show.artist(name)
        if tag == "genre":
            return genre_exists(self.config, name) and self.can_show.genre(name)
        if tag == "descriptor":
            return descriptor_exists(self.config, name) and self.can_show.descriptor(name)
        return label_exists(self.config, name) and self.can_show.label(name)

    @staticmethod
    def _release_matcher_for_tag_entity(tag: TagEntity, name: str) -> Matcher:
        return Matcher(["releaseartist" if tag == "artist" else tag], Pattern(name, strict=True))

    def _matching_release_ids(self, view: VirtualViewConfig) -> set[str] | None:
        """The releases with a track that matches the view's matcher, or None if there is no matcher."""
        if view.matcher is None:
            return None
        return {r.id for r in find_releases_with_matching_track(self.config, view.matcher)}

    def _without_loose_tracks(self, view: VirtualViewConfig, releases: list[Release]) -> list[Release]:
        """
        Remove the loose tracks from a listing of releases, except for the ones that the view's
        matcher selects explicitly: by their type or by a collage that they were added to.
        """
        in_collage: set[str] = set()
        if view.matcher:
            pattern = view.matcher.pattern
            if "releasetype" in view.matcher.tags and matches_pattern(pattern, "loosetrack"):
                return releases
            if "collage" in view.matcher.tags:
                in_collage = {r.id for r in find_releases_matching_rule(self.config, Matcher(["collage"], pattern))}
        return [r for r in releases if r.releasetype != "loosetrack" or r.id in in_collage]

    def _list_view_entities(self, view: VirtualViewConfig) -> list[str]:
        """
        List the unsanitized names of the artists, genres, collages, etc. in the root of a view. If
        the view has a matcher, only the entities that have a matching release are listed.
        """
        if view.entity == "playlist":
            return list_playlists(self.config)
        if view.entity == "collage":
            return list_collages(self.config)

        # A view with a matcher decides for itself which releases count, so the options that hide
        # entities which only have new releases do not apply to it.
        hide_new = view.matcher is None
        if view.entity == "artist":
            names = [a for a in list_artists(self.config) if self.can_show.artist(a)]
        elif view.entity == "genre":
            hide_new = hide_new and self.config.vfs.hide_genres_with_only_new_releases
            names = [
                g.genre
                for g in list_genres(self.config)
                if self.can_show.genre(g.genre) and not (hide_new and g.only_new_releases)
            ]
        elif view.entity == "descriptor":
            hide_new = hide_new and self.config.vfs.hide_descriptors_with_only_new_releases
            names = [
                d.descriptor
                for d in list_descriptors(self.config)
                if self.can_show.descriptor(d.descriptor) and not (hide_new and d.only_new_releases)
            ]
        elif view.entity == "label":
            hide_new = hide_new and self.config.vfs.hide_labels_with_only_new_releases
            names = [
                la.label
                for la in list_labels(self.config)
                if self.can_show.label(la.label) and not (hide_new and la.only_new_releases)
            ]
        else:
            raise MusicError(f"Impossible: view {view.name} of {view.entity} entities has no entity directories")
        if view.matcher is None:
            return names
        releases = find_releases_with_matching_track(self.config, view.matcher)
        matching = list_tag_entities_of_releases(self.config, view.entity, releases)
        return [x for x in names if x in matching]

    def _readdir_tracks(self, p: VirtualPath) -> Iterator[tuple[str, dict[str, Any]]]:
        """List a flat directory of tracks: a playlist, a track view, or an `!All Tracks` directory."""
        assert p.view is not None
        if p.playlist:
            tracks = get_playlist_tracks(self.config, p.playlist)
        elif p.collage:
            releases = get_collage_releases(self.config, p.collage)
            tracks = [t for _, ts in get_tracks_of_releases(self.config, releases) for t in ts]
        elif entity := self._get_tag_entity(p):
            tag, name = entity
            tracks = find_tracks_matching_rule(self.config, Matcher([tag], Pattern(name, strict=True)))
            if p.view.matcher:
                track_ids = [t.id for t in tracks]
                tracks = find_tracks_matching_rule(self.config, p.view.matcher, track_ids=track_ids)
        elif p.view.matcher:
            tracks = find_tracks_matching_rule(self.config, p.view.matcher)
        else:
            tracks = list_tracks(self.config)
        for trk, vname in self.vnames.list_track_paths(p, tracks):
            yield vname, self.stat("file", trk.source_path)

    def _readdir_releases(self, p: VirtualPath) -> Iterator[tuple[str, dict[str, Any]]]:
        """List a directory of releases: a release view, or an artist, genre, collage, etc."""
        assert p.view is not None
        if p.collage:
            releases = get_collage_releases(self.config, p.collage)
        else:
            if entity := self._get_tag_entity(p):
                releases = find_releases_matching_rule(self.config, self._release_matcher_for_tag_entity(*entity))
                if (release_ids := self._matching_release_ids(p.view)) is not None:
                    releases = [r for r in releases if r.id in release_ids]
            elif p.view.matcher:
                releases = find_releases_with_matching_track(self.config, p.view.matcher)
            else:
                releases = list_releases(self.config)
            # Loose tracks are left out of the release listings, unless the view asks for them.
            releases = self._without_loose_tracks(p.view, releases)
        yield ALL_TRACKS, self.stat("dir")
        for rls, vname in self.vnames.list_release_paths(p, releases):
            yield vname, self.stat("dir", rls.source_path)

    def readdir(self, p: VirtualPath) -> Iterator[tuple[str, dict[str, Any]]]:
        logger.debug(f"LOGICAL: Received readdir for {p=}")

        # Call getattr to validate existence. We can now assume that the provided path exists. This
        # for example includes checks that a given release belongs to the artist/genre/label/collage
        # its nested under.
        logger.debug(f"LOGICAL: Invoking getattr in readdir to validate existence of {p}")
        self.getattr(p)

        yield from [
            (".", self.stat("dir")),
            ("..", self.stat("dir")),
        ]

        if p.view is None:
            for view in self.config.vfs.views:
                yield view.name, self.stat("dir")
            return

        if p.release and p.release != ALL_TRACKS:
            if (release_id := self.vnames.lookup_release(p)) and (release := get_release(self.config, release_id)):
                tracks = get_tracks_of_release(self.config, release)
                for trk, vname in self.vnames.list_track_paths(p, tracks):
                    yield vname, self.stat("file", trk.source_path)
                if release.cover_image_path:
                    yield (
                        f"cover{release.cover_image_path.suffix}",
                        self.stat("file", release.cover_image_path),
                    )
                yield f".rose.{release.id}.toml", self.stat("file")
                return
            raise llfuse.FUSEError(errno.ENOENT)

        if p.playlist:
            playlist = get_playlist(self.config, p.playlist)
            if playlist is None:
                raise llfuse.FUSEError(errno.ENOENT)
            if playlist.cover_path:
                yield f"cover{playlist.cover_path.suffix}", self.stat("file", playlist.cover_path)

        if p.playlist or p.release == ALL_TRACKS or p.view.entity == "track":
            yield from self._readdir_tracks(p)
            return

        if p.artist or p.genre or p.descriptor or p.label or p.collage or p.view.entity == "release":
            yield from self._readdir_releases(p)
            return

        for name in self._list_view_entities(p.view):
            # Don't need to sanitize the collage and playlist names because they come from filenames.
            if p.view.entity in ["collage", "playlist"]:
                yield name, self.stat("dir")
            else:
                yield self.sanitizer.sanitize(cast(TagEntity, p.view.entity), name, p), self.stat("dir")

    def unlink(self, p: VirtualPath) -> None:
        logger.debug(f"LOGICAL: Received unlink for {p=}")

        # Possible actions:
        # 1. Delete a track from a playlist.
        # 2. Delete cover art from a playlist.
        #
        # Note: We do not support deleting cover art from a release via the delete operation. This
        # is because when removing a release from a collage via `rm -r`, `unlink` gets called
        # recurisvely on every file, including each release's cover art. If we supported removing
        # cover art, all cover art would be removed when we removed a release from a collage.
        if (
            p.playlist
            and p.file
            and p.file.lower() in self.config.valid_cover_arts
            and (playlist := get_playlist(self.config, p.playlist))
        ):
            delete_playlist_cover_art(self.config, playlist.name)
            return
        if (
            p.playlist
            and p.file
            and get_playlist(self.config, p.playlist) is not None
            and (track_id := self.vnames.lookup_track(p))
        ):
            remove_track_from_playlist(self.config, p.playlist, track_id)
            return

        # Otherwise, noop. If we return an error, that prevents rmdir from being called when we rm.

    def mkdir(self, p: VirtualPath) -> None:
        logger.debug(f"LOGICAL: Received mkdir for {p=}")

        # Possible actions:
        # 1. Create a new collage.
        # 2. Create a new playlist.
        if p.collage and p.release is None:
            create_collage(self.config, p.collage)
            return
        if p.playlist and p.file is None:
            create_playlist(self.config, p.playlist)
            return

        raise llfuse.FUSEError(errno.EACCES)

    def rmdir(self, p: VirtualPath) -> None:
        logger.debug(f"LOGICAL: Received rmdir for {p=}")

        # Possible actions:
        # 1. Delete a collage.
        # 2. Delete a release from an existing collage.
        # 3. Delete a playlist.
        # 4. Delete a release.
        if p.collage and p.release is None:
            delete_collage(self.config, p.collage)
            return
        if p.collage and p.release and (release_id := self.vnames.lookup_release(p)):
            remove_release_from_collage(self.config, p.collage, release_id)
            return
        if p.playlist and p.file is None:
            delete_playlist(self.config, p.playlist)
            return
        if not p.collage and p.release and (release_id := self.vnames.lookup_release(p)):
            delete_release(self.config, release_id)
            return

        raise llfuse.FUSEError(errno.EACCES)

    def rename(self, old: VirtualPath, new: VirtualPath) -> None:
        logger.debug(f"LOGICAL: Received rename for {old=} {new=}")

        # Possible actions:
        # 1. Rename a collage.
        # 2. Rename a playlist.
        if (
            old.view == new.view
            and (old.collage and new.collage)
            and old.collage != new.collage
            and (not old.release and not new.release)
        ):
            rename_collage(self.config, old.collage, new.collage)
            return
        if (
            old.view == new.view
            and (old.playlist and new.playlist)
            and old.playlist != new.playlist
            and (not old.file and not new.file)
        ):
            rename_playlist(self.config, old.playlist, new.playlist)
            return

        raise llfuse.FUSEError(errno.EACCES)

    def open(self, p: VirtualPath, flags: int) -> int:
        logger.debug(f"LOGICAL: Received open for {p=} {flags=}")

        err = errno.ENOENT
        if flags & os.O_CREAT == os.O_CREAT:
            err = errno.EACCES

        # Possible actions:
        # 1. Add a release to a collage (by writing the .rose.{uuid}.toml file) (O_CREAT).
        # 2. Read/write existing music files, cover arts, and .rose.{uuid}.toml files.
        # 3. Replace the cover art of a release (O_CREAT).
        # 4. Add a track to a playlist (O_CREAT).
        # 5. Replace the cover art of a playlist (O_CREAT).
        if (
            p.collage
            and p.release
            and p.file
            and flags & os.O_CREAT == os.O_CREAT
            and (m := STORED_DATA_FILE_REGEX.match(p.file))
        ):
            release_id = m[1]
            logger.debug(
                f"LOGICAL: Add release {release_id} to collage {p.collage}, reached goal of collage addition sequence"
            )
            add_release_to_collage(self.config, p.collage, release_id)
            return self.fhandler.dev_null
        if p.view and p.file and (p.release == ALL_TRACKS or p.view.entity == "track"):
            if (track_id := self.vnames.lookup_track(p)) and (track := get_track(self.config, track_id)):
                fh = self.fhandler.wrap_host(os.open(str(track.source_path), flags))
                if flags & os.O_WRONLY == os.O_WRONLY or flags & os.O_RDWR == os.O_RDWR:
                    self.update_release_on_fh_close[fh] = track.release.id
                return fh
            raise llfuse.FUSEError(err)
        if (
            p.release
            and p.file
            and (release_id := self.vnames.lookup_release(p))
            and (release := get_release(self.config, release_id))
        ):
            # If the file is a music file, handle it as a music file.
            if (track_id := self.vnames.lookup_track(p)) and (track := get_track(self.config, track_id)):
                fh = self.fhandler.wrap_host(os.open(str(track.source_path), flags))
                if flags & os.O_WRONLY == os.O_WRONLY or flags & os.O_RDWR == os.O_RDWR:
                    self.update_release_on_fh_close[fh] = release.id
                return fh
            # If the file is the datafile, pass it through.
            if p.file == f".rose.{release.id}.toml":
                return self.fhandler.wrap_host(os.open(str(release.source_path / p.file), flags))
            # If the file matches the current cover image, then simply pass it through.
            if release.cover_image_path and p.file == f"cover{release.cover_image_path.suffix}":
                return self.fhandler.wrap_host(os.open(str(release.cover_image_path), flags))
            # Otherwise, if we are writing a brand new cover image, initiate the "new-cover-art"
            # sequence.
            if p.file.lower() in self.config.valid_cover_arts and flags & os.O_CREAT == os.O_CREAT:
                fh = self.fhandler.next()
                logtext = make_release_logtext(
                    title=release.releasetitle,
                    releasedate=release.releasedate,
                    artists=release.releaseartists,
                )
                logger.debug(f"LOGICAL: Begin new cover art sequence for release {logtext=}, {p.file=}, and {fh=}")
                self.file_creation_special_ops[fh] = (
                    "new-cover-art",
                    ("release", release.id),
                    Path(p.file).suffix,
                    bytearray(),
                )
                return fh
            raise llfuse.FUSEError(err)
        if p.playlist and p.file:
            playlist = get_playlist(self.config, p.playlist)
            if not playlist:
                raise llfuse.FUSEError(errno.ENOENT)
            # If we are trying to create an audio file in the playlist, enter the
            # "add-track-to-playlist" operation sequence. See the __init__ for more details.
            pf = Path(p.file)
            if pf.suffix.lower() in SUPPORTED_AUDIO_EXTENSIONS and flags & os.O_CREAT == os.O_CREAT:
                fh = self.fhandler.next()
                logger.debug(
                    f"LOGICAL: Begin playlist addition operation sequence for {playlist.name=}, {p.file=}, and {fh=}"
                )
                self.file_creation_special_ops[fh] = (
                    "add-track-to-playlist",
                    p.playlist,
                    pf.suffix,
                    bytearray(),
                )
                return fh
            # If we are trying to create a cover image in the playlist, enter the "new-cover-art"
            # sequence for the playlist.
            if p.file.lower() in self.config.valid_cover_arts and flags & os.O_CREAT == os.O_CREAT:
                fh = self.fhandler.next()
                logger.debug(
                    f"LOGICAL: Begin new cover art sequence for playlist{playlist.name=}, {p.file=}, and {fh=}"
                )
                self.file_creation_special_ops[fh] = (
                    "new-cover-art",
                    ("playlist", p.playlist),
                    pf.suffix,
                    bytearray(),
                )
                return fh
            # Otherwise, continue on...
            if (track_id := self.vnames.lookup_track(p)) and (track := get_track(self.config, track_id)):
                fh = self.fhandler.wrap_host(os.open(str(track.source_path), flags))
                if flags & os.O_WRONLY == os.O_WRONLY or flags & os.O_RDWR == os.O_RDWR:
                    self.update_release_on_fh_close[fh] = track.release.id
                return fh
            if playlist.cover_path and f"cover{playlist.cover_path.suffix}" == p.file:
                return self.fhandler.wrap_host(os.open(playlist.cover_path, flags))
            raise llfuse.FUSEError(err)

        raise llfuse.FUSEError(err)

    def read(self, fh: int, offset: int, length: int) -> bytes:
        logger.debug(f"LOGICAL: Received read for {fh=} {offset=} {length=}")
        if sop := self.file_creation_special_ops.get(fh, None):
            logger.debug("LOGICAL: Matched read to a file creation special op")
            _, _, _, b = sop
            return bytes(b[offset : offset + length])
        fh = self.fhandler.unwrap_host(fh)
        os.lseek(fh, offset, os.SEEK_SET)
        return os.read(fh, length)

    def write(self, fh: int, offset: int, data: bytes) -> int:
        logger.debug(f"LOGICAL: Received write for {fh=} {offset=} {len(data)=}")
        if sop := self.file_creation_special_ops.get(fh, None):
            logger.debug("LOGICAL: Matched write to a file creation special op")
            _, _, _, b = sop
            del b[offset:]
            b.extend(data)
            return len(data)
        fh = self.fhandler.unwrap_host(fh)
        os.lseek(fh, offset, os.SEEK_SET)
        return os.write(fh, data)

    def release(self, fh: int) -> None:
        logger.debug(f"LOGICAL: Received release for {fh=}")
        if sop := self.file_creation_special_ops.get(fh, None):
            logger.debug("LOGICAL: Matched release to a file creation special op")
            operation, ident, ext, b = sop
            if not b:
                logger.debug("LOGICAL: Aborting file creation special oprelease: no bytes to write")
                return
            if operation == "add-track-to-playlist":
                logger.debug("LOGICAL: Narrowed file creation special op to add track to playlist")
                playlist = ident
                with tempfile.TemporaryDirectory() as tmpdir:
                    audiopath = Path(tmpdir) / f"f{ext}"
                    with audiopath.open("wb") as fp:
                        fp.write(b)
                    audiofile = AudioTags.from_file(audiopath)
                    track_id = audiofile.id
                if not track_id:
                    logger.warning(
                        "LOGICAL: Failed to parse track_id from file in playlist addition "
                        f"operation sequence: {track_id=} {fh=} {playlist=} {audiofile}"
                    )
                    return
                add_track_to_playlist(self.config, playlist, track_id)
                del self.file_creation_special_ops[fh]
                return
            if operation == "new-cover-art":
                entity_type, entity_id = ident
                if entity_type == "release":
                    logger.debug("LOGICAL: Narrowed file creation special op to write release cover art")
                    with tempfile.TemporaryDirectory() as tmpdir:
                        imagepath = Path(tmpdir) / f"f{ext}"
                        with imagepath.open("wb") as fp:
                            fp.write(b)
                        set_release_cover_art(self.config, entity_id, imagepath)
                    del self.file_creation_special_ops[fh]
                    return
                if entity_type == "playlist":
                    logger.debug("LOGICAL: Narrowed file creation special op to write playlist cover art")
                    with tempfile.TemporaryDirectory() as tmpdir:
                        imagepath = Path(tmpdir) / f"f{ext}"
                        with imagepath.open("wb") as fp:
                            fp.write(b)
                        set_playlist_cover_art(self.config, entity_id, imagepath)
                    del self.file_creation_special_ops[fh]
                    return
            raise MusicError(f"Impossible: unknown file creation special op: {operation=} {ident=}")
        if release_id := self.update_release_on_fh_close.get(fh, None):
            logger.debug(f"LOGICAL: Triggering cache update for release {release_id} after release syscall")
            if release := get_release(self.config, release_id):
                update_cache_for_releases(self.config, [release.source_path])
        fh = self.fhandler.unwrap_host(fh)
        os.close(fh)


class INodeMapper:
    """
    INodeMapper manages the mapping of inodes to paths in our filesystem. We have this because the
    llfuse library makes us manage the inodes...
    """

    def __init__(self) -> None:
        self._inode_to_path_map: dict[int, Path] = {llfuse.ROOT_INODE: Path("/")}
        self._path_to_inode_map: dict[str, int] = {"/": llfuse.ROOT_INODE}
        self._next_inode_ctr: int = llfuse.ROOT_INODE + 1

    def _next_inode(self) -> int:
        # Increment to infinity.
        cur = self._next_inode_ctr
        self._next_inode_ctr += 1
        return cur

    def get_path(self, inode: int, name: bytes | None = None) -> Path:
        """
        Raises ENOENT if the inode doesn't exist. If the inode is of a directory, you can optionally
        pass `name`, which will be concatenated to the directory.

        We normalize `name` to NFC, the form of every name in the read cache and in our readdir output.
        MacOS programs such as Finder pass NFD names, even for files that readdir listed in NFC.
        """
        try:
            path = self._inode_to_path_map[inode]
            if not name or name == b".":
                return path
            if name == b"..":
                return path.parent
            return path / normalize_unicode(name.decode())
        except KeyError as e:
            raise llfuse.FUSEError(errno.ENOENT) from e
        except UnicodeDecodeError as e:
            raise llfuse.FUSEError(errno.EINVAL) from e

    def calc_inode(self, path: Path) -> int:
        """
        Get the inode of a path. If we've seen the path before, return the cached inode. Otherwise,
        generate a new inode and cache it for future accesses.
        """
        path = Path(os.path.normpath(path))
        spath = str(path)
        try:
            return self._path_to_inode_map[spath]
        except KeyError:
            inode = self._next_inode()
            self._path_to_inode_map[spath] = inode
            self._inode_to_path_map[inode] = path
            return inode

    def remove_path(self, path: Path) -> None:
        spath = os.path.normpath(path)
        try:
            inode = self._path_to_inode_map[spath]
        except KeyError:
            return
        del self._path_to_inode_map[spath]
        del self._inode_to_path_map[inode]

    def list_entries(self) -> list[tuple[int, bytes]]:
        """Return the (parent inode, name) of every path that has an inode, except for the root."""
        entries = []
        for path in self._inode_to_path_map.values():
            with contextlib.suppress(KeyError):
                entries.append((self._path_to_inode_map[str(path.parent)], path.name.encode()))
        return [(parent, name) for parent, name in entries if name]

    def rename_path(self, old_path: Path, new_path: Path) -> None:
        sold = os.path.normpath(old_path)
        snew = os.path.normpath(new_path)
        try:
            inode = self._path_to_inode_map[sold]
        except KeyError:
            return
        self._inode_to_path_map[inode] = new_path
        self._path_to_inode_map[snew] = inode
        del self._path_to_inode_map[sold]


class VirtualFS(llfuse.Operations):  # type: ignore
    """
    This is the virtual filesystem class, which implements commands by delegating the Music-specific
    logic to MusicLogicalCore and the inode/fd<->path tracking to INodeMapper. This architecture
    allows us to have a fairly clean logical implementation for Music despite a fairly low-level
    llfuse library.
    """

    def __init__(self, config: Config):
        self.config = config
        self.fhandler = FileHandleManager()
        self.music = MusicLogicalCore(config, self.fhandler)
        self.inodes = INodeMapper()
        self.default_attrs = {
            # Well, this should be ok for now. I really don't want to track this... we indeed change
            # inodes across FS restarts.
            "generation": random.randint(0, 1000000),
            # Have a 30 second entry timeout by default.
            "entry_timeout": 30,
        }
        # We cache some items for getattr and lookup for performance reasons--after a ls, getattr is
        # serially called for each item in the directory, and sequential 1k SQLite reads is quite
        # slow in any universe. So whenever we have a readdir, we do a batch read and populate the
        # getattr and lookup caches. The cache is valid for only 2 seconds, which prevents stale
        # results from being read from it.
        #
        # The dict is a map of paths to entry attributes.
        self.getattr_cache: TTLCache[int, llfuse.EntryAttributes]
        self.lookup_cache: TTLCache[tuple[int, bytes], llfuse.EntryAttributes]
        self.reset_getattr_caches()
        # We handle state for readdir calls here. Because programs invoke readdir multiple times
        # with offsets, we end up with many readdir calls for a single directory. However, we do not
        # want to actually invoke the logical Music readdir call that many times. So we load it once
        # in `opendir`, associate the results with a file handle, and yield results from that handle
        # in `readdir`. We delete the state in `releasedir`.
        #
        # Map of file handle -> (parent inode, child name, child attributes).
        self.readdir_cache: dict[int, list[tuple[int, bytes, llfuse.EntryAttributes]]] = {}
        # Directory handles that were opened under a configuration that has since been reloaded.
        self.outdated_dirhandles: set[int] = set()
        # Ghost Files: We pretend some files exist in the filesystem, despite them not actually
        # existing. We do this in order to be compatible with the expectations that tools have for
        # filesystems.
        #
        # For example, when we use file writing to add a file to a playlist, that file is
        # immediately renamed to its correct playlist-specific filename upon release. However, `cp`
        # exits with an error, for it followed up the release with an attempt to set file
        # permissions and attributes on a now non-existent file.
        #
        # In order to pretend to tools that we are a Real Filesystem and not some shitty hack of a
        # filesystem, we have these ghost files that exist for a period of time following an
        # operation.
        # All values in this maps are `true`; we just don't have TTLSet :)
        self.ghost_existing_files: TTLCache[str, bool] = TTLCache(ttl_seconds=5)
        # We support adding releases to collages by "copying" a release directory into the collage
        # directory. What we actually do is:
        #
        # 1. Record the `mkdir`-ed release directory, and pretend that it exists for 5 seconds.
        # 2. Allow arbitrary file opens in that directory. They're all ghost files and therefore
        #    routed to /dev/null.
        # 3. If we receive an O_CREAT open for a `.rose.{uuid}.toml` file, forward that to
        #    MusicLogicalCore so it can handle the release addition to collage.
        self.in_progress_collage_additions: TTLCache[str, bool] = TTLCache(ttl_seconds=5)

    def reload(self, config: Config) -> None:
        """
        Swap in a new configuration. The caller must hold the llfuse global lock when the filesystem
        is mounted. Every FUSE request handler runs under that lock, so the swap happens between
        two requests, and no request observes a mix of the old and the new configuration.

        Inodes, open file and directory handles, and ghost files are kept, so that operations which
        span multiple requests (reading a file, listing a directory, writing a cover art) continue
        across the swap. A path that the new configuration no longer serves resolves to ENOENT on
        its next request.
        """
        self.config = config
        self.music.reload(config)
        self.reset_getattr_caches()
        # The open directory handles keep the listings that they were opened with, but those are
        # listings of the old configuration: reading them must not put their entries back into the
        # caches that we just reset.
        self.outdated_dirhandles = set(self.readdir_cache)

    def reset_getattr_caches(self) -> None:
        # When a write happens, clear these caches. These caches are very short-lived and intended
        # to make readdir's subsequent getattrs more performant, so this is harmless.
        self.getattr_cache = TTLCache(ttl_seconds=1)
        self.lookup_cache = TTLCache(ttl_seconds=1)

    def make_entry_attributes(self, attrs: dict[str, Any]) -> llfuse.EntryAttributes:
        for k, v in self.default_attrs.items():
            if k not in attrs:
                attrs[k] = v
        entry = llfuse.EntryAttributes()
        for k, v in attrs.items():
            setattr(entry, k, v)
        return entry

    def getattr(self, inode: int, _: Any) -> llfuse.EntryAttributes:
        logger.debug(f"FUSE: Received getattr for {inode=}")
        # For performance, pull from the getattr cache if possible.
        with contextlib.suppress(KeyError):
            attrs = self.getattr_cache[inode]
            logger.debug(f"FUSE: Resolved getattr for {inode=} to {attrs.__getstate__()=}")
            return attrs
        spath = self.inodes.get_path(inode)
        logger.debug(f"FUSE: Resolved getattr {inode=} to {spath=}")
        # If this path is a ghost file path; pretend here!
        if self.ghost_existing_files.get(str(spath), False):
            logger.debug(f"FUSE: Resolved getattr for {spath=} as ghost existing file")
            attrs = self.music.stat("file")
            attrs["st_ino"] = inode
            return self.make_entry_attributes(attrs)
        # If this directory is a ghost directory path; pretend here!
        if self.in_progress_collage_additions.get(str(spath), False):
            logger.debug(f"FUSE: Resolved lookup for {spath=} as in progress collage addition")
            attrs = self.music.stat("dir")
            attrs["st_ino"] = inode
            return self.make_entry_attributes(attrs)

        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed getattr {spath=} to {vpath=}")
        try:
            attrs = self.music.getattr(vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        attrs["st_ino"] = inode
        return self.make_entry_attributes(attrs)

    def lookup(self, parent_inode: int, name: bytes, _: Any) -> llfuse.EntryAttributes:
        logger.debug(f"FUSE: Received lookup for {parent_inode=}/{name=}")
        # Early exit if we encounter a known bad filename. For some reason, mpv is spamming us with
        # lookup for `:` and after we ENOENT it re-errors in an infinite loop, consuming a core.
        if name in (b":", b".", b"..", b""):
            raise llfuse.FUSEError(errno.ENOENT)
        spath = self.inodes.get_path(parent_inode, name)
        # For performance, pull from the lookup cache if possible.
        with contextlib.suppress(KeyError):
            attrs = self.lookup_cache[(parent_inode, spath.name.encode())]
            logger.debug(f"FUSE: Resolved lookup {parent_inode=}/{name=} to {attrs.__getstate__()=}")
            return attrs
        inode = self.inodes.calc_inode(spath)
        logger.debug(f"FUSE: Resolved lookup {parent_inode=}/{name=} to {spath=}")
        # If this path is a ghost file path; pretend here!
        if self.ghost_existing_files.get(str(spath), False):
            logger.debug(f"FUSE: Resolved getattr for {spath=} as ghost existing file")
            attrs = self.music.stat("file")
            attrs["st_ino"] = inode
            return self.make_entry_attributes(attrs)
        # If this directory is a ghost directory path; pretend here!
        if self.in_progress_collage_additions.get(str(spath.parent), False):
            logger.debug(f"FUSE: Resolved lookup for {spath=} as in progress collage addition")
            raise llfuse.FUSEError(errno.ENOENT)

        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed lookup {spath=} to {vpath=}")
        try:
            attrs = self.music.getattr(vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        attrs["st_ino"] = inode
        return self.make_entry_attributes(attrs)

    def opendir(self, inode: int, _: Any) -> int:
        logger.debug(f"FUSE: Received opendir for {inode=}")
        spath = self.inodes.get_path(inode)
        logger.debug(f"FUSE: Resolved opendir {inode=} to {spath=}")
        # If this directory is a ghost directory path; pretend here!
        if self.in_progress_collage_additions.get(str(spath), False):
            logger.debug(f"FUSE: Resolved lookup for {spath=} as in progress collage addition")
            entries: list[tuple[int, bytes, llfuse.EntryAttributes]] = []
            for node in [".", ".."]:
                attrs = self.music.stat("dir")
                attrs["st_ino"] = self.inodes.calc_inode(spath / node)
                entry = self.make_entry_attributes(attrs)
                entries.append((inode, node.encode(), entry))
            fh = self.fhandler.next()
            self.readdir_cache[fh] = entries
            return fh

        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed opendir {spath=} to {vpath=}")
        entries = []
        try:
            for namestr, attrs in self.music.readdir(vpath):
                name = namestr.encode()
                attrs["st_ino"] = self.inodes.calc_inode(spath / namestr)
                entry = self.make_entry_attributes(attrs)
                entries.append((inode, name, entry))
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        fh = self.fhandler.next()
        self.readdir_cache[fh] = entries
        logger.debug(f"FUSE: Stored {len(entries)=} nodes into the readdir cache for {fh=}")
        return fh

    def releasedir(self, fh: int) -> None:
        self.outdated_dirhandles.discard(fh)
        with contextlib.suppress(KeyError):
            del self.readdir_cache[fh]

    def readdir(
        self,
        fd: int,
        offset: int = 0,
    ) -> Iterator[tuple[bytes, llfuse.EntryAttributes, int]]:
        logger.debug(f"FUSE: Received readdir for {fd=} {offset=}")
        try:
            entries = self.readdir_cache[fd]
        except KeyError:
            return
        seed_caches = fd not in self.outdated_dirhandles
        for i, (parent_inode, name, entry) in enumerate(entries[offset:]):
            if seed_caches:
                self.getattr_cache[entry.st_ino] = entry
                self.lookup_cache[(parent_inode, name)] = entry
            yield name, entry, i + offset + 1
            logger.debug(f"FUSE: Yielded entry {i + offset=} in readdir of {fd=}")

    def open(self, inode: int, flags: int, _: Any) -> int:
        logger.debug(f"FUSE: Received open for {inode=} {flags=}")
        spath = self.inodes.get_path(inode)
        logger.debug(f"FUSE: Resolved open {inode=} to {spath=}")
        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed open {spath=} to {vpath=}")

        # We black hole all files written to an in-progress collage addition, EXCEPT for the Music
        # datafile, which we pass through to MusicLogicalCore.
        if self.in_progress_collage_additions.get(str(spath.parent), False) and not (
            vpath.file and STORED_DATA_FILE_REGEX.match(vpath.file) and flags & os.O_CREAT == os.O_CREAT
        ):
            logger.debug(f"FUSE: Resolved open for {spath=} as in progress collage addition")
            self.ghost_existing_files[str(spath)] = True
            return self.fhandler.dev_null

        # We also black hole all "._*" files on MacOS, which contain extended attribute data which
        # we don't support.
        if vpath.file and vpath.file.startswith("._"):
            self.ghost_existing_files[str(spath)] = True
            return self.fhandler.dev_null

        try:
            fh = self.music.open(vpath, flags)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        # If this was a create operation, and Music succeeded, flag the filepath as a ghost file and
        # _always_ pretend it exists for the following short duration.
        if flags & os.O_CREAT == os.O_CREAT:
            logger.debug(f"FUSE: Setting {spath=} as ghost existing file for next 3 seconds")
            self.ghost_existing_files[str(spath)] = True
        return fh

    def read(self, fh: int, offset: int, length: int) -> bytes:
        logger.debug(f"FUSE: Received read for {fh=} {offset=} {length=}")
        if fh == self.fhandler.dev_null:
            logger.debug(f"FUSE: Matched {fh=} to /dev/null sentinel")
            return b""
        try:
            return self.music.read(fh, offset, length)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e

    def write(self, fh: int, offset: int, data: bytes) -> int:
        logger.debug(f"FUSE: Received write for {fh=} {offset=} {len(data)=}")
        if fh == self.fhandler.dev_null:
            logger.debug(f"FUSE: Matched {fh=} to /dev/null sentinel")
            return len(data)
        try:
            return self.music.write(fh, offset, data)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e

    def release(self, fh: int) -> None:
        logger.debug(f"FUSE: Received release for {fh=}")
        if fh == self.fhandler.dev_null:
            logger.debug(f"FUSE: Matched {fh=} to /dev/null sentinel")
            return
        try:
            self.music.release(fh)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e

    def ftruncate(self, fh: int, length: int = 0) -> None:
        logger.debug(f"FUSE: Received ftruncate for {fh=} {length=}")
        if fh == self.fhandler.dev_null:
            logger.debug(f"FUSE: Matched {fh=} to /dev/null sentinel")
            return
        fh = self.fhandler.unwrap_host(fh)
        return os.ftruncate(fh, length)

    def create(
        self,
        parent_inode: int,
        name: bytes,
        _mode: int,
        flags: int,
        ctx: Any,
    ) -> tuple[int, llfuse.EntryAttributes]:
        logger.debug(f"FUSE: Received create for {parent_inode=}/{name=} {flags=}")
        path = self.inodes.get_path(parent_inode, name)
        logger.debug(f"FUSE: Resolved create {parent_inode=}/{name=} to {path=}")
        inode = self.inodes.calc_inode(path)
        logger.debug(f"FUSE: Created inode {inode=} for {path=}; now delegating to open call")
        try:
            fh = self.open(inode, flags, ctx)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        self.reset_getattr_caches()
        attrs = self.music.stat("file")
        attrs["st_ino"] = inode
        return fh, self.make_entry_attributes(attrs)

    def unlink(self, parent_inode: int, name: bytes, _: Any) -> None:
        logger.debug(f"FUSE: Received unlink for {parent_inode=}/{name=}")
        spath = self.inodes.get_path(parent_inode, name)
        logger.debug(f"FUSE: Resolved unlink {parent_inode=}/{name=} to {spath=}")
        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed unlink {spath=} to {vpath=}")
        try:
            self.music.unlink(vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        self.reset_getattr_caches()
        self.inodes.remove_path(spath)
        with contextlib.suppress(KeyError):
            del self.ghost_existing_files[str(spath)]

    def mkdir(self, parent_inode: int, name: bytes, _mode: int, _: Any) -> llfuse.EntryAttributes:
        logger.debug(f"FUSE: Received mkdir for {parent_inode=}/{name=}")
        spath = self.inodes.get_path(parent_inode, name)
        logger.debug(f"FUSE: Resolved mkdir {parent_inode=}/{name=} to {spath=}")
        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed mkdir {spath=} to {vpath=}")

        if vpath.collage and vpath.release:
            # If we're creating a release in a collage, then this is the collage addition sequence.
            # Flag the directory and exit with the standard response. See the comment in __init__ to
            # learn more.
            logger.debug(f"FUSE: Setting {spath=} as in progress collage addition for next 5 seconds")
            self.in_progress_collage_additions[str(spath)] = True
            inode = self.inodes.calc_inode(spath)
            attrs = self.music.stat("dir")
            attrs["st_ino"] = inode
            return self.make_entry_attributes(attrs)

        try:
            self.music.mkdir(vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        self.reset_getattr_caches()
        inode = self.inodes.calc_inode(spath)
        attrs = self.music.stat("dir")
        attrs["st_ino"] = inode
        return self.make_entry_attributes(attrs)

    def rmdir(self, parent_inode: int, name: bytes, _: Any) -> None:
        logger.debug(f"FUSE: Received rmdir for {parent_inode=}/{name=}")
        spath = self.inodes.get_path(parent_inode, name)
        logger.debug(f"FUSE: Resolved rmdir {parent_inode=}/{name=} to {spath=}")
        vpath = VirtualPath.parse(self.config, spath)
        logger.debug(f"FUSE: Parsed rmdir {spath=} to {vpath=}")
        try:
            self.music.rmdir(vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        self.reset_getattr_caches()
        self.inodes.remove_path(spath)
        with contextlib.suppress(KeyError):
            del self.in_progress_collage_additions[str(spath)]

    def rename(
        self,
        old_parent_inode: int,
        old_name: bytes,
        new_parent_inode: int,
        new_name: bytes,
        _: Any,
    ) -> None:
        logger.debug(f"FUSE: Received rename for {old_parent_inode=}/{old_name=} to {new_parent_inode=}/{new_name=}")
        old_spath = self.inodes.get_path(old_parent_inode, old_name)
        new_spath = self.inodes.get_path(new_parent_inode, new_name)
        logger.debug(
            f"FUSE: Received rename for {old_parent_inode=}/{old_name=} to {old_spath=}"
            f"and for {new_parent_inode=}/{new_name=} to {new_spath=}"
        )
        old_vpath = VirtualPath.parse(self.config, old_spath)
        new_vpath = VirtualPath.parse(self.config, new_spath)
        logger.debug(f"FUSE: Parsed rmdir {old_spath=} to {old_vpath=} and {old_vpath=} to {new_vpath=}")
        try:
            self.music.rename(old_vpath, new_vpath)
        except OSError as e:
            raise llfuse.FUSEError(e.errno) from e
        self.reset_getattr_caches()
        self.inodes.rename_path(old_spath, new_spath)

    # ============================================================================================
    # Unimplemented stubs. Tools expect these syscalls to exist, so we implement versions of them
    # that do not error, but also do not do anything.
    # ============================================================================================

    def forget(self, inode_list: list[tuple[int, int]]) -> None:
        logger.debug(f"FUSE: Received forget for {inode_list=}")
        # Clear the cache in case someone makes a request later...
        self.reset_getattr_caches()

    def mknod(self, parent_inode: int, name: bytes, _mode: int, _: Any) -> llfuse.EntryAttributes:
        logger.debug(f"FUSE: Received mknod for {parent_inode=}/{name=}")
        attrs = self.music.stat("file")
        attrs["st_ino"] = self.inodes.calc_inode(self.inodes.get_path(parent_inode, name))
        return self.make_entry_attributes(attrs)

    def flush(self, fh: int) -> None:
        logger.debug(f"FUSE: Received flush for {fh=}")
        pass

    def setattr(
        self,
        inode: int,
        attr: llfuse.EntryAttributes,
        fields: llfuse.SetattrFields,
        fh: int | None,
        ctx: Any,
    ) -> llfuse.EntryAttributes:
        logger.debug(f"FUSE: Received setattr for {inode=} {attr=} {fields=} {fh=}")
        return self.getattr(inode, ctx)

    def getxattr(self, inode: int, name: bytes, _: Any) -> bytes:
        logger.debug(f"FUSE: Received getxattr for {inode=} {name=}")
        raise llfuse.FUSEError(llfuse.ENOATTR)

    def setxattr(self, inode: int, name: bytes, value: bytes, _: Any) -> None:
        logger.debug(f"FUSE: Received setxattr for {inode=} {name=} {value=}")

    def listxattr(self, inode: int, _: Any) -> Iterator[bytes]:
        logger.debug(f"FUSE: Received listxattr for {inode=}")
        return iter([])

    def removexattr(self, inode: int, name: bytes, _: Any) -> None:
        logger.debug(f"FUSE: Received removexattr for {inode=} {name=}")
        raise llfuse.FUSEError(llfuse.ENOATTR)

    def statfs(self, _: Any) -> llfuse.StatvfsData:
        return llfuse.StatvfsData(
            f_bsize=4096,  # Filesystem block size (4KB is common)
            f_frsize=4096,  # Fragment size (usually same as block size)
            f_blocks=1024 * 1024 * 16,  # Total data blocks in the filesystem (16GB in this example)
            f_bfree=1024 * 1024 * 16,  # Free blocks available to non-superuser (16GB free)
            f_bavail=1024 * 1024 * 16,  # Free blocks available to superuser (same as above here)
            f_files=1024 * 128,  # Total number of file nodes (arbitrary value)
            f_ffree=1024 * 64,  # Free file nodes (arbitrary value)
            f_favail=1024 * 64,  # Free file nodes for superuser
            f_namemax=255,  # Maximum filename length (255 is typical)
        )


def mount_virtualfs(
    c: Config,
    debug: bool = False,
    *,
    reload_config: Callable[[], Config] | None = None,
) -> None:
    """
    Mount the virtual filesystem and serve it until it is unmounted. If `reload_config` is passed,
    the filesystem calls it to fetch a new configuration whenever the process receives
    `RELOAD_SIGNAL`, and applies that configuration without unmounting.
    """
    options = set(llfuse.default_options)
    options.add("fsname=music")
    if debug:
        options.add("debug")
    if sys.platform == "darwin":
        options.add("noappledouble")  # Prevent .DS_Store
        options.add("nolocalcaches")  # Disable caching.
    fs = VirtualFS(c)
    llfuse.init(fs, str(c.vfs.mount_dir), options)
    try:
        with contextlib.ExitStack() as stack:
            if reload_config:
                # Block the reload signal before any other thread is started. Threads inherit the
                # signal mask, so the signal is only ever consumed by the reloader's sigwait. Only
                # once the signal is blocked do we advertise the process as reloadable: the default
                # action of the signal is to terminate the process.
                signal.pthread_sigmask(signal.SIG_BLOCK, {RELOAD_SIGNAL})
                threading.Thread(target=_reload_on_signal, args=[fs, reload_config], daemon=True).start()
                stack.enter_context(_register_mounted_pid(c))
            llfuse.main(workers=c.max_proc)
    finally:
        llfuse.close()


def validate_virtualfs_config(c: Config) -> None:
    """Raise if the virtual filesystem cannot serve this configuration."""
    c.validate_path_templates_expensive()
    if not c.music_source_dir.is_dir():
        raise InvalidConfigValueError(f"Invalid value for music_source_dir: {c.music_source_dir} is not a directory")


def _reload_on_signal(fs: VirtualFS, reload_config: Callable[[], Config]) -> None:  # pragma: no cover
    """Wait for reload signals forever, applying the reloaded configuration to `fs` on each one."""
    while True:
        signal.sigwait({RELOAD_SIGNAL})
        logger.info("Received reload signal: reloading the configuration of the virtual filesystem")
        try:
            new = reload_config()
            validate_virtualfs_config(new)
        except Exception:
            logger.exception("Failed to reload the configuration: the virtual filesystem keeps its current one")
            # The command that signalled us has parsed the rejected configuration, which may have
            # invalidated the cache. Applying the current configuration again restores the cache.
            new = fs.config
        try:
            _apply_reloaded_config(fs, new)
        except Exception:
            logger.exception("Failed to apply the reloaded configuration to the virtual filesystem")


def _apply_reloaded_config(fs: VirtualFS, new: Config) -> None:  # pragma: no cover
    old = fs.config
    if new.vfs.mount_dir != old.vfs.mount_dir:
        logger.warning(
            f"Ignoring the new vfs.mount_dir ({new.vfs.mount_dir}): the virtual filesystem stays "
            f"mounted at {old.vfs.mount_dir} until it is remounted"
        )
        new = dataclasses.replace(new, vfs=dataclasses.replace(new.vfs, mount_dir=old.vfs.mount_dir))
    if new.cache_dir != old.cache_dir:
        logger.warning(
            f"Ignoring the new cache_dir ({new.cache_dir}): the virtual filesystem keeps using "
            f"{old.cache_dir} until it is remounted"
        )
        new = dataclasses.replace(new, cache_dir=old.cache_dir)
    if new.max_proc != old.max_proc:
        logger.warning("Ignoring the new max_proc for serving requests: the worker count is fixed at mount")

    with llfuse.lock:
        # The cache is derived from the configuration: drop it if the new configuration invalidates
        # it. This recreates the database, so it happens under the lock, where no request reads it.
        maybe_invalidate_cache_database(new)
        fs.reload(new)
        stale_entries = fs.inodes.list_entries()
    # The kernel caches the directory entries that it has looked up. Drop them, so that paths which
    # the new configuration no longer serves disappear shortly after the swap (the kernel processes
    # the invalidation asynchronously) and not when the kernel's cache expires.
    # We do this outside of the lock, as the kernel may block us on a request that it is waiting on.
    for parent_inode, name in stale_entries:
        with contextlib.suppress(OSError):
            llfuse.invalidate_entry(parent_inode, name)
    logger.info("Reloaded the configuration of the virtual filesystem")
    # And pick up whatever the new configuration changes in the cache, as we do when mounting.
    # Mounting starts that update in a child process before llfuse is serving. Here the FUSE loop
    # is already running, so this process is multithreaded: forking from it is unsafe and can
    # deadlock or duplicate the FUSE fd. A full update of 50 or more releases would otherwise
    # create a multiprocessing.Pool on this thread. Spawn a fresh interpreter instead.
    cache_update = multiprocessing.get_context("spawn").Process(target=update_cache, args=[new])
    cache_update.start()
    cache_update.join()
    if cache_update.exitcode:
        raise MusicError(
            f"Failed to update the read cache after reloading the virtual filesystem "
            f"(exit code {cache_update.exitcode})"
        )


@contextlib.contextmanager
def _register_mounted_pid(c: Config) -> Iterator[None]:
    """
    Record this process as a mounted virtual filesystem, so that `reload_virtualfs` can find it. The
    record is a file named after the PID. We hold an exclusive lock on that file for as long as we
    are mounted, which tells a live mount apart from a stale record whose PID was since reused.
    """
    c.vfs_pids_dir.mkdir(parents=True, exist_ok=True)
    path = c.vfs_pids_dir / str(os.getpid())
    with path.open("w") as fp:
        fcntl.flock(fp, fcntl.LOCK_EX)
        fp.write(str(c.vfs.mount_dir))
        fp.flush()
        try:
            yield
        finally:
            path.unlink(missing_ok=True)


def reload_virtualfs(c: Config) -> list[int]:
    """
    Signal every mounted virtual filesystem to reload its configuration. Returns the PIDs of the
    signalled processes. The reload itself happens asynchronously in those processes.
    """
    pids: list[int] = []
    if not c.vfs_pids_dir.is_dir():
        return pids
    for path in sorted(c.vfs_pids_dir.iterdir()):
        try:
            pid = int(path.name)
            with path.open("r") as fp:
                try:
                    fcntl.flock(fp, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    # The lock is held, so the mount is alive.
                    os.kill(pid, RELOAD_SIGNAL)
                    pids.append(pid)
                    continue
                logger.debug(f"Removing stale virtual filesystem PID record {path}")
                path.unlink(missing_ok=True)
        except (ValueError, OSError):
            logger.debug(f"Ignoring unusable virtual filesystem PID record {path}")
    return pids


def unmount_virtualfs(c: Config) -> None:
    subprocess.run(["umount", str(c.vfs.mount_dir)])
