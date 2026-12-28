"""
The collages module provides functions for interacting with collages.
"""

import logging
import tomllib
from pathlib import Path
from typing import Any

import tomli_w
from send2trash import send2trash

from music.cache import (
    collage_lock_name,
    get_release_logtext,
    lock,
    update_cache_evict_nonexistent_collages,
    update_cache_for_collages,
)
from music.common import MusicExpectedError, find_normalized_path, is_adjacent_file, ported
from music.config import Config
from music.releases import ReleaseDoesNotExistError

logger = logging.getLogger(__name__)


@ported
class DescriptionMismatchError(MusicExpectedError):
    pass


@ported
class CollageModifiedDuringEditError(MusicExpectedError):
    pass


@ported
class CollageDoesNotExistError(MusicExpectedError):
    pass


@ported
class CollageAlreadyExistsError(MusicExpectedError):
    pass


@ported
def create_collage(c: Config, name: str) -> None:
    (c.music_source_dir / "!collages").mkdir(parents=True, exist_ok=True)
    path = collage_path(c, name)
    with lock(c, collage_lock_name(name)):
        if path.exists():
            raise CollageAlreadyExistsError(f"Collage {name} already exists")
        path.touch()
    logger.info(f"Created collage {name} in source directory")
    update_cache_for_collages(c, [name], force=True)


@ported
def delete_collage(c: Config, name: str) -> None:
    path = collage_path(c, name)
    with lock(c, collage_lock_name(name)):
        if not path.exists():
            raise CollageDoesNotExistError(f"Collage {name} does not exist")
        send2trash(path)
    logger.info(f"Deleted collage {name} from source directory")
    # Another file may have the same name in a different Unicode form. If so, it takes over the name.
    update_cache_for_collages(c, [name], force=True)
    update_cache_evict_nonexistent_collages(c)


@ported
def rename_collage(c: Config, old_name: str, new_name: str) -> None:
    old_path = collage_path(c, old_name)
    new_path = collage_path(c, new_name)
    with lock(c, collage_lock_name(old_name)), lock(c, collage_lock_name(new_name)):
        if not old_path.exists():
            raise CollageDoesNotExistError(f"Collage {old_name} does not exist")
        if new_path.exists():
            raise CollageAlreadyExistsError(f"Collage {new_name} already exists")
        adjacent_files = [f for f in old_path.parent.iterdir() if is_adjacent_file(f, old_path) and f.suffix != ".toml"]
        old_path.rename(new_path)
        # And also rename all files with the same stem (e.g. cover arts).
        for old_adjacent_file in adjacent_files:
            new_adjacent_file = old_adjacent_file.with_name(new_path.stem + old_adjacent_file.suffix)
            if new_adjacent_file.exists():
                continue
            old_adjacent_file.rename(new_adjacent_file)
            logger.debug("Renaming collage-adjacent file {old_adjacent_file} to {new_adjacent_file}")
    logger.info(f"Renamed collage {old_name} to {new_name}")
    update_cache_for_collages(c, [old_name, new_name], force=True)
    update_cache_evict_nonexistent_collages(c)


@ported
def remove_release_from_collage(c: Config, collage_name: str, release_id: str) -> None:
    release_logtext = get_release_logtext(c, release_id)
    if not release_logtext:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    path = collage_path(c, collage_name)
    if not path.exists():
        raise CollageDoesNotExistError(f"Collage {collage_name} does not exist")
    with lock(c, collage_lock_name(collage_name)):
        with path.open("rb") as fp:
            data = tomllib.load(fp)
        old_releases = data.get("releases", [])
        releases_new = [r for r in old_releases if r["uuid"] != release_id]
        if old_releases == releases_new:
            logger.info(f"No-Op: Release {release_logtext} not in collage {collage_name}")
            return
        data["releases"] = releases_new
        with path.open("wb") as fp:
            tomli_w.dump(data, fp)
    logger.info(f"Removed release {release_logtext} from collage {collage_name}")
    update_cache_for_collages(c, [collage_name], force=True)


@ported
def add_release_to_collage(
    c: Config,
    collage_name: str,
    release_id: str,
) -> None:
    release_logtext = get_release_logtext(c, release_id)
    if not release_logtext:
        raise ReleaseDoesNotExistError(f"Release {release_id} does not exist")

    path = collage_path(c, collage_name)
    if not path.exists():
        raise CollageDoesNotExistError(f"Collage {collage_name} does not exist")

    with lock(c, collage_lock_name(collage_name)):
        with path.open("rb") as fp:
            data = tomllib.load(fp)
        data["releases"] = data.get("releases", [])
        # Check to see if release is already in the collage. If so, no op. We don't support
        # duplicate collage entries.
        for r in data["releases"]:
            if r["uuid"] == release_id:
                logger.info(f"No-Op: Release {release_logtext} already in collage {collage_name}")
                return
        data["releases"].append({"uuid": release_id, "description_meta": release_logtext})
        with path.open("wb") as fp:
            tomli_w.dump(data, fp)
    logger.info(f"Added release {release_logtext} to collage {collage_name}")
    update_cache_for_collages(c, [collage_name], force=True)


@ported
def serialize_collage(c: Config, collage_name: str) -> str:
    """
    Serialize a collage's release list into a newline-delimited string of release descriptions,
    suitable for editing. The frontend is responsible for presenting this to the user and passing
    the edited result to `upsert_collage`.
    """
    path = collage_path(c, collage_name)
    if not path.exists():
        raise CollageDoesNotExistError(f"Collage {collage_name} does not exist")
    with path.open("rb") as fp:
        data = tomllib.load(fp)
    return "\n".join(r["description_meta"] for r in data.get("releases", []))


@ported
def upsert_collage(
    c: Config,
    collage_name: str,
    edited_descriptions: str,
    *,
    # The descriptions that the edit started from (see `serialize_collage`). If provided, the edit
    # fails when the collage no longer serializes to them, instead of undoing the changes that were
    # made to the collage while it was being edited.
    original_descriptions: str | None = None,
) -> None:
    """
    Apply an edited newline-delimited string of release descriptions (see `serialize_collage`) to a
    collage, reordering/removing releases to match.
    """
    path = collage_path(c, collage_name)
    if not path.exists():
        raise CollageDoesNotExistError(f"Collage {collage_name} does not exist")
    with lock(c, collage_lock_name(collage_name), timeout=60.0):
        with path.open("rb") as fp:
            data = tomllib.load(fp)
        raw_releases = data.get("releases", [])
        descriptions = "\n".join(r["description_meta"] for r in raw_releases)
        if original_descriptions is not None and original_descriptions != descriptions:
            raise CollageModifiedDuringEditError(
                f"Collage {collage_name} was modified while it was being edited. Please redo the edit."
            )
        uuid_mapping = {r["description_meta"]: r["uuid"] for r in raw_releases}

        edited_releases: list[dict[str, Any]] = []
        for desc in edited_descriptions.strip().split("\n"):
            try:
                uuid = uuid_mapping[desc]
            except KeyError as e:
                raise DescriptionMismatchError(
                    f"Release {desc} does not match a known release in the collage. Was the line edited?"
                ) from e
            edited_releases.append({"uuid": uuid, "description_meta": desc})
        data["releases"] = edited_releases

        with path.open("wb") as fp:
            tomli_w.dump(data, fp)
    logger.info(f"Edited collage {collage_name} from EDITOR")
    update_cache_for_collages(c, [collage_name], force=True)


@ported
def collage_path(c: Config, name: str) -> Path:
    return find_normalized_path(c.music_source_dir / "!collages" / f"{name}.toml")
