"""
The types of the Rust extension module, which is built from the music-py crate. `make typecheck`
verifies that this stub matches the built module.

Each class reports the module of the Python class that it replaces as its `__module__`, so that it
pickles and prints as that class.
"""

from collections.abc import Callable
from multiprocessing.synchronize import Event
from pathlib import Path
from typing import Any, Final, Literal, Self, final

from music.audiotags import AudioFileState, AudioTags
from music.cache import Collage, DescriptorEntry, GenreEntry, LabelEntry, Playlist, Release, Track
from music.common import ArtistMapping
from music.config import Config
from music.releases import TagEntity
from music.rule_parser import Action, Matcher, MatcherExpression, Pattern, Rule
from music.rules import ChangesConfirmer, ChangesPreviewer
from music.templates import PathContext, PathTemplateConfig, PathTemplateTriad

# music-vfs (virtual filesystem crate)

class FUSEError(Exception):
    errno: int

@final
class EntryAttributes:
    @property
    def st_ino(self) -> int: ...
    @property
    def st_size(self) -> int: ...
    @property
    def st_mode(self) -> int: ...

@final
class VirtualFS:
    def __new__(cls, config: Config) -> Self: ...
    def reload(self, config: Config) -> None: ...
    def getattr(self, inode: int, _ctx: object = None) -> EntryAttributes: ...
    def lookup(self, parent_inode: int, name: bytes, _ctx: object = None) -> EntryAttributes: ...
    def opendir(self, inode: int, _ctx: object = None) -> int: ...
    def readdir(self, fh: int, offset: int = 0) -> list[tuple[bytes, EntryAttributes, int]]: ...
    def releasedir(self, fh: int) -> None: ...
    def open(self, inode: int, flags: int, _ctx: object = None) -> int: ...
    def read(self, fh: int, offset: int, length: int) -> bytes: ...
    def write(self, fh: int, offset: int, data: bytes) -> int: ...
    def release(self, fh: int) -> None: ...
    def create(
        self, parent_inode: int, name: bytes, _mode: int, flags: int, _ctx: object = None
    ) -> tuple[int, EntryAttributes]: ...
    def unlink(self, parent_inode: int, name: bytes, _ctx: object = None) -> None: ...
    def mkdir(self, parent_inode: int, name: bytes, _mode: int, _ctx: object = None) -> EntryAttributes: ...
    def rmdir(self, parent_inode: int, name: bytes, _ctx: object = None) -> None: ...
    def rename(
        self, old_parent_inode: int, old_name: bytes, new_parent_inode: int, new_name: bytes, _ctx: object = None
    ) -> None: ...

def mount_virtualfs(c: Config, debug: bool = False, *, reload_config: Callable[[], Config] | None = None) -> None: ...
def validate_virtualfs_config(c: Config) -> None: ...
def reload_virtualfs(c: Config) -> list[int]: ...
def unmount_virtualfs(c: Config) -> None: ...

# music-watch (watcher crate)

def start_watchdog(c: Config, ready: Event | None = None) -> None: ...

__all__ = [
    "ArtistDoesNotExistError",
    "CollageAlreadyExistsError",
    "CollageDoesNotExistError",
    "CollageModifiedDuringEditError",
    "ConfigDecodeError",
    "ConfigNotFoundError",
    "DescriptionMismatchError",
    "DescriptorDoesNotExistError",
    "EntryAttributes",
    "FUSEError",
    "GenreDoesNotExistError",
    "IMMEDIATE_CHILD_GENRES",
    "InvalidConfigValueError",
    "InvalidCoverArtFileError",
    "InvalidPathTemplateError",
    "InvalidRatingValueError",
    "InvalidReleaseEditResumeFileError",
    "InvalidReplacementValueError",
    "InvalidRuleError",
    "LabelDoesNotExistError",
    "Lock",
    "MissingConfigKeyError",
    "MissingConfirmerError",
    "MusicDate",
    "MusicDateRange",
    "MusicError",
    "MusicExpectedError",
    "PathTemplate",
    "PlaylistAlreadyExistsError",
    "PlaylistDoesNotExistError",
    "PlaylistModifiedDuringEditError",
    "ReleaseDoesNotExistError",
    "ReleaseEditFailedError",
    "TRANSITIVE_CHILD_GENRES",
    "TRANSITIVE_PARENT_GENRES",
    "TrackDoesNotExistError",
    "TrackTagNotAllowedError",
    "UnknownArtistRoleError",
    "UnsupportedFiletypeError",
    "UnsupportedTagValueTypeError",
    "VERSION",
    "VirtualFS",
    "action_parse",
    "action_str",
    "add_release_to_collage",
    "add_track_to_playlist",
    "artist_exists",
    "audio_tags_flush",
    "audio_tags_from_file",
    "collage_lock_name",
    "collage_path",
    "config_parse",
    "create_collage",
    "create_playlist",
    "create_single_release",
    "delete_collage",
    "delete_playlist",
    "delete_playlist_cover_art",
    "delete_release",
    "delete_release_cover_art",
    "descriptor_exists",
    "evaluate_release_template",
    "evaluate_track_template",
    "execute_metadata_rule",
    "execute_stored_metadata_rules",
    "expand_case_insensitive_matcher",
    "filter_releases",
    "filter_tracks",
    "find_release_datafile",
    "find_releases_matching_rule",
    "find_releases_with_matching_track",
    "find_tracks_matching_rule",
    "format_artist_string",
    "genre_exists",
    "get_collage",
    "get_collage_releases",
    "get_playlist",
    "get_playlist_tracks",
    "get_release",
    "get_release_logtext",
    "get_sample_music",
    "get_track",
    "get_track_logtext",
    "get_tracks_of_release",
    "get_tracks_of_releases",
    "label_exists",
    "list_artists",
    "list_case_variants",
    "list_collages",
    "list_descriptors",
    "list_genres",
    "list_labels",
    "list_matchers",
    "list_playlists",
    "list_reflushable_track_ids",
    "list_release_ids_in_collages",
    "list_releases",
    "list_releases_of_tracks",
    "list_tag_entities_of_releases",
    "list_track_ids_in_playlists",
    "list_tracks",
    "lock",
    "make_release_logtext",
    "make_track_logtext",
    "matcher_expression_str",
    "matcher_parse",
    "matches_pattern",
    "maybe_invalidate_cache_database",
    "mount_virtualfs",
    "normalize_unicode",
    "parse_artist_string",
    "path_template_config_parse",
    "path_template_triad_parse",
    "pattern_str",
    "playlist_lock_name",
    "playlist_path",
    "read_audio_file_state",
    "read_embedded_arts",
    "reflush_releases",
    "release_lock_name",
    "release_within_collage",
    "reload_virtualfs",
    "remove_embedded_arts",
    "remove_release_from_collage",
    "remove_track_from_playlist",
    "rename_collage",
    "rename_playlist",
    "rule_parse",
    "rule_str",
    "run_actions_on_release",
    "run_actions_on_track",
    "sanitize_dirname",
    "sanitize_filename",
    "serialize_collage",
    "serialize_playlist",
    "serialize_release_metadata",
    "set_playlist_cover_art",
    "set_release_cover_art",
    "set_release_rating",
    "start_watchdog",
    "toggle_release_favorite",
    "toggle_release_new",
    "track_within_playlist",
    "track_within_release",
    "unmount_virtualfs",
    "update_cache",
    "update_cache_evict_nonexistent_collages",
    "update_cache_evict_nonexistent_playlists",
    "update_cache_evict_nonexistent_releases",
    "update_cache_for_collages",
    "update_cache_for_playlists",
    "update_cache_for_releases",
    "upsert_collage",
    "upsert_playlist",
    "upsert_release_metadata",
    "validate_virtualfs_config",
]

VERSION: Final[str]

def normalize_unicode(x: str) -> str: ...

# music.common

class MusicError(Exception): ...
class MusicExpectedError(MusicError): ...
class GenreDoesNotExistError(MusicExpectedError): ...
class LabelDoesNotExistError(MusicExpectedError): ...
class DescriptorDoesNotExistError(MusicExpectedError): ...
class ArtistDoesNotExistError(MusicExpectedError): ...

# music.audiotags

class UnsupportedFiletypeError(MusicExpectedError): ...
class UnsupportedTagValueTypeError(MusicExpectedError): ...

@final
class MusicDate:
    __match_args__: Final = ("year", "month", "day")
    def __new__(cls, year: int, month: int | None = None, day: int | None = None) -> Self: ...
    @property
    def year(self) -> int: ...
    @property
    def month(self) -> int | None: ...
    @property
    def day(self) -> int | None: ...
    @classmethod
    def parse(cls, value: str | float | None) -> MusicDate | None: ...
    def __eq__(self, other: object, /) -> bool: ...
    def __ne__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...
    def __reduce__(self) -> tuple[type[MusicDate], tuple[int, int | None, int | None]]: ...
    def __copy__(self) -> Self: ...
    def __deepcopy__(self, _memo: Any) -> Self: ...

@final
class MusicDateRange:
    __match_args__: Final = ("start", "end")
    def __new__(cls, start: MusicDate, end: MusicDate) -> Self: ...
    @property
    def start(self) -> MusicDate: ...
    @property
    def end(self) -> MusicDate: ...
    @property
    def year(self) -> int: ...
    @property
    def month(self) -> int | None: ...
    @property
    def day(self) -> int | None: ...
    @classmethod
    def parse(cls, value: str | float | None) -> MusicDate | MusicDateRange | None: ...
    def __eq__(self, other: object, /) -> bool: ...
    def __ne__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...
    def __reduce__(self) -> tuple[type[MusicDateRange], tuple[MusicDate, MusicDate]]: ...
    def __copy__(self) -> Self: ...
    def __deepcopy__(self, _memo: Any) -> Self: ...

def audio_tags_from_file(cls: type[AudioTags], p: Path) -> AudioTags: ...
def audio_tags_flush(tags: AudioTags, c: Config, *, validate: bool = True) -> None: ...
def read_audio_file_state(c: Config, p: Path) -> AudioFileState: ...
def read_embedded_arts(p: Path) -> list[bytes]: ...
def remove_embedded_arts(p: Path, arts: list[bytes]) -> bool: ...
def parse_artist_string(
    main: str | None,
    *,
    remixer: str | None = None,
    composer: str | None = None,
    conductor: str | None = None,
    producer: str | None = None,
    dj: str | None = None,
) -> ArtistMapping: ...
def format_artist_string(mapping: ArtistMapping) -> str: ...

# music.config

class ConfigNotFoundError(MusicExpectedError): ...
class ConfigDecodeError(MusicExpectedError): ...
class MissingConfigKeyError(MusicExpectedError): ...
class InvalidConfigValueError(MusicExpectedError, ValueError): ...

def config_parse(cls: type[Config], config_path_override: Path | None = None) -> Config: ...

# music.rule_parser

class InvalidRuleError(MusicExpectedError): ...

# music.releases

class InvalidCoverArtFileError(MusicExpectedError): ...
class ReleaseDoesNotExistError(MusicExpectedError): ...
class ReleaseEditFailedError(MusicExpectedError): ...
class InvalidReleaseEditResumeFileError(MusicExpectedError): ...
class UnknownArtistRoleError(MusicExpectedError): ...
class InvalidRatingValueError(MusicExpectedError): ...

# music.rules

class TrackTagNotAllowedError(MusicExpectedError): ...
class InvalidReplacementValueError(MusicExpectedError): ...
class MissingConfirmerError(MusicError): ...

# music.tracks

class TrackDoesNotExistError(MusicExpectedError): ...

# music.collages

class DescriptionMismatchError(MusicExpectedError): ...
class CollageModifiedDuringEditError(MusicExpectedError): ...
class CollageDoesNotExistError(MusicExpectedError): ...
class CollageAlreadyExistsError(MusicExpectedError): ...

# music.playlists

class PlaylistModifiedDuringEditError(MusicExpectedError): ...
class PlaylistDoesNotExistError(MusicExpectedError): ...
class PlaylistAlreadyExistsError(MusicExpectedError): ...

# music.templates

@final
class InvalidPathTemplateError(MusicExpectedError):
    def __new__(cls, message: str, key: str) -> Self: ...
    @property
    def key(self) -> str: ...
    def __reduce__(self) -> tuple[type[InvalidPathTemplateError], tuple[str, str]]: ...

@final
class PathTemplate:
    __match_args__: Final = ("text",)
    def __new__(cls, text: str) -> Self: ...
    @property
    def text(self) -> str: ...
    def __eq__(self, other: object, /) -> bool: ...
    def __ne__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...
    def __reduce__(self) -> tuple[type[PathTemplate], tuple[str]]: ...
    def __copy__(self) -> Self: ...
    def __deepcopy__(self, _memo: Any) -> Self: ...

def path_template_triad_parse(triad: PathTemplateTriad) -> None: ...
def path_template_config_parse(config: PathTemplateConfig) -> None: ...
def evaluate_release_template(
    template: PathTemplate,
    release: Release,
    context: PathContext | None = None,
    position: str | None = None,
) -> str: ...
def evaluate_track_template(
    template: PathTemplate,
    track: Track,
    context: PathContext | None = None,
    position: str | None = None,
) -> str: ...
def get_sample_music(c: Config) -> tuple[tuple[Release, Track], tuple[Release, Track], tuple[Release, Track]]: ...

# music.genre_hierarchy

TRANSITIVE_PARENT_GENRES: Final[dict[str, list[str]]]
TRANSITIVE_CHILD_GENRES: Final[dict[str, list[str]]]
IMMEDIATE_CHILD_GENRES: Final[dict[str, list[str]]]

# music.cache

@final
class Lock:
    def __enter__(self) -> None: ...
    def __exit__(self, *_args: object) -> bool: ...

def maybe_invalidate_cache_database(c: Config) -> None: ...
def lock(c: Config, name: str, timeout: float = 1.0) -> Lock: ...
def release_lock_name(release_id: str) -> str: ...
def collage_lock_name(collage_name: str) -> str: ...
def playlist_lock_name(playlist_name: str) -> str: ...
def find_release_datafile(release_dir: Path) -> Path | None: ...
def update_cache(
    c: Config,
    force: bool = False,
    force_multiprocessing: bool = False,
) -> None: ...
def update_cache_evict_nonexistent_releases(c: Config) -> None: ...
def update_cache_for_releases(
    c: Config,
    release_dirs: list[Path] | None = None,
    force: bool = False,
    force_multiprocessing: bool = False,
) -> None: ...
def update_cache_for_collages(
    c: Config,
    collage_names: list[str] | None = None,
    force: bool = False,
) -> None: ...
def update_cache_evict_nonexistent_collages(c: Config) -> None: ...
def update_cache_for_playlists(
    c: Config,
    playlist_names: list[str] | None = None,
    force: bool = False,
) -> None: ...
def update_cache_evict_nonexistent_playlists(c: Config) -> None: ...
def filter_releases(
    c: Config,
    *,
    release_artist_filter: str | None = None,
    all_artist_filter: str | None = None,
    genre_filter: str | None = None,
    descriptor_filter: str | None = None,
    label_filter: str | None = None,
    release_type_filter: str | None = None,
    new: bool | None = None,
    favorite: bool | None = None,
    include_loose_tracks: bool = True,
) -> list[Release]: ...
def filter_tracks(
    c: Config,
    track_artist_filter: str | None = None,
    release_artist_filter: str | None = None,
    all_artist_filter: str | None = None,
    genre_filter: str | None = None,
    descriptor_filter: str | None = None,
    label_filter: str | None = None,
    new: bool | None = None,
    favorite: bool | None = None,
    track_ids: list[str] | None = None,
) -> list[Track]: ...
def list_releases(
    c: Config,
    release_ids: list[str] | None = None,
    *,
    include_loose_tracks: bool = True,
) -> list[Release]: ...
def get_release(c: Config, release_id: str) -> Release | None: ...
def get_release_logtext(c: Config, release_id: str) -> str | None: ...
def make_release_logtext(
    title: str,
    releasedate: MusicDate | None,
    artists: ArtistMapping,
) -> str: ...
def list_tracks(c: Config, track_ids: list[str] | None = None) -> list[Track]: ...
def get_track(c: Config, uuid: str) -> Track | None: ...
def get_tracks_of_release(
    c: Config,
    release: Release,
) -> list[Track]: ...
def get_tracks_of_releases(
    c: Config,
    releases: list[Release],
) -> list[tuple[Release, list[Track]]]: ...
def list_releases_of_tracks(c: Config, track_ids: list[str]) -> list[tuple[str, Path, int, dict[str, Path]]]: ...
def list_reflushable_track_ids(c: Config) -> tuple[set[str], set[str]]: ...
def track_within_release(
    c: Config,
    track_id: str,
    release_id: str,
) -> bool | None: ...
def track_within_playlist(
    c: Config,
    track_id: str,
    playlist_name: str,
) -> bool: ...
def release_within_collage(
    c: Config,
    release_id: str,
    collage_name: str,
) -> bool: ...
def get_track_logtext(c: Config, track_id: str) -> str | None: ...
def make_track_logtext(
    title: str,
    artists: ArtistMapping,
    releasedate: MusicDate | None,
    suffix: str,
) -> str: ...
def list_playlists(c: Config) -> list[str]: ...
def get_playlist(c: Config, playlist_name: str) -> Playlist | None: ...
def get_playlist_tracks(c: Config, playlist_name: str) -> list[Track]: ...
def list_collages(c: Config) -> list[str]: ...
def get_collage(c: Config, collage_name: str) -> Collage | None: ...
def get_collage_releases(c: Config, collage_name: str) -> list[Release]: ...
def list_release_ids_in_collages(
    c: Config,
    collage_names: list[str],
    *,
    release_ids: list[str] | None = None,
) -> set[str]: ...
def list_track_ids_in_playlists(
    c: Config,
    playlist_names: list[str],
    *,
    track_ids: list[str] | None = None,
) -> set[str]: ...
def list_artists(c: Config) -> list[str]: ...
def artist_exists(c: Config, artist: str) -> bool: ...
def list_genres(c: Config) -> list[GenreEntry]: ...
def genre_exists(c: Config, genre: str) -> bool: ...
def list_descriptors(c: Config) -> list[DescriptorEntry]: ...
def descriptor_exists(c: Config, descriptor: str) -> bool: ...
def list_labels(c: Config) -> list[LabelEntry]: ...
def label_exists(c: Config, label: str) -> bool: ...
def list_case_variants(c: Config, entity: Literal["artist", "genre", "label"], name: str) -> list[str]: ...
def sanitize_dirname(c: Config, name: str, enforce_maxlen: bool, *, sanitize_diacritics: bool = False) -> str: ...
def sanitize_filename(c: Config, name: str, enforce_maxlen: bool, sanitize_diacritics: bool = False) -> str: ...

# Rule parser. The methods of the rule dataclasses delegate to these, which take the dataclass that
# the method is of as their first argument.

def matcher_parse(cls: type[Matcher], raw: str, *, rule_name: str = "matcher") -> MatcherExpression: ...
def action_parse(
    cls: type[Action],
    raw: str,
    action_number: int | None = None,
    matcher: MatcherExpression | None = None,
) -> Action: ...
def rule_parse(cls: type[Rule], matcher: str, actions: list[str], ignore: list[str] | None = None) -> Rule: ...
def pattern_str(pattern: Pattern) -> str: ...
def matcher_expression_str(matcher: MatcherExpression) -> str: ...
def action_str(action: Action) -> str: ...
def rule_str(rule: Rule) -> str: ...
def list_matchers(matcher: MatcherExpression, *, include_negated: bool = True) -> list[Matcher]: ...

# Rules engine.

def execute_stored_metadata_rules(
    c: Config,
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None: ...
def execute_metadata_rule(
    c: Config,
    rule: Rule,
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None: ...
def matches_pattern(pattern: Pattern, value: str | int | bool | MusicDate | MusicDateRange | None) -> bool: ...

# Releases.

def delete_release(c: Config, release_id: str) -> None: ...
def toggle_release_new(c: Config, release_id: str) -> None: ...
def toggle_release_favorite(c: Config, release_id: str) -> None: ...
def set_release_rating(c: Config, release_id: str, rating: int | None) -> None: ...
def set_release_cover_art(c: Config, release_id: str, new_cover_art_path: Path) -> None: ...
def delete_release_cover_art(c: Config, release_id: str) -> None: ...
def serialize_release_metadata(c: Config, release_id: str, *, resume_file: Path | None = None) -> str: ...
def upsert_release_metadata(
    c: Config,
    release_id: str,
    toml: str,
    *,
    resume_file: Path | None = None,
    original_toml: str | None = None,
) -> None: ...
def find_releases_matching_rule(
    c: Config,
    matcher: MatcherExpression,
    *,
    include_loose_tracks: bool = True,
) -> list[Release]: ...
def find_releases_with_matching_track(c: Config, matcher: MatcherExpression) -> list[Release]: ...
def list_tag_entities_of_releases(c: Config, entity: TagEntity, releases: list[Release]) -> set[str]: ...
def run_actions_on_release(
    c: Config,
    release_id: str,
    actions: list[Action],
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None: ...
def reflush_releases(
    c: Config,
    *,
    release_ids: list[str] | None = None,
    rename: bool | None = None,
    extract_covers: bool | None = None,
) -> None: ...
def create_single_release(
    c: Config,
    track_path: Path,
    *,
    releasetype: Literal["single", "loosetrack"] = "single",
    update_references: bool = False,
) -> None: ...

# Tracks.

def expand_case_insensitive_matcher(c: Config, matcher: Matcher) -> list[Matcher]: ...
def find_tracks_matching_rule(
    c: Config,
    matcher: MatcherExpression,
    *,
    track_ids: list[str] | None = None,
) -> list[Track]: ...
def run_actions_on_track(
    c: Config,
    track_id: str,
    actions: list[Action],
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None: ...

# Collages.

def collage_path(c: Config, name: str) -> Path: ...
def create_collage(c: Config, name: str) -> None: ...
def delete_collage(c: Config, name: str) -> None: ...
def rename_collage(c: Config, old_name: str, new_name: str) -> None: ...
def remove_release_from_collage(c: Config, collage_name: str, release_id: str) -> None: ...
def add_release_to_collage(c: Config, collage_name: str, release_id: str) -> None: ...
def serialize_collage(c: Config, collage_name: str) -> str: ...
def upsert_collage(
    c: Config,
    collage_name: str,
    edited_descriptions: str,
    *,
    original_descriptions: str | None = None,
) -> None: ...

# Playlists.

def playlist_path(c: Config, name: str) -> Path: ...
def create_playlist(c: Config, name: str) -> None: ...
def delete_playlist(c: Config, name: str) -> None: ...
def rename_playlist(c: Config, old_name: str, new_name: str) -> None: ...
def remove_track_from_playlist(c: Config, playlist_name: str, track_id: str) -> None: ...
def add_track_to_playlist(c: Config, playlist_name: str, track_id: str) -> None: ...
def serialize_playlist(c: Config, playlist_name: str) -> str: ...
def upsert_playlist(
    c: Config,
    playlist_name: str,
    edited_descriptions: str,
    *,
    original_descriptions: str | None = None,
) -> None: ...
def set_playlist_cover_art(c: Config, playlist_name: str, new_cover_art_path: Path) -> None: ...
def delete_playlist_cover_art(c: Config, playlist_name: str) -> None: ...
