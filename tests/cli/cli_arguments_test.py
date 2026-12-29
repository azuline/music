"""
Tests of how the commands of the `music` program resolve their arguments and edit entities, over the
shared fixtures of the test suite. These run the program over the library of a fixture, with the
virtual filesystem mounted where a test resolves a path in it.
"""

import dataclasses
import json
import shutil
import tomllib
import unicodedata
import uuid
from pathlib import Path

import pytest
from music import AudioTags, Config, get_release, list_releases, update_cache

from conftest import run_music, start_virtual_fs


def _error(c: Config, *args: str) -> str:
    """The name of the error that a command fails with."""
    return run_music(c, *args, exit_code=1).stdout.split(":")[0]


@pytest.mark.usefixtures("seeded_cache")
def test_parse_release_from_path(config: Config) -> None:
    releases = config.vfs.mount_dir / "1. Releases"
    with start_virtual_fs(config):
        # Directory is resolved.
        path = str(releases / "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]")
        assert json.loads(run_music(config, "releases", "print", path).stdout)["id"] == "r1"
        # UUID is no-opped.
        uuid_value = str(uuid.uuid4())
        assert _error(config, "releases", "print", uuid_value) == "music.releases.ReleaseDoesNotExistError"
        # Non-existent path raises error.
        assert _error(config, "releases", "print", str(releases / "lalala")) == "music_cli.cli.InvalidReleaseArgError"
        # Non-release directory raises error.
        assert _error(config, "releases", "print", str(releases)) == "music_cli.cli.InvalidReleaseArgError"
        # File raises error.
        path = str(releases / "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]" / "01. Track 1.m4a")
        assert _error(config, "releases", "print", path) == "music_cli.cli.InvalidReleaseArgError"


def test_parse_release_from_ignored_duplicate_path(config: Config, source_dir: Path) -> None:
    """Test that the path of an ignored duplicate does not act on the release that kept the ID."""
    retained = source_dir / "Test Release 1"
    duplicate = source_dir / "Test Release 1 copy"
    shutil.copytree(retained, duplicate)
    update_cache(config)
    release_id = json.loads(run_music(config, "releases", "print", str(retained)).stdout)["id"]
    release = get_release(config, release_id)
    assert release is not None
    assert release.source_path == retained

    assert _error(config, "releases", "print", str(duplicate)) == "music_cli.cli.DuplicateReleaseArgError"
    # Deleting by the duplicate's path fails and leaves both directories alone.
    assert _error(config, "releases", "delete", str(duplicate)) == "music_cli.cli.DuplicateReleaseArgError"
    assert retained.is_dir()
    assert duplicate.is_dir()
    assert get_release(config, release_id) == release

    # As does a symlink in the source directory to a duplicate that lives outside of it.
    outside = config.music_source_dir.parent / "zoutside"
    shutil.copytree(retained, outside)
    (source_dir / "Test Release 1 link").symlink_to(outside)
    update_cache(config)
    link = str(source_dir / "Test Release 1 link")
    assert _error(config, "releases", "print", link) == "music_cli.cli.DuplicateReleaseArgError"
    assert get_release(config, release_id) == release

    # The retained path and the release ID still work.
    assert json.loads(run_music(config, "releases", "print", release_id).stdout)["id"] == release_id
    run_music(config, "releases", "delete", str(retained))
    assert not retained.exists()
    assert duplicate.is_dir()


def test_parse_track_id_from_path(config: Config, source_dir: Path) -> None:
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    track_id = af.id
    assert track_id is not None
    with start_virtual_fs(config):
        # Track path is resolved.
        path = str(source_dir / "Test Release 1" / "01.m4a")
        assert json.loads(run_music(config, "tracks", "print", path).stdout)["id"] == track_id
        # UUID is no-opped.
        assert json.loads(run_music(config, "tracks", "print", track_id).stdout)["id"] == track_id
        # Non-existent path raises error.
        path = str(config.vfs.mount_dir / "1. Releases" / "lalala")
        assert _error(config, "tracks", "print", path) == "music_cli.cli.InvalidTrackArgError"
        # Directory raises error.
        path = str(source_dir / "Test Release 1")
        assert _error(config, "tracks", "print", path) == "music_cli.cli.InvalidTrackArgError"
        # Weirdly named directory raises error.
        (source_dir / "hi.m4a").mkdir()
        assert _error(config, "tracks", "print", str(source_dir / "hi.m4a")) == "music_cli.cli.InvalidTrackArgError"


def test_parse_collage_name_from_path(config: Config, source_dir: Path) -> None:
    def name(arg: str) -> str:
        collage = json.loads(run_music(config, "collages", "print", arg).stdout)
        assert isinstance(collage["name"], str)
        return collage["name"]

    with start_virtual_fs(config):
        # Directory path is resolved.
        assert name(str(config.vfs.mount_dir / "7. Collages" / "Rose Gold")) == "Rose Gold"
        # File path is resolved.
        assert name(str(source_dir / "!collages" / "Rose Gold.toml")) == "Rose Gold"
        # Name is no-opped.
        assert name("Rose Gold") == "Rose Gold"
        # Directories that are not collages are not resolved to a collage name.
        for path in [config.vfs.mount_dir / "8. Playlists" / "Lala Lisa", source_dir / "Test Release 1"]:
            res = run_music(config, "collages", "print", str(path), exit_code=1)
            assert res.stdout == f"music.collages.CollageDoesNotExistError: Collage {path} does not exist\n"


def test_parse_argument_from_path_in_decomposed_view(config: Config, source_dir: Path) -> None:
    """Paths may have decomposed names, e.g. on MacOS, while view names are always composed."""
    assert source_dir
    views = [
        dataclasses.replace(v, name={"collage": "Été", "playlist": "Thé"}[v.entity])
        for v in config.vfs.views
        if v.entity in ["collage", "playlist"]
    ]
    config = dataclasses.replace(config, vfs=dataclasses.replace(config.vfs, views=views))
    with start_virtual_fs(config):
        path = config.vfs.mount_dir / unicodedata.normalize("NFD", "Été") / "Rose Gold"
        assert json.loads(run_music(config, "collages", "print", str(path)).stdout)["name"] == "Rose Gold"
        path = config.vfs.mount_dir / unicodedata.normalize("NFD", "Thé") / "Lala Lisa"
        assert json.loads(run_music(config, "playlists", "print", str(path)).stdout)["name"] == "Lala Lisa"


def test_parse_playlist_name_from_path(config: Config, source_dir: Path) -> None:
    def name(arg: str) -> str:
        playlist = json.loads(run_music(config, "playlists", "print", arg).stdout)
        assert isinstance(playlist["name"], str)
        return playlist["name"]

    with start_virtual_fs(config):
        # Directory path is resolved.
        assert name(str(config.vfs.mount_dir / "8. Playlists" / "Lala Lisa")) == "Lala Lisa"
        # File path is resolved.
        assert name(str(source_dir / "!playlists" / "Lala Lisa.toml")) == "Lala Lisa"
        # Name is no-opped.
        assert name("Lala Lisa") == "Lala Lisa"
        # Directories that are not playlists are not resolved to a playlist name.
        for path in [config.vfs.mount_dir / "7. Collages" / "Rose Gold", source_dir / "Test Release 1"]:
            res = run_music(config, "playlists", "print", str(path), exit_code=1)
            assert res.stdout == f"music.playlists.PlaylistDoesNotExistError: Playlist {path} does not exist\n"


def test_release_cover_command_names(config: Config) -> None:
    commands = run_music(config, "releases", "--help").stdout
    assert "set-cover " in commands
    assert "delete-cover " in commands
    assert "set-cover-release" not in commands
    assert "delete-cover-release" not in commands


def test_collage_commands_resolve_path_arguments(config: Config, source_dir: Path) -> None:
    toml_path = source_dir / "!collages" / "Rose Gold.toml"
    assert '"name": "Rose Gold"' in run_music(config, "collages", "print", str(toml_path)).stdout
    run_music(config, "collages", "delete", str(toml_path))
    assert not toml_path.exists()


def test_playlist_commands_resolve_path_arguments(config: Config, source_dir: Path) -> None:
    toml_path = source_dir / "!playlists" / "Lala Lisa.toml"
    assert '"name": "Lala Lisa"' in run_music(config, "playlists", "print", str(toml_path)).stdout
    run_music(config, "playlists", "delete", str(toml_path))
    assert not toml_path.exists()


def test_edit_collage_print_and_apply(config: Config, source_dir: Path) -> None:
    lines = run_music(config, "collages", "edit", "--print", "Rose Gold").stdout.strip().split("\n")
    assert len(lines) == 2

    # Apply from stdin.
    run_music(config, "collages", "edit", "--apply", "-", "Rose Gold", stdin="\n".join(lines[::-1]))
    with (source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [r["description_meta"] for r in data["releases"]] == lines[::-1]

    # Apply from a file.
    editfile = config.cache_dir / "edit.txt"
    editfile.write_text(lines[0] + "\n")
    run_music(config, "collages", "edit", "--apply", str(editfile), "Rose Gold")
    with (source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [r["description_meta"] for r in data["releases"]] == lines[:1]

    args = ["collages", "edit", "--print", "--apply", str(editfile), "Rose Gold"]
    assert _error(config, *args) == "music_cli.cli.InvalidEditOptionsError"


def test_edit_playlist_print_and_apply(config: Config, source_dir: Path) -> None:
    lines = run_music(config, "playlists", "edit", "--print", "Lala Lisa").stdout.strip().split("\n")
    assert len(lines) == 2

    run_music(config, "playlists", "edit", "--apply", "-", "Lala Lisa", stdin="\n".join(lines[::-1]))
    with (source_dir / "!playlists" / "Lala Lisa.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [t["description_meta"] for t in data["tracks"]] == lines[::-1]


def test_edit_release_print_and_apply(config: Config, source_dir: Path) -> None:
    [release_id] = [r.id for r in list_releases(config) if r.source_path == source_dir / "Test Release 1"]
    toml = run_music(config, "releases", "edit", "--print", release_id).stdout
    assert tomllib.loads(toml)["title"] == "I Love Blackpink"

    edited = toml.replace('title = "I Love Blackpink"', 'title = "I Really Love Blackpink"')
    assert edited != toml
    run_music(config, "releases", "edit", "--apply", "-", release_id, stdin=edited)
    release = get_release(config, release_id)
    assert release is not None
    assert release.releasetitle == "I Really Love Blackpink"

    # The printed TOML round-trips.
    assert run_music(config, "releases", "edit", "--print", release_id).stdout == edited

    # An empty submission is rejected rather than treated as "no change".
    args = ["releases", "edit", "--apply", "-", release_id]
    assert _error(config, *args) == "music.releases.ReleaseEditFailedError"
