"""
The releases module provides functions for interacting with releases.
"""

from __future__ import annotations

import logging
import os
import re
import shlex
import shutil
import tomllib
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Literal

import tomli_w
from send2trash import send2trash

from music.audiotags import AudioTags, MusicDate, MusicDateRange, read_embedded_arts, remove_embedded_arts
from music.cache import (
    STORED_DATA_FILE_REGEX,
    Release,
    Track,
    filter_releases,
    find_release_datafile,
    get_release,
    get_tracks_of_release,
    get_tracks_of_releases,
    list_reflushable_track_ids,
    list_releases,
    lock,
    make_release_logtext,
    playlist_lock_name,
    release_lock_name,
    update_cache_evict_nonexistent_releases,
    update_cache_for_collages,
    update_cache_for_playlists,
    update_cache_for_releases,
)
from music.common import (
    Artist,
    ArtistMapping,
    MusicError,
    MusicExpectedError,
    sanitize_dirname,
    sanitize_filename,
    uniq,
)
from music.config import Config
from music.rule_parser import (
    ALL_TAGS,
    RELEASE_TAGS,
    Action,
    Matcher,
    MatcherAnd,
    MatcherExpression,
    MatcherNot,
    list_matchers,
)
from music.rules import (
    ChangesConfirmer,
    ChangesPreviewer,
    execute_metadata_actions,
    fast_search_for_matching_releases,
    filter_release_false_positives_using_read_cache,
)
from music.templates import artistsfmt, evaluate_release_template, evaluate_track_template
from music.tracks import expand_case_insensitive_matcher, find_tracks_matching_rule

logger = logging.getLogger(__name__)


class InvalidCoverArtFileError(MusicExpectedError):
    pass


class ReleaseDoesNotExistError(MusicExpectedError):
    pass


class ReleaseEditFailedError(MusicExpectedError):
    pass


class InvalidReleaseEditResumeFileError(MusicExpectedError):
    pass


class UnknownArtistRoleError(MusicExpectedError):
    pass


class InvalidRatingValueError(MusicExpectedError):
    pass


def delete_release(c: Config, release_id: str) -> None:
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")
    with lock(c, release_lock_name(release_id)):
        send2trash(release.source_path)
    release_logtext = make_release_logtext(
        title=release.releasetitle,
        releasedate=release.releasedate,
        artists=release.releaseartists,
    )
    logger.info(f"Trashed release {release_logtext}")
    update_cache_evict_nonexistent_releases(c)
    # Update all collages and playlists so that the release is removed from whichever it was in.
    # TODO: Move this into the cache evict nonexistent releases and make it more efficient.
    update_cache_for_collages(c, None, force=True)
    update_cache_for_playlists(c, None, force=True)


def toggle_release_new(c: Config, release_id: str) -> None:
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    release_logtext = make_release_logtext(
        title=release.releasetitle,
        releasedate=release.releasedate,
        artists=release.releaseartists,
    )

    if f := find_release_datafile(release.source_path):
        with lock(c, release_lock_name(release_id)):
            with f.open("rb") as fp:
                data = tomllib.load(fp)
            data["new"] = not data["new"]
            with f.open("wb") as fp:
                tomli_w.dump(data, fp)
        logger.info(f'Toggled "new"-ness of release {release_logtext} to {data["new"]}')
        update_cache_for_releases(c, [release.source_path], force=True)
        return

    logger.critical(f"Failed to find .rose.toml in {release.source_path}")


def toggle_release_favorite(c: Config, release_id: str) -> None:
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    release_logtext = make_release_logtext(
        title=release.releasetitle, releasedate=release.releasedate, artists=release.releaseartists
    )

    if f := find_release_datafile(release.source_path):
        with lock(c, release_lock_name(release_id)):
            with f.open("rb") as fp:
                data = tomllib.load(fp)
            data["favorite"] = not data.get("favorite", False)
            with f.open("wb") as fp:
                tomli_w.dump(data, fp)
        logger.info(f'Toggled "favorite"-ness of release {release_logtext} to {data["favorite"]}')
        update_cache_for_releases(c, [release.source_path], force=True)
        return

    logger.critical(f"Failed to find .rose.toml in {release.source_path}")


def set_release_rating(c: Config, release_id: str, rating: int | None) -> None:
    if rating is not None and (rating < 1 or rating > 100):
        raise InvalidRatingValueError(f"Rating must be between 1 and 100, got {rating}")

    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    release_logtext = make_release_logtext(
        title=release.releasetitle, releasedate=release.releasedate, artists=release.releaseartists
    )

    if f := find_release_datafile(release.source_path):
        with lock(c, release_lock_name(release_id)):
            with f.open("rb") as fp:
                data = tomllib.load(fp)
            if rating is not None:
                data["rating"] = rating
            else:
                data.pop("rating", None)
            with f.open("wb") as fp:
                tomli_w.dump(data, fp)
        logger.info(f"Set rating of release {release_logtext} to {rating}")
        update_cache_for_releases(c, [release.source_path], force=True)
        return

    logger.critical(f"Failed to find .rose.toml in {release.source_path}")


def set_release_cover_art(
    c: Config,
    release_id: str,
    new_cover_art_path: Path,
) -> None:
    """
    This function removes all potential cover arts in the release source directory and copies the
    file located at the passed in path to `cover.{ext}` in the release source directory.
    """
    suffix = new_cover_art_path.suffix.lower()
    if suffix[1:] not in c.valid_art_exts:
        raise InvalidCoverArtFileError(
            f"File {new_cover_art_path.name}'s extension is not supported for cover images: "
            "To change this, please read the configuration documentation"
        )

    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    release_logtext = make_release_logtext(
        title=release.releasetitle,
        releasedate=release.releasedate,
        artists=release.releaseartists,
    )

    for f in release.source_path.iterdir():
        if f.name.lower() in c.valid_cover_arts:
            logger.debug(f"Deleting existing cover art {f.name} in {release_logtext}")
            send2trash(f)
    shutil.copyfile(new_cover_art_path, release.source_path / f"cover{new_cover_art_path.suffix}")
    logger.info(f"Set the cover of release {release_logtext} to {new_cover_art_path.name}")
    update_cache_for_releases(c, [release.source_path])


def delete_release_cover_art(c: Config, release_id: str) -> None:
    """This function deletes all potential cover arts in the release source directory."""
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    release_logtext = make_release_logtext(
        title=release.releasetitle,
        releasedate=release.releasedate,
        artists=release.releaseartists,
    )

    found = False
    for f in release.source_path.iterdir():
        if f.name.lower() in c.valid_cover_arts:
            logger.debug(f"Deleting existing cover art {f.name} in {release_logtext}")
            send2trash(f)
            found = True
    if found:
        logger.info(f"Deleted cover arts of release {release_logtext}")
    else:
        logger.info(f"No-Op: No cover arts found for release {release_logtext}")
    update_cache_for_releases(c, [release.source_path])


def _cover_art_filename(c: Config, data: bytes) -> str | None:
    """Return a filename that the cache recognizes as a cover art for the given image, if one exists."""
    if data.startswith(b"\xff\xd8\xff"):
        exts = ["jpg", "jpeg"]
    elif data.startswith(b"\x89PNG\r\n\x1a\n"):
        exts = ["png"]
    else:
        return None
    ext = next((e for e in exts if e in c.valid_art_exts), None)
    if ext is None or not c.cover_art_stems:
        return None
    stem = "cover" if "cover" in c.cover_art_stems else c.cover_art_stems[0]
    return f"{stem}.{ext}"


def _extract_release_cover_art(c: Config, release: Release, tracks: list[Track], release_logtext: str) -> None:
    """
    Move the cover art embedded in a release's tracks into an external cover art file, and remove
    all embedded images from the tracks. The caller holds the release lock and updates the cache
    afterwards.

    The release keeps a single cover art: the largest image by file size out of its external cover
    arts and the embedded covers that can be written as a valid cover art file. If an embedded cover
    wins, it is written to `cover.{ext}` and the external cover arts are trashed. An external cover
    art wins a tie.
    """
    embedded: list[tuple[Path, list[bytes]]] = []
    for t in sorted(tracks, key=lambda t: t.source_path):
        if arts := read_embedded_arts(t.source_path):
            embedded.append((t.source_path, arts))
    if not embedded:
        logger.debug(f"No-Op: No embedded cover arts found in release {release_logtext}")
        return

    # The cache looks for cover arts in the release's subdirectories too.
    externals = [f for f in release.source_path.rglob("*") if f.is_file() and f.name.lower() in c.valid_cover_arts]
    largest_external = max((f.stat().st_size for f in externals), default=-1)
    # Only the first image, the track's cover, is considered for extraction. On a tie, the first
    # track by path wins.
    extractable = [(arts[0], name) for _, arts in embedded if (name := _cover_art_filename(c, arts[0]))]
    cover, cover_name = max(extractable, key=lambda x: len(x[0]), default=(b"", ""))
    if not externals and not extractable:
        # Removing the embedded images would leave the release without any cover art.
        logger.warning(
            f"Skipped extracting the embedded cover arts of release {release_logtext}: none of them "
            "can be written as a cover art file with the configured cover_art_stems and valid_art_exts"
        )
        return

    if extractable and len(cover) > largest_external:
        cover_path = release.source_path / cover_name
        # A dangling symlink is not a cover art to the scan above, and writing through it would
        # create a file outside the release.
        if cover_path not in externals and os.path.lexists(cover_path):
            logger.warning(
                f"Skipped extracting the embedded cover arts of release {release_logtext}: "
                f"{cover_name} already exists and is not a readable cover art file"
            )
            return
        for f in externals:
            logger.info(f"Trashing the smaller cover art {f.name} of release {release_logtext}")
            send2trash(f)
        # Exclusive creation never follows a symlink.
        with cover_path.open("xb") as fp:
            fp.write(cover)
        logger.info(f"Extracted the embedded cover art of release {release_logtext} to {cover_name}")

    for path, arts in embedded:
        remove_embedded_arts(path, arts)
        logger.info(f"Removed the embedded cover art from {path.name} in release {release_logtext}")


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


FAILED_RELEASE_EDIT_FILENAME_REGEX = re.compile(r"failed-release-edit\.([^.]+)\.toml")


def serialize_release_metadata(
    c: Config,
    release_id: str,
    *,
    # If provided, read the starting TOML from this file instead of the audio tags.
    resume_file: Path | None = None,
) -> str:
    """
    Serialize a release's metadata into a TOML string suitable for editing. The frontend is
    responsible for presenting the TOML to the user (e.g. in $EDITOR) and passing the edited TOML
    to `upsert_release_metadata`.
    """
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    if resume_file is not None:
        m = FAILED_RELEASE_EDIT_FILENAME_REGEX.match(resume_file.name)
        if not m:
            raise InvalidReleaseEditResumeFileError(f"{resume_file.name} is not a valid release edit resume file")
        resume_uuid = m[1]
        if resume_uuid != release_id:
            raise InvalidReleaseEditResumeFileError(f"{resume_file.name} is not associated with this release")
        with resume_file.open("r") as fp:
            return fp.read()

    # Refresh the cache so that the source paths are current. The update is forced so that the
    # cache rereads the release tags from the same file that we read them from below. An unforced
    # update takes them from the first file whose mtime changed.
    update_cache_for_releases(c, [release.source_path], force=True)
    # Reload release in case any source paths changed.
    release = get_release(c, release_id)
    assert release is not None
    tracks = get_tracks_of_release(c, release)
    audiotags = [AudioTags.from_file(t.source_path) for t in tracks]
    return MetadataRelease.from_audiotags(release, tracks, audiotags).serialize()


def upsert_release_metadata(
    c: Config,
    release_id: str,
    toml: str,
    *,
    # If provided, this resume file is deleted once the edit is successfully applied.
    resume_file: Path | None = None,
    # The TOML that the edit started from (see `serialize_release_metadata`). If provided, the edit
    # fails when the release no longer serializes to it, instead of undoing the changes that were
    # made to the release while it was being edited.
    original_toml: str | None = None,
) -> None:
    """
    Apply an edited metadata TOML string (see `serialize_release_metadata`) to a release. On
    failure, the submitted TOML is written to a resume file in the cache directory so that the edit
    can be reattempted.
    """
    release = get_release(c, release_id)
    if not release:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    # The TOML may have been serialized long ago (a resume file, or a non-interactive apply), so
    # refresh the cache to pick up any track paths that changed since.
    update_cache_for_releases(c, [release.source_path])
    release = get_release(c, release_id)

    with lock(c, release_lock_name(release_id)):
        assert release is not None
        tracks = get_tracks_of_release(c, release)

        try:
            if original_toml is not None:
                audiotags = [AudioTags.from_file(t.source_path) for t in tracks]
                if MetadataRelease.from_audiotags(release, tracks, audiotags).serialize() != original_toml:
                    raise ReleaseEditFailedError("The release was modified while it was being edited.")
            try:
                release_meta = MetadataRelease.from_toml(toml, current_media=release.media)
            except (tomllib.TOMLDecodeError, KeyError) as e:
                raise ReleaseEditFailedError("Failed to decode TOML file.") from e
            # Check every track up front so that a mismatched edit fails before any tag is written.
            if missing := [t.id for t in tracks if t.id not in release_meta.tracks]:
                raise ReleaseEditFailedError(f"Edit is missing tracks of this release: {', '.join(missing)}")
            for t in tracks:
                track_meta = release_meta.tracks[t.id]
                tags = AudioTags.from_file(t.source_path)

                dirty = False

                # Track tags.
                if tags.tracknumber != track_meta.tracknumber:
                    tags.tracknumber = track_meta.tracknumber
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: tracknumber")
                if tags.discnumber != track_meta.discnumber:
                    tags.discnumber = track_meta.discnumber
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: discnumber")
                if tags.tracktitle != track_meta.title:
                    tags.tracktitle = track_meta.title
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: title")
                tart = MetadataArtist.to_mapping(track_meta.artists)
                if tags.trackartists != tart:
                    tags.trackartists = tart
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: artists")

                # Album tags.
                if tags.releasetitle != release_meta.title:
                    tags.releasetitle = release_meta.title
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: release")
                if tags.releasetype != release_meta.releasetype:
                    tags.releasetype = release_meta.releasetype.lower()
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: releasetype")
                if tags.releasedate != release_meta.releasedate:
                    tags.releasedate = release_meta.releasedate
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: releasedate")
                if tags.originaldate != release_meta.originaldate:
                    tags.originaldate = release_meta.originaldate
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: originaldate")
                if tags.compositiondate != release_meta.compositiondate:
                    tags.compositiondate = release_meta.compositiondate
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: compositiondate")
                if tags.recordingdate != release_meta.recordingdate:
                    tags.recordingdate = release_meta.recordingdate
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: recordingdate")
                if tags.edition != release_meta.edition:
                    tags.edition = release_meta.edition
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: edition")
                if tags.catalognumber != release_meta.catalognumber:
                    tags.catalognumber = release_meta.catalognumber
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: catalognumber")
                if tags.media != release_meta.media:
                    tags.media = release_meta.media
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: media")
                if tags.genre != release_meta.genres:
                    tags.genre = release_meta.genres
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: genre")
                if tags.secondarygenre != release_meta.secondary_genres:
                    tags.secondarygenre = release_meta.secondary_genres
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: secondarygenre")
                if tags.descriptor != release_meta.descriptors:
                    tags.descriptor = release_meta.descriptors
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: descriptor")
                if tags.label != release_meta.labels:
                    tags.label = release_meta.labels
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: label")
                aart = MetadataArtist.to_mapping(release_meta.artists)
                if tags.releaseartists != aart:
                    tags.releaseartists = aart
                    dirty = True
                    logger.debug(f"Modified tag detected for {t.source_path}: release_artists")

                if dirty:
                    logger.info(
                        f"Flushing changed tags to {str(t.source_path).removeprefix(str(c.music_source_dir) + '/')}"
                    )
                    tags.flush(c)

            if release_meta.new != release.new:
                toggle_release_new(c, release.id)
            if release_meta.favorite != release.favorite:
                toggle_release_favorite(c, release.id)
            if release_meta.rating != release.rating:
                set_release_rating(c, release.id, release_meta.rating)
        except Exception as e:
            new_resume_path = c.cache_dir / f"failed-release-edit.{release_id}.toml"
            with new_resume_path.open("w") as fp:
                fp.write(toml)
            raise ReleaseEditFailedError(
                f"""\
Failed to apply release edit: {e}

--------

The submitted metadata TOML file has been written to {new_resume_path.resolve()}.

You can reattempt the release edit and fix the metadata file with the command:

    $ music releases edit --resume {shlex.quote(str(new_resume_path.resolve()))} {shlex.quote(release_id)}
        """
            ) from e

    if resume_file:
        resume_file.unlink()

    update_cache_for_releases(c, [release.source_path], force=True)


def find_releases_matching_rule(
    c: Config,
    matcher: MatcherExpression,
    *,
    include_loose_tracks: bool = True,
) -> list[Release]:
    if not isinstance(matcher, Matcher):
        matching_ids = _find_release_ids_matching_expression(c, matcher, include_loose_tracks=include_loose_tracks)
        return list_releases(c, list(matching_ids), include_loose_tracks=include_loose_tracks)

    # Implement optimizations for common lookups. Only applies to strict lookups. The cache filters
    # are case sensitive, and ignore an empty needle (`^$`).
    # TODO: Morning
    pattern = matcher.pattern
    if pattern.strict_start and pattern.strict_end and pattern.needle and not pattern.case_insensitive:
        if matcher.tags == ALL_TAGS["artist"]:
            return filter_releases(
                c,
                all_artist_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )
        if matcher.tags == ALL_TAGS["releaseartist"]:
            return filter_releases(
                c,
                release_artist_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )
        if matcher.tags == ["genre"]:
            return filter_releases(
                c,
                genre_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )
        if matcher.tags == ["label"]:
            return filter_releases(
                c,
                label_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )
        if matcher.tags == ["descriptor"]:
            return filter_releases(
                c,
                descriptor_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )
        if matcher.tags == ["releasetype"]:
            return filter_releases(
                c,
                release_type_filter=matcher.pattern.needle,
                include_loose_tracks=include_loose_tracks,
            )

    exact_matchers = expand_case_insensitive_matcher(c, matcher)
    if exact_matchers:
        found = [
            r.id
            for m in exact_matchers
            for r in find_releases_matching_rule(c, m, include_loose_tracks=include_loose_tracks)
        ]
        return list_releases(c, uniq(found), include_loose_tracks=include_loose_tracks)

    release_ids = [
        x.id for x in fast_search_for_matching_releases(c, matcher, include_loose_tracks=include_loose_tracks)
    ]
    releases = list_releases(c, release_ids, include_loose_tracks=include_loose_tracks)
    return filter_release_false_positives_using_read_cache(
        c, matcher, releases, include_loose_tracks=include_loose_tracks
    )


def _find_release_ids_matching_expression(
    c: Config,
    matcher: MatcherExpression,
    *,
    include_loose_tracks: bool,
) -> set[str]:
    """
    Find the releases that match a boolean expression of matchers by combining the releases that
    each matcher finds. That way, a matcher finds the same releases inside of an expression as it
    does on its own, including the releases that it only finds through aliases and child genres.
    """
    if isinstance(matcher, Matcher):
        return {r.id for r in find_releases_matching_rule(c, matcher, include_loose_tracks=include_loose_tracks)}
    if isinstance(matcher, MatcherNot):
        found = _find_release_ids_matching_expression(c, matcher.operand, include_loose_tracks=include_loose_tracks)
        return {r.id for r in list_releases(c, include_loose_tracks=include_loose_tracks)} - found
    operands = [
        _find_release_ids_matching_expression(c, x, include_loose_tracks=include_loose_tracks) for x in matcher.operands
    ]
    return set.intersection(*operands) if isinstance(matcher, MatcherAnd) else set.union(*operands)


def find_releases_with_matching_track(c: Config, matcher: MatcherExpression) -> list[Release]:
    """
    Find the releases that have at least one track that matches. Unlike find_releases_matching_rule,
    this supports matchers on track tags.
    """
    if all(t in RELEASE_TAGS for m in list_matchers(matcher) for t in m.tags):
        return find_releases_matching_rule(c, matcher)
    return list({t.release.id: t.release for t in find_tracks_matching_rule(c, matcher)}.values())


TagEntity = Literal["artist", "genre", "descriptor", "label"]


def list_tag_entities_of_releases(c: Config, entity: TagEntity, releases: list[Release]) -> set[str]:
    """
    List the artists, genres, descriptors, or labels that at least one of the releases belongs to.

    This is the inverse of finding the releases of an entity with a strict matcher in
    find_releases_matching_rule: a release also belongs to the main artists and labels that its
    artists and labels are aliases of, and to the parent genres of its genres.
    """
    rval: set[str] = set()
    for r in releases:
        if entity == "artist":
            # This already includes the main artists.
            rval.update(a.name for a in r.releaseartists.all)
        elif entity == "genre":
            rval.update(r.genres, r.parent_genres, r.secondary_genres, r.parent_secondary_genres)
        elif entity == "descriptor":
            rval.update(r.descriptors)
        elif entity == "label":
            unvisited = [la for la in r.labels if la not in rval]
            while unvisited:
                cur = unvisited.pop()
                if cur not in rval:
                    rval.add(cur)
                    unvisited.extend(c.label_aliases_parents_map.get(cur, []))
    return rval


def run_actions_on_release(
    c: Config,
    release_id: str,
    actions: list[Action],
    *,
    dry_run: bool = False,
    confirm_yes: bool = False,
    preview: ChangesPreviewer | None = None,
    confirm: ChangesConfirmer | None = None,
) -> None:
    """Run rule engine actions on a release."""
    release = get_release(c, release_id)
    if release is None:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")
    tracks = get_tracks_of_release(c, release)
    audiotags = [AudioTags.from_file(t.source_path) for t in tracks]
    execute_metadata_actions(
        c, actions, audiotags, dry_run=dry_run, confirm_yes=confirm_yes, preview=preview, confirm=confirm
    )


def reflush_releases(
    c: Config,
    *,
    # Leave as None to reflush all releases.
    release_ids: list[str] | None = None,
    # Leave as None to follow the `rename_source_files` configuration option.
    rename: bool | None = None,
    # Leave as None to follow the `extract_embedded_cover_arts` configuration option.
    extract_covers: bool | None = None,
) -> None:
    """
    Rewrite the tags of the tracks in the given releases in Music's canonical tag format, move the
    cover arts embedded in the tracks into external cover art files, and rename the release
    directories and track files in the source directory to match the source path templates.

    The cache update never rewrites existing tags or moves files; this function is the only place
    where those filesystem edits happen in bulk.

    This runs over the whole library, so it avoids opening files. We update the cache first, which
    only reads the files that changed, and then let the cache tell us which tracks have tags to
    rewrite or cover arts to extract and which releases have paths to rename. Everything else is
    skipped without touching the disk.
    """
    if rename is None:
        rename = c.rename_source_files
    if extract_covers is None:
        extract_covers = c.extract_embedded_cover_arts
    if release_ids is None:
        update_cache_for_releases(c)
        update_cache_evict_nonexistent_releases(c)
    else:
        releases = list_releases(c, release_ids)
        missing = set(release_ids) - {r.id for r in releases}
        if missing:
            raise ReleaseDoesNotExistError(f"Release {', '.join(sorted(missing))} does not exist")
        update_cache_for_releases(c, [r.source_path for r in releases])
    releases = list_releases(c, release_ids)

    needing_tag_flush, with_embedded_art = list_reflushable_track_ids(c)
    reflushed_dirs: list[Path] = []
    for release, tracks in get_tracks_of_releases(c, releases):
        extract = extract_covers and any(t.id in with_embedded_art for t in tracks)
        if not extract and not any(t.id in needing_tag_flush for t in tracks):
            continue
        logtext = make_release_logtext(
            title=release.releasetitle,
            releasedate=release.releasedate,
            artists=release.releaseartists,
        )
        with lock(c, release_lock_name(release.id), timeout=900.0):
            # Fetch the tracks again now that we hold the lock. The flush itself reads the file and
            # leaves it alone if it no longer needs a flush.
            tracks = get_tracks_of_release(c, release)
            for track in tracks:
                if track.id in needing_tag_flush:
                    AudioTags.from_file(track.source_path).flush(c)
            if extract:
                _extract_release_cover_art(c, release, [t for t in tracks if t.id in with_embedded_art], logtext)
        reflushed_dirs.append(release.source_path)
        logger.info(f"Reflushed release {logtext}")
    logger.info(f"Reflushed {len(reflushed_dirs)} of {len(releases)} releases: the others had nothing to reflush")
    if reflushed_dirs:
        update_cache_for_releases(c, reflushed_dirs)
        # Fetch the releases again: rewriting the tags may have normalized the values that the path
        # templates are evaluated with.
        releases = list_releases(c, [r.id for r in releases])
    if not rename:
        return

    renamed_dirs: list[Path] = []
    for release, tracks in get_tracks_of_releases(c, releases):
        # Check from the cached paths alone, without touching the disk, if there is nothing to rename.
        _strip_artist_aliases(release, tracks)
        if _wanted_release_dirname(c, release) == release.source_path.name and all(
            _wanted_track_filename(c, t) == str(t.source_path).removeprefix(f"{release.source_path}/") for t in tracks
        ):
            continue
        with lock(c, release_lock_name(release.id), timeout=900.0):
            tracks = get_tracks_of_release(c, release)
            _strip_artist_aliases(release, tracks)
            if _rename_release_source_files(c, release, tracks):
                renamed_dirs.append(release.source_path)
    if renamed_dirs:
        update_cache_for_releases(c, renamed_dirs)


def _strip_artist_aliases(release: Release, tracks: list[Track]) -> None:
    """Remove the artist aliases in place: the source path templates are evaluated without them."""
    for mapping in [release.releaseartists, *(m for t in tracks for m in (t.trackartists, t.release.releaseartists))]:
        for _, artists in mapping.items():
            artists[:] = [a for a in artists if not a.alias]


def _wanted_release_dirname(c: Config, release: Release) -> str:
    wanted_dirname = evaluate_release_template(c.path_templates.source.release, release)
    return sanitize_dirname(c, wanted_dirname, True, sanitize_diacritics=True)


def _wanted_track_filename(c: Config, track: Track) -> str:
    wanted_filename = evaluate_track_template(c.path_templates.source.track, track)
    return sanitize_filename(c, wanted_filename, True, sanitize_diacritics=True)


def _rename_release_source_files(c: Config, release: Release, tracks: list[Track]) -> bool:
    """
    Rename the release directory and its track files to match the source path templates. Mutates
    the passed in release and tracks to contain the new paths. Returns whether anything was renamed.
    """
    renamed = False
    wanted_dirname = _wanted_release_dirname(c, release)
    # Iterate until we've either:
    # 1. Realized that the name of the source path matches the desired dirname (which we
    #    may not realize immediately if there are name conflicts).
    # 2. Or renamed the source directory to match our desired name.
    original_wanted_dirname = wanted_dirname
    collision_no = 2
    while wanted_dirname != release.source_path.name:
        new_source_path = release.source_path.with_name(wanted_dirname)
        # If there is a collision, bump the collision counter and retry.
        if new_source_path.exists():
            # Except if we collided with ourselves: MacOS filesystems treat names that differ only in
            # Unicode normalization or case as the same name.
            if new_source_path.samefile(release.source_path):
                break
            new_max_len = c.max_filename_bytes - (3 + len(str(collision_no)))
            wanted_dirname = f"{original_wanted_dirname[:new_max_len]} [{collision_no}]"
            collision_no += 1
            continue
        # If no collision, rename the directory.
        old_source_path = release.source_path
        old_source_path.rename(new_source_path)
        renamed = True
        logger.info(f"Renamed source release directory {old_source_path.name} to {new_source_path.name}")
        release.source_path = new_source_path
        for track in tracks:
            tracklocalpath = str(track.source_path).removeprefix(f"{old_source_path}/")
            track.source_path = release.source_path / tracklocalpath
    for track in tracks:
        wanted_filename = _wanted_track_filename(c, track)
        # And repeat a similar process to the release rename handling. Except: we can have
        # arbitrarily nested files here, so we need to compare more than the name.
        original_wanted_stem = Path(wanted_filename).stem
        original_wanted_suffix = Path(wanted_filename).suffix
        collision_no = 2
        while (
            relpath := str(track.source_path).removeprefix(f"{release.source_path}/")
        ) and wanted_filename != relpath:
            new_source_path = release.source_path / wanted_filename
            if new_source_path.exists():
                if new_source_path.samefile(track.source_path):
                    break
                new_max_len = c.max_filename_bytes - (3 + len(str(collision_no)) + len(original_wanted_suffix))
                wanted_filename = f"{original_wanted_stem[:new_max_len]} [{collision_no}]{original_wanted_suffix}"
                collision_no += 1
                continue
            track.source_path.rename(new_source_path)
            renamed = True
            track.source_path = new_source_path
            logger.info(
                f"Renamed source file {release.source_path.name}/{relpath} to {release.source_path.name}/{wanted_filename}"
            )
            # And clean out any empty directories post-rename.
            while relpath := os.path.dirname(relpath):
                relppp = release.source_path / relpath
                if not relppp.is_dir() or list(relppp.iterdir()):
                    break
                relppp.rmdir()
    return renamed


def create_single_release(
    c: Config,
    track_path: Path,
    *,
    releasetype: Literal["single", "loosetrack"] = "single",
    update_references: bool = False,
) -> None:
    """Takes a track and copies it into a brand new "single" release with only that track."""
    if not track_path.is_file():
        raise FileNotFoundError(f"Failed to extract single: file {track_path} not found")

    # Step 1. Compute the new directory name for the single.
    af = AudioTags.from_file(track_path)
    old_track_id = af.id
    title = (af.tracktitle or "Unknown Title").strip()

    dirname = f"{artistsfmt(af.trackartists)} - "
    if af.releasedate:
        dirname += f"{af.releasedate.year}. "
    dirname += title
    # Handle directory name collisions.
    collision_no = 2
    original_dirname = dirname
    while True:
        if not (c.music_source_dir / dirname).exists():
            break
        dirname = f"{original_dirname} [{collision_no}]"
        collision_no += 1
    # Step 2. Make the new directory and copy the track. If cover art is in track's current
    # directory, copy that over too.
    source_path = c.music_source_dir / dirname
    source_path.mkdir()
    new_track_path = source_path / f"01. {title}{track_path.suffix}"
    shutil.copyfile(track_path, new_track_path)
    for f in track_path.parent.iterdir():
        if f.name.lower() in c.valid_cover_arts:
            shutil.copyfile(f, source_path / f.name)
            break
    # Step 3. Update the tags of the new track. Clear the Music IDs too: this is a brand new track.
    af = AudioTags.from_file(new_track_path)
    af.releasetitle = title
    af.releasetype = releasetype
    af.releaseartists = af.trackartists
    af.tracknumber = "1"
    af.discnumber = "1"
    af.release_id = None
    af.id = None
    af.flush(c)
    logger.info(f"Created phony single release {source_path.name}")
    # Step 4: Update the cache!
    update_cache_for_releases(c, [source_path])
    # Step 5: Default extracted singles to not new: if it is new, why are you meddling with it?
    datafile = find_release_datafile(source_path)
    if datafile and (m := STORED_DATA_FILE_REGEX.match(datafile.name)):
        release_id = m[1]
    else:
        raise MusicError(f"Impossible: Failed to parse release ID from newly created single directory {source_path}")
    toggle_release_new(c, release_id)
    # Step 6: If update_references is set, update all playlist references from the old track to
    # the new track. Read the new track ID after cache update, since the cache assigns IDs.
    if update_references and old_track_id:
        af = AudioTags.from_file(new_track_path)
        new_track_id = af.id
        if new_track_id:
            _update_playlist_references(c, old_track_id, new_track_id)


def _update_playlist_references(c: Config, old_track_id: str, new_track_id: str) -> None:
    """Scan all playlists and replace references to old_track_id with new_track_id."""
    playlists_dir = c.music_source_dir / "!playlists"
    if not playlists_dir.exists():
        return
    updated_playlists: list[str] = []
    for playlist_file in playlists_dir.iterdir():
        if playlist_file.suffix != ".toml":
            continue
        playlist_name = playlist_file.stem
        with lock(c, playlist_lock_name(playlist_name)):
            with playlist_file.open("rb") as fp:
                data = tomllib.load(fp)
            tracks = data.get("tracks", [])
            modified = False
            for entry in tracks:
                if entry.get("uuid") == old_track_id:
                    entry["uuid"] = new_track_id
                    modified = True
            if modified:
                data["tracks"] = tracks
                with playlist_file.open("wb") as fp:
                    tomli_w.dump(data, fp)
                updated_playlists.append(playlist_name)
                logger.info(
                    f"Updated playlist {playlist_name}: replaced track reference {old_track_id} -> {new_track_id}"
                )
    if updated_playlists:
        update_cache_for_playlists(c, updated_playlists, force=True)
