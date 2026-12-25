import dataclasses
import os
import shutil
import tomllib
import unicodedata
import uuid
from pathlib import Path
from typing import Any

import pytest
from click.testing import CliRunner
from music import AudioTags, Config, ReleaseEditFailedError, get_release, update_cache
from music_vfs.virtualfs_test import start_virtual_fs

from music_cli.cli import (
    Context,
    DuplicateReleaseArgError,
    InvalidEditOptionsError,
    InvalidReleaseArgError,
    InvalidTrackArgError,
    collages,
    edit,
    edit_playlist,
    edit_release_cmd,
    parse_collage_argument,
    parse_playlist_argument,
    parse_release_argument,
    parse_track_argument,
    playlists,
    releases,
    unwatch,
    watch,
)


@pytest.mark.usefixtures("seeded_cache")
def test_parse_release_from_path(config: Config) -> None:
    with start_virtual_fs(config):
        # Directory is resolved.
        path = str(config.vfs.mount_dir / "1. Releases" / "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]")
        assert parse_release_argument(path) == "r1"
        # UUID is no-opped.
        uuid_value = str(uuid.uuid4())
        assert parse_release_argument(uuid_value) == uuid_value
        # Non-existent path raises error.
        with pytest.raises(InvalidReleaseArgError):
            assert parse_release_argument(str(config.vfs.mount_dir / "1. Releases" / "lalala"))
        # Non-release directory raises error.
        with pytest.raises(InvalidReleaseArgError):
            assert parse_release_argument(str(config.vfs.mount_dir / "1. Releases"))
        # File raises error.
        with pytest.raises(InvalidReleaseArgError):
            assert parse_release_argument(
                str(
                    config.vfs.mount_dir
                    / "1. Releases"
                    / "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]"
                    / "01 - Track 1.m4a"
                )
            )


def test_parse_release_from_ignored_duplicate_path(config: Config, source_dir: Path) -> None:
    """Test that the path of an ignored duplicate does not act on the release that kept the ID."""
    retained = source_dir / "Test Release 1"
    duplicate = source_dir / "Test Release 1 copy"
    shutil.copytree(retained, duplicate)
    update_cache(config)
    release_id = parse_release_argument(str(retained), c=config)
    release = get_release(config, release_id)
    assert release is not None
    assert release.source_path == retained

    with pytest.raises(DuplicateReleaseArgError):
        parse_release_argument(str(duplicate), c=config)
    # Deleting by the duplicate's path fails and leaves both directories alone.
    res = CliRunner().invoke(releases, ["delete", str(duplicate)], obj=Context(config=config))
    assert isinstance(res.exception, DuplicateReleaseArgError)
    assert retained.is_dir()
    assert duplicate.is_dir()
    assert get_release(config, release_id) == release

    # As does a symlink in the source directory to a duplicate that lives outside of it.
    outside = config.music_source_dir.parent / "zoutside"
    shutil.copytree(retained, outside)
    (source_dir / "Test Release 1 link").symlink_to(outside)
    update_cache(config)
    with pytest.raises(DuplicateReleaseArgError):
        parse_release_argument(str(source_dir / "Test Release 1 link"), c=config)
    assert get_release(config, release_id) == release

    # The retained path and the release ID still work.
    assert parse_release_argument(release_id, c=config) == release_id
    res = CliRunner().invoke(releases, ["delete", str(retained)], obj=Context(config=config))
    assert res.exit_code == 0
    assert not retained.exists()
    assert duplicate.is_dir()


def test_parse_track_id_from_path(config: Config, source_dir: Path) -> None:
    af = AudioTags.from_file(source_dir / "Test Release 1" / "01.m4a")
    track_id = af.id
    assert track_id is not None
    with start_virtual_fs(config):
        # Track path is resolved.
        path = str(source_dir / "Test Release 1" / "01.m4a")
        assert parse_track_argument(path) == track_id
        # UUID is no-opped.
        assert parse_track_argument(track_id) == track_id
        # Non-existent path raises error.
        with pytest.raises(InvalidTrackArgError):
            assert parse_track_argument(str(config.vfs.mount_dir / "1. Releases" / "lalala"))
        # Directory raises error.
        with pytest.raises(InvalidTrackArgError):
            assert parse_track_argument(str(source_dir / "Test Release 1"))
        # Weirdly named directory raises error.
        (source_dir / "hi.m4a").mkdir()
        with pytest.raises(InvalidTrackArgError):
            assert parse_track_argument(str(source_dir / "hi.m4a"))


def test_parse_collage_name_from_path(config: Config, source_dir: Path) -> None:
    with start_virtual_fs(config):
        # Directory path is resolved.
        path = str(config.vfs.mount_dir / "7. Collages" / "Rose Gold")
        assert parse_collage_argument(config, path) == "Rose Gold"
        # File path is resolved.
        path = str(source_dir / "!collages" / "Rose Gold.toml")
        assert parse_collage_argument(config, path) == "Rose Gold"
        # Name is no-opped.
        assert parse_collage_argument(config, "Rose Gold") == "Rose Gold"
        # Directories that are not collages are not resolved to a collage name.
        path = str(config.vfs.mount_dir / "8. Playlists" / "Lala Lisa")
        assert parse_collage_argument(config, path) == path
        path = str(source_dir / "Test Release 1")
        assert parse_collage_argument(config, path) == path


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
        assert parse_collage_argument(config, str(path)) == "Rose Gold"
        path = config.vfs.mount_dir / unicodedata.normalize("NFD", "Thé") / "Lala Lisa"
        assert parse_playlist_argument(config, str(path)) == "Lala Lisa"


def test_parse_playlist_name_from_path(config: Config, source_dir: Path) -> None:
    with start_virtual_fs(config):
        # Directory path is resolved.
        path = str(config.vfs.mount_dir / "8. Playlists" / "Lala Lisa")
        assert parse_playlist_argument(config, path) == "Lala Lisa"
        # File path is resolved.
        path = str(source_dir / "!playlists" / "Lala Lisa.toml")
        assert parse_playlist_argument(config, path) == "Lala Lisa"
        # Name is no-opped.
        assert parse_playlist_argument(config, "Lala Lisa") == "Lala Lisa"
        # Directories that are not playlists are not resolved to a playlist name.
        path = str(config.vfs.mount_dir / "7. Collages" / "Rose Gold")
        assert parse_playlist_argument(config, path) == path
        path = str(source_dir / "Test Release 1")
        assert parse_playlist_argument(config, path) == path


def test_release_cover_command_names() -> None:
    assert "set-cover" in releases.commands
    assert "delete-cover" in releases.commands
    assert "set-cover-release" not in releases.commands
    assert "delete-cover-release" not in releases.commands


def test_collage_commands_resolve_path_arguments(config: Config, source_dir: Path) -> None:
    ctx = Context(config=config)
    runner = CliRunner()
    toml_path = source_dir / "!collages" / "Rose Gold.toml"
    res = runner.invoke(collages, ["print", str(toml_path)], obj=ctx)
    assert res.exit_code == 0, res.output
    assert '"name": "Rose Gold"' in res.output
    res = runner.invoke(collages, ["delete", str(toml_path)], obj=ctx)
    assert res.exit_code == 0, res.output
    assert not toml_path.exists()


def test_playlist_commands_resolve_path_arguments(config: Config, source_dir: Path) -> None:
    ctx = Context(config=config)
    runner = CliRunner()
    toml_path = source_dir / "!playlists" / "Lala Lisa.toml"
    res = runner.invoke(playlists, ["print", str(toml_path)], obj=ctx)
    assert res.exit_code == 0, res.output
    assert '"name": "Lala Lisa"' in res.output
    res = runner.invoke(playlists, ["delete", str(toml_path)], obj=ctx)
    assert res.exit_code == 0, res.output
    assert not toml_path.exists()


def test_cache_watch_unwatch(monkeypatch: Any, config: Config) -> None:
    # Mock os._exit so that it doesn't just kill the test runner lol.
    def mock_exit(x: int) -> None:
        raise SystemExit(x)

    monkeypatch.setattr(os, "_exit", mock_exit)

    ctx = Context(config=config)
    runner = CliRunner()
    # Start the watchdog.
    res = runner.invoke(watch, obj=ctx)
    assert res.exit_code == 0
    assert config.watchdog_pid_path.is_file()
    with config.watchdog_pid_path.open("r") as fp:
        pid = int(fp.read())
    # Assert that the process is running. Signal 0 doesn't do anything, but it will error if the
    # process does not exist.
    try:
        os.kill(pid, 0)
    except OSError as e:
        raise AssertionError from e
    # Assert that we cannot start another watchdog.
    res = runner.invoke(watch, obj=ctx)
    assert res.exit_code == 1
    # Kill the watchdog.
    res = runner.invoke(unwatch, obj=ctx)
    assert res.exit_code == 0
    assert not config.watchdog_pid_path.exists()
    # Assert that we can't kill a non-existent watchdog.
    res = runner.invoke(unwatch, obj=ctx)
    assert res.exit_code == 1


def test_edit_collage_print_and_apply(config: Config, source_dir: Path) -> None:
    ctx = Context(config=config)
    runner = CliRunner()
    res = runner.invoke(edit, ["--print", "Rose Gold"], obj=ctx)
    assert res.exit_code == 0
    lines = res.stdout.strip().split("\n")
    assert len(lines) == 2

    # Apply from stdin.
    res = runner.invoke(edit, ["--apply", "-", "Rose Gold"], obj=ctx, input="\n".join(lines[::-1]))
    assert res.exit_code == 0
    with (source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [r["description_meta"] for r in data["releases"]] == lines[::-1]

    # Apply from a file.
    editfile = config.cache_dir / "edit.txt"
    editfile.write_text(lines[0] + "\n")
    res = runner.invoke(edit, ["--apply", str(editfile), "Rose Gold"], obj=ctx)
    assert res.exit_code == 0
    with (source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [r["description_meta"] for r in data["releases"]] == lines[:1]

    res = runner.invoke(edit, ["--print", "--apply", str(editfile), "Rose Gold"], obj=ctx)
    assert isinstance(res.exception, InvalidEditOptionsError)


def test_edit_playlist_print_and_apply(config: Config, source_dir: Path) -> None:
    ctx = Context(config=config)
    runner = CliRunner()
    res = runner.invoke(edit_playlist, ["--print", "Lala Lisa"], obj=ctx)
    assert res.exit_code == 0
    lines = res.stdout.strip().split("\n")
    assert len(lines) == 2

    res = runner.invoke(edit_playlist, ["--apply", "-", "Lala Lisa"], obj=ctx, input="\n".join(lines[::-1]))
    assert res.exit_code == 0
    with (source_dir / "!playlists" / "Lala Lisa.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert [t["description_meta"] for t in data["tracks"]] == lines[::-1]


def test_edit_release_print_and_apply(config: Config, source_dir: Path) -> None:
    release_id = parse_release_argument(str(source_dir / "Test Release 1"))
    ctx = Context(config=config)
    runner = CliRunner()
    res = runner.invoke(edit_release_cmd, ["--print", release_id], obj=ctx)
    assert res.exit_code == 0
    toml = res.stdout
    assert tomllib.loads(toml)["title"] == "I Love Blackpink"

    edited = toml.replace('title = "I Love Blackpink"', 'title = "I Really Love Blackpink"')
    assert edited != toml
    res = runner.invoke(edit_release_cmd, ["--apply", "-", release_id], obj=ctx, input=edited)
    assert res.exit_code == 0
    release = get_release(config, release_id)
    assert release is not None
    assert release.releasetitle == "I Really Love Blackpink"

    # The printed TOML round-trips.
    res = runner.invoke(edit_release_cmd, ["--print", release_id], obj=ctx)
    assert res.stdout == edited

    # An empty submission is rejected rather than treated as "no change".
    res = runner.invoke(edit_release_cmd, ["--apply", "-", release_id], obj=ctx, input="")
    assert isinstance(res.exception, ReleaseEditFailedError)
