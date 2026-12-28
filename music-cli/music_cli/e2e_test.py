"""
End-to-end tests over the CLI. Unlike the other tests in this package, these run the `music` program
in a subprocess with a real configuration file and a real source directory, so they exercise
config parsing, cache invalidation, argument resolution, and the delegated library call together.

The program is the Rust binary or the Python package, per `MUSIC_IMPL`: see `conftest.music_command`.

The tests are intentionally brief: each one walks through a workflow and spot-checks the result.
The exhaustive behavioral tests live next to the library functions in music-py.
"""

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time
import tomllib
import unicodedata
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest
from music.audiotags import AudioTags
from music.common import IMPLEMENTATION
from music.config import Config

from conftest import (
    TEST_COLLAGE_1,
    TEST_PLAYLIST_1,
    TEST_RELEASE_1,
    TEST_RELEASE_2,
    TEST_RELEASE_3,
    TESTDATA,
    music_command,
    retry_for_sec,
)

Result = subprocess.CompletedProcess[str]
Music = Callable[..., Result]


@pytest.fixture
def config_path(isolated_dir: Path) -> Path:
    source_dir = isolated_dir / "source"
    source_dir.mkdir()
    shutil.copytree(TEST_RELEASE_1, source_dir / TEST_RELEASE_1.name)
    shutil.copytree(TEST_RELEASE_2, source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, source_dir / TEST_RELEASE_3.name)
    (isolated_dir / "mount").mkdir()

    path = isolated_dir / "config.toml"
    with path.open("w") as fp:
        fp.write(
            f"""\
music_source_dir = "{source_dir}"
cache_dir = "{isolated_dir / "cache"}"
vfs.mount_dir = "{isolated_dir / "mount"}"
"""
        )
    return path


@pytest.fixture
def music(config_path: Path) -> Music:
    """
    Invoke the CLI as a user would: `music("releases", "print-all")`. Asserts success by default.
    `stdin` is typed into the program, and `env` is added to its environment. The output of a
    command that leaves a daemon behind cannot be captured, as the daemon keeps it open.
    """

    def invoke(
        *args: str,
        exit_code: int = 0,
        stdin: str = "",
        env: dict[str, str] | None = None,
        capture_output: bool = True,
    ) -> Result:
        res = subprocess.run(
            [*music_command(), "--config", str(config_path), *args],
            input=stdin,
            stdout=subprocess.PIPE if capture_output else subprocess.DEVNULL,
            stderr=subprocess.PIPE if capture_output else subprocess.DEVNULL,
            text=True,
            env={**os.environ, **(env or {})},
        )
        assert res.returncode == exit_code, (
            f"music {' '.join(args)} exited {res.returncode}:\n{res.stdout}\n{res.stderr}"
        )
        return res

    invoke("cache", "update")
    return invoke


def _json(res: Result) -> Any:
    return json.loads(res.stdout)


def _release(music: Music, title: str) -> dict[str, Any]:
    [release] = [r for r in _json(music("releases", "print-all")) if r["releasetitle"] == title]
    assert isinstance(release, dict)
    return release


def test_entrypoint(config_path: Path) -> None:
    cmd = [*music_command(), "--config", str(config_path)]

    res = subprocess.run([*cmd, "version"], capture_output=True, text=True)
    assert res.returncode == 0
    assert res.stdout.strip()

    # Expected errors are printed without a traceback and exit with status code 1.
    res = subprocess.run([*cmd, "releases", "print", "lalala"], capture_output=True, text=True)
    assert res.returncode == 1
    assert "InvalidReleaseArgError" in res.stdout
    assert res.stderr == ""

    # A missing config file is also an expected error.
    res = subprocess.run([*cmd[:-1], "/nonexistent.toml", "version"], capture_output=True, text=True)
    assert res.returncode == 1
    assert "ConfigNotFoundError" in res.stdout


def test_releases(music: Music, isolated_dir: Path) -> None:
    releases = _json(music("releases", "print-all"))
    assert {r["releasetitle"] for r in releases} == {"I Love Blackpink", "I Love NewJeans", "I Love Carly"}
    assert len(_json(music("releases", "print-all", "releasetitle:NewJeans"))) == 1

    def titles(matcher: str) -> set[str]:
        return {r["releasetitle"] for r in _json(music("releases", "print-all", matcher))}

    assert titles("releasetitle:NewJeans or releaseartist:BLACKPINK") == {"I Love NewJeans", "I Love Blackpink"}
    assert titles("not (releasetitle:NewJeans or releaseartist:BLACKPINK)") == {"I Love Carly"}
    assert titles("not ('releasetitle:^I Love' and genre:^K-Pop$)") == {"I Love Carly"}
    assert titles("not not releasetitle:'I Love Carly'") == {"I Love Carly"}
    # A matcher that fails to parse prints where it went wrong.
    res = music("releases", "print-all", "releasetitle:I Love Carly", exit_code=1)
    assert "Expected `and` or `or` between matchers" in res.stdout
    res = music("releases", "print-all", "releasetitle:NewJeans and tracktitle:Track", exit_code=1)
    assert "tracktitle" in res.stdout

    # Releases can be addressed by both UUID and source path.
    release = _release(music, "I Love Blackpink")
    rid, rpath = release["id"], release["source_path"]
    assert _json(music("releases", "print", rid)) == _json(music("releases", "print", rpath))

    assert release["new"]
    music("releases", "toggle-new", rpath)
    assert not _json(music("releases", "print", rid))["new"]

    assert not release["favorite"]
    music("releases", "toggle-favorite", rid)
    assert _json(music("releases", "print", rid))["favorite"]

    music("releases", "set-rating", rid, "80")
    assert _json(music("releases", "print", rid))["rating"] == 80
    music("releases", "set-rating", rid, "--clear")
    assert _json(music("releases", "print", rid))["rating"] is None
    music("releases", "set-rating", rid, exit_code=2)

    cover = isolated_dir / "art.jpg"
    cover.touch()
    music("releases", "set-cover", rid, str(cover))
    assert _json(music("releases", "print", rid))["cover_image_path"] == str(Path(rpath) / "cover.jpg")
    music("releases", "delete-cover", rid)
    assert _json(music("releases", "print", rid))["cover_image_path"] is None

    # The test release's tracks have an embedded PNG cover art.
    music("reflush", rid)
    assert _json(music("releases", "print", rid))["cover_image_path"] is None
    music("reflush", "--extract-covers", rid)
    assert _json(music("releases", "print", rid))["cover_image_path"] == str(Path(rpath) / "cover.png")

    music("releases", "run-rule", "--dry-run", rid, "releasetitle/replace:Dry Run")
    assert _json(music("releases", "print", rid))["releasetitle"] == "I Love Blackpink"
    music("releases", "run-rule", "--yes", rid, "releasetitle/replace:I Love Rosé")
    release = _json(music("releases", "print", rid))
    assert release["releasetitle"] == "I Love Rosé"

    music("releases", "create-single", release["tracks"][0]["source_path"])
    assert len(_json(music("releases", "print-all", "releasetype:single"))) == 1

    # Renames happen only on an explicit reflush.
    assert Path(rpath).name == TEST_RELEASE_1.name
    # An empty release argument is an error, not a reflush of the whole library.
    music("reflush", "--rename", "", exit_code=1)
    assert Path(rpath).is_dir()
    music("reflush", "--rename", rid)
    rpath = _json(music("releases", "print", rid))["source_path"]
    assert Path(rpath).name == "BLACKPINK - 1990. I Love Rose [FAVORITE]"
    assert Path(rpath).is_dir()

    music("releases", "delete", rid)
    assert not Path(rpath).exists()
    assert len(_json(music("releases", "print-all"))) == 3


def test_tracks(music: Music) -> None:
    tracks = _json(music("tracks", "print-all"))
    assert len(tracks) == 6
    assert len(_json(music("tracks", "print-all", "'tracktitle:^Track 1$'"))) == 3
    assert (
        len(_json(music("tracks", "print-all", "tracktitle:'^Track 1$' and not releasetitle:'I Love Blackpink'"))) == 2
    )
    assert len(_json(music("tracks", "print-all", "not ('tracktitle:^Track 1$' and releaseartist:BLACKPINK)"))) == 5
    assert len(_json(music("tracks", "print-all", "not ('tracktitle:^Track 1$' or releaseartist:BLACKPINK)"))) == 2
    assert len(_json(music("tracks", "print-all", "not not 'tracktitle:^Track 1$'"))) == 3
    assert "Unclosed parenthesis" in music("tracks", "print-all", "(tracktitle:Track", exit_code=1).stdout

    # Tracks can be addressed by both UUID and source path.
    track = tracks[0]
    tid, tpath = track["id"], track["source_path"]
    assert _json(music("tracks", "print", tid)) == _json(music("tracks", "print", tpath))

    music("tracks", "run-rule", "--yes", tpath, "tracktitle/replace:Whistle")
    assert _json(music("tracks", "print", tid))["tracktitle"] == "Whistle"


def test_collages(music: Music) -> None:
    release = _release(music, "I Love Blackpink")

    music("collages", "create", "Rose Gold")
    music("collages", "add-release", "Rose Gold", release["source_path"])
    collage = _json(music("collages", "print", "Rose Gold"))
    assert [r["id"] for r in collage["releases"]] == [release["id"]]

    music("collages", "rename", "Rose Gold", "Black Pink")
    assert [c["name"] for c in _json(music("collages", "print-all"))] == ["Black Pink"]

    music("collages", "remove-release", "Black Pink", release["id"])
    assert _json(music("collages", "print", "Black Pink"))["releases"] == []

    music("collages", "delete", "Black Pink")
    assert _json(music("collages", "print-all")) == []


def test_playlists(music: Music, isolated_dir: Path) -> None:
    track = _json(music("tracks", "print-all"))[0]

    music("playlists", "create", "Lala Lisa")
    music("playlists", "add-track", "Lala Lisa", track["source_path"])
    playlist = _json(music("playlists", "print", "Lala Lisa"))
    assert [t["id"] for t in playlist["tracks"]] == [track["id"]]

    cover = isolated_dir / "art.jpg"
    cover.touch()
    music("playlists", "set-cover", "Lala Lisa", str(cover))
    assert _json(music("playlists", "print", "Lala Lisa"))["cover_image_path"] is not None
    music("playlists", "delete-cover", "Lala Lisa")
    assert _json(music("playlists", "print", "Lala Lisa"))["cover_image_path"] is None

    music("playlists", "rename", "Lala Lisa", "Turtle Rabbit")
    assert [p["name"] for p in _json(music("playlists", "print-all"))] == ["Turtle Rabbit"]

    music("playlists", "remove-track", "Turtle Rabbit", track["id"])
    assert _json(music("playlists", "print", "Turtle Rabbit"))["tracks"] == []

    music("playlists", "delete", "Turtle Rabbit")
    assert _json(music("playlists", "print-all")) == []


@pytest.mark.parametrize("entity", ["artist", "genre", "label", "descriptor"])
def test_print_tag_entities(music: Music, entity: str) -> None:
    release = _release(music, "I Love Blackpink")
    music("releases", "run-rule", "--yes", release["id"], "label/add:YG", "descriptor/add:Loud")

    names = [x["name"] for x in _json(music(f"{entity}s", "print-all"))]
    assert names
    printed = _json(music(f"{entity}s", "print", names[0]))
    assert printed["name"] == names[0]
    assert printed["roles"]["main"] if entity == "artist" else printed["releases"]


def test_rules(music: Music, config_path: Path) -> None:
    music("rules", "run", "--dry-run", "releasetitle:Blackpink", "genre/add:Dry Run")
    assert "Dry Run" not in _release(music, "I Love Blackpink")["genres"]

    music("rules", "run", "--yes", "releasetitle:Blackpink", "genre/add:K-Pop Girl Group")
    assert "K-Pop Girl Group" in _release(music, "I Love Blackpink")["genres"]

    # The matcher and the ignore matchers can be boolean expressions.
    music(
        "rules",
        "run",
        "--yes",
        "not (releasetitle:Blackpink or releasetitle:'I Love Carly')",
        "genre/add:Not Blackpink",
        "--ignore",
        "'tracktitle:^Track 2$' and not tracknumber:^2$",
    )
    assert [
        t
        for t in ["I Love Blackpink", "I Love NewJeans", "I Love Carly"]
        if "Not Blackpink" in _release(music, t)["genres"]
    ] == ["I Love NewJeans"]
    music(
        "rules", "run", "--yes", "not not releasetitle:Carly and not genre:^K-Pop$", "tracktitle/replace:Call Me Maybe"
    )
    assert sorted(
        (t["releasetitle"], t["tracktitle"])
        for t in _json(music("tracks", "print-all", "tracktitle:Call or not genre:Pop"))
    ) == [("I Love Carly", "Call Me Maybe"), ("I Love Carly", "Call Me Maybe")]
    res = music("rules", "run", "--yes", "releasetitle:Carly and", "genre/add:Broken", exit_code=1)
    assert "Expected a matcher, found end of string" in res.stdout
    assert "Broken" not in _release(music, "I Love Carly")["genres"]

    # Without --yes, the rule waits for confirmation. Decline it.
    res = music("rules", "run", "releasetitle:Blackpink", "genre/add:Declined", stdin="n\n")
    assert "Write changes to 2 tracks? [Y/n]" in res.stdout
    assert "Declined" not in _release(music, "I Love Blackpink")["genres"]

    # Stored rules are read from the configuration file.
    with config_path.open("a") as fp:
        fp.write('\n[[stored_metadata_rules]]\nmatcher = "releasetitle:NewJeans"\nactions = ["genre/add:Stored"]\n')
    music("rules", "run-stored", "--yes")
    assert "Stored" in _release(music, "I Love NewJeans")["genres"]
    assert "Stored" not in _release(music, "I Love Blackpink")["genres"]

    # A stored rule can spread a boolean expression with quoted patterns over multiple lines.
    with config_path.open("a") as fp:
        fp.write(
            '''
[[stored_metadata_rules]]
matcher = """
not (
    releasetitle:'I Love NewJeans'
    or "releasetitle:^I Love Carly$"
)
and not tracktitle:"^Track 2$"
"""
actions = ["tracktitle/replace:Stored Multiline"]
'''
        )
    music("rules", "run-stored", "--yes")
    stored = _json(music("tracks", "print-all", "'tracktitle:^Stored Multiline$'"))
    assert [(t["releasetitle"], t["tracknumber"]) for t in stored] == [("I Love Blackpink", "1")]


def test_cache_update_picks_up_source_changes(music: Music, isolated_dir: Path) -> None:
    source_dir = isolated_dir / "source"
    shutil.copytree(TEST_COLLAGE_1, source_dir / "!collages", dirs_exist_ok=True)
    shutil.copytree(TEST_PLAYLIST_1, source_dir / "!playlists", dirs_exist_ok=True)
    shutil.copytree(TESTDATA / "Tagger", source_dir / "Tagger")
    assert len(_json(music("releases", "print-all"))) == 3

    music("cache", "update")
    assert len(_json(music("releases", "print-all"))) == 4
    assert [c["name"] for c in _json(music("collages", "print-all"))] == ["Rose Gold"]
    assert [p["name"] for p in _json(music("playlists", "print-all"))] == ["Lala Lisa"]

    music("cache", "update", "--force")
    assert len(_json(music("releases", "print-all"))) == 4


def test_config_preview_templates(music: Music) -> None:
    res = music("config", "preview-templates")
    assert "Source Directory - Release" in res.stdout


def test_fs_mount_unmount(config_path: Path, isolated_dir: Path) -> None:
    from music_vfs.virtualfs_test import _macfuse_available

    if sys.platform == "darwin" and not _macfuse_available():
        pytest.skip("macFUSE kernel extension is not loaded; cannot mount a FUSE filesystem")

    mount_dir = isolated_dir / "mount"
    cmd = [*music_command(), "--config", str(config_path)]
    # The mount command daemonizes, so the foreground process returns immediately.
    subprocess.run([*cmd, "fs", "mount"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        # Mounting triggers a cache update in the background; wait for the releases to show up.
        start = time.time()
        while not (release_dirs := sorted((mount_dir / "1. Releases").glob("*I Love NewJeans*"))):
            assert time.time() - start < 10, "timed out waiting for vfs to mount and cache to update"
            time.sleep(0.05)
        # Releases can be addressed by their path in the virtual filesystem.
        res = subprocess.run([*cmd, "releases", "print", str(release_dirs[0])], capture_output=True, text=True)
        assert res.returncode == 0, res.stdout
        assert json.loads(res.stdout)["releasetitle"] == "I Love NewJeans"
    finally:
        subprocess.run([*cmd, "fs", "unmount"], check=True)
    start = time.time()
    while list(mount_dir.iterdir()):
        assert time.time() - start < 10, "timed out waiting for vfs to unmount"
        time.sleep(0.05)


def test_fs_mount_operations(music: Music, config_path: Path, isolated_dir: Path) -> None:
    from music_vfs.virtualfs_test import _macfuse_available

    if sys.platform == "darwin" and not _macfuse_available():
        pytest.skip("macFUSE kernel extension is not loaded; cannot mount a FUSE filesystem")

    mount_dir = isolated_dir / "mount"
    source_dir = isolated_dir / "source"
    config_path.write_text(
        config_path.read_text()
        + """
vfs.artists_pinned = ["BLACKPINK"]
vfs.pinned_prefix = "+ "
"""
    )
    music("fs", "mount", capture_output=False)
    try:
        for _ in retry_for_sec(10):
            if release_dirs := sorted((mount_dir / "1. Releases").glob("*I Love NewJeans*")):
                break
        else:
            raise AssertionError("timed out waiting for vfs to mount and cache to update")
        release_dir = release_dirs[0]

        # The mount belongs to the user that mounted it, who can read the files of the library in it.
        assert mount_dir.stat().st_uid == os.getuid()
        track = sorted(release_dir.glob("*.m4a"))[0]
        source_track = Path(_json(music("tracks", "print", str(track)))["source_path"])
        assert track.read_bytes() == source_track.read_bytes()

        # Pinned artists are listed under the configured prefix.
        assert (mount_dir / "2. Artists" / "+ BLACKPINK").is_dir()
        assert not (mount_dir / "2. Artists" / "BLACKPINK").exists()

        # Create a collage with a decomposed name, as Finder does. The collage has the composed name,
        # and both names find it.
        nfc, nfd = unicodedata.normalize("NFC", "Olé"), unicodedata.normalize("NFD", "Olé")
        assert nfc != nfd
        (mount_dir / "7. Collages" / nfd).mkdir()
        assert (source_dir / "!collages" / f"{nfc}.toml").is_file()
        assert (mount_dir / "7. Collages" / nfd).is_dir()
        assert (mount_dir / "7. Collages" / nfc).is_dir()
        # Add the release to the collage, rename the collage, and remove the release from it.
        subprocess.run(["cp", "-rp", str(release_dir), str(mount_dir / "7. Collages" / nfd / "anything")], check=True)
        assert [r["releasetitle"] for r in _json(music("collages", "print", nfc))["releases"]] == ["I Love NewJeans"]
        (mount_dir / "7. Collages" / nfd).rename(mount_dir / "7. Collages" / "Hype")
        assert not (source_dir / "!collages" / f"{nfc}.toml").exists()
        (collage_release_dir,) = (mount_dir / "7. Collages" / "Hype").glob("1. *I Love NewJeans*")
        collage_release_dir.rmdir()
        assert _json(music("collages", "print", "Hype"))["releases"] == []
        (mount_dir / "7. Collages" / "Hype").rmdir()
        assert not (source_dir / "!collages" / "Hype.toml").exists()

        # Write new tags to a track through the mount. They are applied once the file is closed.
        edited = isolated_dir / "edited.m4a"
        shutil.copyfile(source_track, edited)
        tags = AudioTags.from_file(edited)
        tags.tracktitle = "Through The Mount"
        tags.flush(Config.parse(config_path), validate=False)
        with track.open("wb") as fp:
            fp.write(edited.read_bytes())
        assert AudioTags.from_file(source_track).tracktitle == "Through The Mount"
        for _ in retry_for_sec(10):
            if sorted(release_dir.glob("*Through The Mount.m4a")):
                break
        else:
            raise AssertionError("timed out waiting for the vfs to show the written tags")

        # Delete the release.
        release = _json(music("releases", "print", str(source_track.parent)))
        release_dir.rmdir()
        assert not source_track.parent.exists()
        assert release["id"] not in [r["id"] for r in _json(music("releases", "print-all"))]
    finally:
        music("fs", "unmount")
    for _ in retry_for_sec(10):
        if not list(mount_dir.iterdir()):
            break
    else:
        raise AssertionError("timed out waiting for vfs to unmount")


def test_fs_reload(config_path: Path, isolated_dir: Path) -> None:
    from music_vfs.virtualfs_test import _macfuse_available

    if sys.platform == "darwin" and not _macfuse_available():
        pytest.skip("macFUSE kernel extension is not loaded; cannot mount a FUSE filesystem")

    mount_dir = isolated_dir / "mount"
    cmd = [*music_command(), "--config", str(config_path)]
    base_config = config_path.read_text()
    # Without a mounted virtual filesystem, there is nothing to reload.
    assert subprocess.run([*cmd, "fs", "reload"], capture_output=True).returncode == 1

    subprocess.run([*cmd, "fs", "mount"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in retry_for_sec(10):
            if tracks := sorted((mount_dir / "1. Releases").glob("*I Love NewJeans*/*.m4a")):
                break
        else:
            raise AssertionError("timed out waiting for vfs to mount and cache to update")
        assert (mount_dir / "2. Artists" / "BLACKPINK").is_dir()

        # Hold a track open across the reloads.
        with tracks[0].open("rb") as fp:
            head = fp.read(64)

            # A broken configuration fails in the command, and the mount keeps its configuration.
            config_path.write_text(base_config + "vfs.views = 3")
            res = subprocess.run([*cmd, "fs", "reload"], capture_output=True, text=True)
            assert res.returncode == 1
            assert "InvalidConfigValueError" in res.stdout
            assert (mount_dir / "1. Releases").is_dir()

            # So does a configuration that the mount cannot serve. These two also invalidate the
            # cache, which the mount restores as it keeps its configuration.
            for broken, error in [
                ('cover_art_stems = ["art"]\npath_templates.default.release = "{{ title"\n', "Invalid path template"),
                ('music_source_dir = "/nonexistent"\n#', "not a directory"),
            ]:
                config_path.write_text(broken + base_config)
                res = subprocess.run([*cmd, "fs", "reload"], capture_output=True, text=True)
                assert res.returncode == 1
                assert error in res.stdout
                for _ in retry_for_sec(10):
                    if len(list((mount_dir / "1. Releases").glob("*I Love*"))) == 3:
                        break
                else:
                    raise AssertionError("timed out waiting for the vfs to restore the cache")

            # Replace the default views with two custom ones and hide an artist.
            config_path.write_text(
                base_config
                + """
vfs.artists_blacklist = ["BLACKPINK"]

[[vfs.views]]
name = "Albums"
entity = "release"
path_templates.release = "{{ releasetitle }}"

[[vfs.views]]
name = "People"
entity = "artist"
"""
            )
            subprocess.run([*cmd, "fs", "reload"], check=True)
            for _ in retry_for_sec(10):
                if sorted(p.name for p in mount_dir.iterdir()) == ["Albums", "People"]:
                    break
            else:
                raise AssertionError("timed out waiting for vfs to reload its configuration")
            # The paths of the old configuration go away, including the ones the kernel had cached.
            # The kernel drops its cached entries asynchronously, shortly after the swap. Without
            # the invalidation they would linger for the entry timeout, which is longer than we wait.
            stale = [mount_dir / "1. Releases", tracks[0], mount_dir / "2. Artists" / "BLACKPINK"]
            for _ in retry_for_sec(10):
                if not any(p.exists() for p in stale):
                    break
            else:
                raise AssertionError(
                    f"timed out waiting for old paths to disappear: {[p for p in stale if p.exists()]}"
                )
            # And the new configuration is served.
            assert sorted(p.name for p in (mount_dir / "Albums").iterdir()) == [
                "!All Tracks",
                "I Love Blackpink",
                "I Love Carly",
                "I Love NewJeans",
            ]
            assert sorted(p.name for p in (mount_dir / "People").iterdir()) == ["Carly Rae Jepsen", "NewJeans"]
            # The file opened before the reload is still readable.
            fp.seek(0)
            assert fp.read(64) == head
            assert len(fp.read()) > 0

        # A second reload works too: back to the default views.
        config_path.write_text(base_config)
        subprocess.run([*cmd, "fs", "reload"], check=True)
        for _ in retry_for_sec(10):
            if tracks[0].exists() and not (mount_dir / "Albums").exists():
                break
        else:
            raise AssertionError("timed out waiting for vfs to reload its configuration")
    finally:
        config_path.write_text(base_config)
        subprocess.run([*cmd, "fs", "unmount"], check=True)
    for _ in retry_for_sec(10):
        if not list(mount_dir.iterdir()):
            break
    else:
        raise AssertionError("timed out waiting for vfs to unmount")
    # The unmounted process is no longer signalled.
    assert subprocess.run([*cmd, "fs", "reload"], capture_output=True).returncode == 1


def _many_tracks_release(isolated_dir: Path, music: Music, num_tracks: int) -> dict[str, Any]:
    """Add a release with many tracks to the library, for changes above the confirmation threshold."""
    release_dir = isolated_dir / "source" / "Many Tracks"
    release_dir.mkdir()
    for i in range(num_tracks):
        shutil.copyfile(TESTDATA / "Tagger" / "track2.m4a", release_dir / f"{i:02}.m4a")
    music("cache", "update")
    releases: list[dict[str, Any]] = [
        r for r in _json(music("releases", "print-all")) if r["source_path"] == str(release_dir)
    ]
    [release] = releases
    assert len(release["tracks"]) == num_tracks
    return release


def test_confirmation_prompts(music: Music, isolated_dir: Path) -> None:
    rid = _release(music, "I Love Blackpink")["id"]

    # An answer that is neither yes nor no is asked for again.
    res = music("releases", "run-rule", rid, "genre/add:Asked Twice", stdin="maybe\n1\nyes\n")
    assert res.stdout.count("Error: invalid input") == 2
    assert "Asked Twice" in _release(music, "I Love Blackpink")["genres"]
    # An empty answer is a yes.
    music("releases", "run-rule", rid, "genre/add:Default", stdin="\n")
    assert "Default" in _release(music, "I Love Blackpink")["genres"]
    # The end of the input aborts.
    res = music("releases", "run-rule", rid, "genre/add:Aborted", exit_code=1)
    assert "Aborted!" in res.stderr
    assert "Aborted" not in _release(music, "I Love Blackpink")["genres"]
    # The preview shows the old and the new value of each changed tag.
    res = music("releases", "run-rule", "--dry-run", rid, "releasetitle/replace:Previewed", "label/add:YG")
    assert res.stdout.splitlines()[:3] == [
        "Test Release 1",
        "      releasetitle: I Love Blackpink -> Previewed",
        "      label: ['A Cool Label'] -> ['A Cool Label', 'YG']",
    ]

    # Above 25 tracks, the number of tracks must be typed out.
    many = _many_tracks_release(isolated_dir, music, 26)
    prompt = "Write changes to 26 tracks? Enter 26 to confirm (or 'no' to abort):"
    res = music("releases", "run-rule", many["id"], "releasetitle/replace:Declined", stdin="yes\n\nno\n")
    assert res.stdout.count(prompt) == 3
    assert _json(music("releases", "print", many["id"]))["releasetitle"] != "Declined"
    res = music("releases", "run-rule", many["id"], "releasetitle/replace:Confirmed", stdin="25\n26\n")
    assert res.stdout.count(prompt) == 2
    assert _json(music("releases", "print", many["id"]))["releasetitle"] == "Confirmed"
    res = music("releases", "run-rule", many["id"], "releasetitle/replace:Aborted", stdin="27\n", exit_code=1)
    assert "Aborted!" in res.stderr


def _editor(isolated_dir: Path, name: str, script: str) -> dict[str, str]:
    """An environment whose $EDITOR is a shell script. The script is passed the file to edit."""
    path = isolated_dir / name
    path.write_text(f"#!/bin/sh\n{script}\n")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    # $VISUAL is preferred to $EDITOR, so drop the one of the person that runs the tests.
    return {"EDITOR": str(path), "VISUAL": ""}


def test_edit_in_editor(music: Music, isolated_dir: Path) -> None:
    release = _release(music, "I Love Blackpink")
    rid = release["id"]
    carly = _release(music, "I Love Carly")
    source_dir = isolated_dir / "source"

    # The editor is passed a TOML file, and what it saves is applied.
    sed_title = _editor(
        isolated_dir, "sed-title", """case "$1" in *.toml) sed -i.bak 's/I Love Blackpink/Edited/' "$1";; esac"""
    )
    music("releases", "edit", rid, env=sed_title)
    assert _json(music("releases", "print", rid))["releasetitle"] == "Edited"
    # An editor that saves nothing, or the same text, is not an edit.
    res = music("releases", "edit", rid, env=_editor(isolated_dir, "noop", "true"))
    assert "no metadata change detected" in res.stderr
    res = music("releases", "edit", rid, env=_editor(isolated_dir, "touch", 'touch "$1"'))
    assert "no metadata change detected" in res.stderr
    # An editor that fails is an error, and nothing is applied.
    res = music("releases", "edit", rid, env=_editor(isolated_dir, "fail", 'echo broken > "$1"; exit 3'), exit_code=1)
    assert "Editing failed" in res.stderr
    assert _json(music("releases", "print", rid))["releasetitle"] == "Edited"
    # The editor can be a command with arguments, and $VISUAL is preferred to $EDITOR.
    script = isolated_dir / "append"
    script.write_text('#!/bin/sh\nsed -i.bak "s/Edited/Edited $1/" "$2"\n')
    script.chmod(0o755)
    music("releases", "edit", rid, env={"VISUAL": f"{script} Twice", "EDITOR": "false"})
    assert _json(music("releases", "print", rid))["releasetitle"] == "Edited Twice"
    # An edit that fails to apply is saved to a file that the edit can be resumed from.
    break_toml = _editor(isolated_dir, "break-toml", """echo 'lalala' >> "$1" """)
    res = music("releases", "edit", rid, env=break_toml, exit_code=1)
    assert "ReleaseEditFailedError" in res.stdout
    [resume_file] = (isolated_dir / "cache").glob("failed-release-edit.*.toml")
    fix_toml = _editor(isolated_dir, "fix-toml", """sed -i.bak -e '$d' -e 's/Edited Twice/Resumed/' "$1" """)
    music("releases", "edit", "--resume", str(resume_file), rid, env=fix_toml)
    assert _json(music("releases", "print", rid))["releasetitle"] == "Resumed"
    assert not resume_file.exists()

    # Collages and playlists are edited as one line per entry. Reverse the lines.
    reverse = _editor(isolated_dir, "reverse", """sed -n '1!G;h;$p' "$1" > "$1.tmp" && cat "$1.tmp" > "$1" """)
    music("collages", "create", "Rose Gold")
    music("collages", "add-release", "Rose Gold", rid)
    music("collages", "add-release", "Rose Gold", carly["source_path"])
    music("collages", "edit", "Rose Gold", env=reverse)
    assert [r["id"] for r in _json(music("collages", "print", "Rose Gold"))["releases"]] == [carly["id"], rid]
    res = music("collages", "edit", "Rose Gold", env=_editor(isolated_dir, "noop", "true"))
    assert "metadata file not submitted" in res.stderr
    # Deleting a line removes the entry.
    music("collages", "edit", "Rose Gold", env=_editor(isolated_dir, "first-line", """sed -i.bak '2,$d' "$1" """))
    assert [r["id"] for r in _json(music("collages", "print", "Rose Gold"))["releases"]] == [carly["id"]]

    tracks = [t["id"] for t in carly["tracks"]]
    music("playlists", "create", "Lala Lisa")
    for track in carly["tracks"]:
        music("playlists", "add-track", "Lala Lisa", track["source_path"])
    music("playlists", "edit", str(source_dir / "!playlists" / "Lala Lisa.toml"), env=reverse)
    assert [t["id"] for t in _json(music("playlists", "print", "Lala Lisa"))["tracks"]] == tracks[::-1]


def test_edit_print_and_apply(music: Music, isolated_dir: Path) -> None:
    release = _release(music, "I Love Blackpink")
    rid, rpath = release["id"], release["source_path"]
    carly = _release(music, "I Love Carly")

    # The printed text is the one that an editor would have been given.
    toml = music("releases", "edit", "--print", rpath).stdout
    assert tomllib.loads(toml)["title"] == "I Love Blackpink"
    # Apply from stdin, and from a file.
    music("releases", "edit", "--apply", "-", rid, stdin=toml.replace("I Love Blackpink", "From Stdin"))
    assert _json(music("releases", "print", rid))["releasetitle"] == "From Stdin"
    editfile = isolated_dir / "edit.toml"
    editfile.write_text(toml.replace("I Love Blackpink", "From File"))
    music("releases", "edit", "-a", str(editfile), rid)
    assert _json(music("releases", "print", rid))["releasetitle"] == "From File"
    # Applying the text that is already there is not an edit.
    assert "no metadata change detected" in music("releases", "edit", "-a", str(editfile), rid).stderr
    # The two options exclude each other, and a file that does not exist is a usage error.
    res = music("releases", "edit", "-p", "-a", str(editfile), rid, exit_code=1)
    assert "InvalidEditOptionsError: --print and --apply are mutually exclusive" in res.stdout
    music("releases", "edit", "-a", str(isolated_dir / "nonexistent.toml"), rid, exit_code=2)
    # Text that does not parse fails, and is saved to resume from.
    res = music("releases", "edit", "--apply", "-", rid, stdin="lalala", exit_code=1)
    assert "ReleaseEditFailedError" in res.stdout
    assert _json(music("releases", "print", rid))["releasetitle"] == "From File"

    music("collages", "create", "Rose Gold")
    music("collages", "add-release", "Rose Gold", rid)
    music("collages", "add-release", "Rose Gold", carly["source_path"])
    lines = music("collages", "edit", "--print", "Rose Gold").stdout.splitlines()
    assert len(lines) == 2
    music("collages", "edit", "--apply", "-", "Rose Gold", stdin="\n".join(lines[::-1]))
    assert [r["id"] for r in _json(music("collages", "print", "Rose Gold"))["releases"]] == [carly["id"], rid]
    assert music("collages", "edit", "--print", "Rose Gold").stdout.splitlines() == lines[::-1]
    # A file with the line endings of Windows applies.
    editfile.write_bytes("\r\n".join(lines).encode() + b"\r\n")
    music("collages", "edit", "--apply", str(editfile), "Rose Gold")
    assert [r["id"] for r in _json(music("collages", "print", "Rose Gold"))["releases"]] == [rid, carly["id"]]
    music("collages", "edit", "--apply", "-", "Rose Gold", stdin="\n".join(lines[::-1]))
    # A line that is not an entry of the collage is rejected.
    res = music("collages", "edit", "--apply", "-", "Rose Gold", stdin="lalala\n", exit_code=1)
    assert "DescriptionMismatchError" in res.stdout
    res = music("collages", "edit", "-p", "-a", "-", "Rose Gold", exit_code=1)
    assert "InvalidEditOptionsError" in res.stdout
    # Printing a collage that does not exist fails before anything is printed.
    res = music("collages", "edit", "--print", "lalala", exit_code=1)
    assert res.stdout.startswith("music.collages.CollageDoesNotExistError")

    tracks = [t["id"] for t in carly["tracks"]]
    music("playlists", "create", "Lala Lisa")
    for track in carly["tracks"]:
        music("playlists", "add-track", "Lala Lisa", track["source_path"])
    lines = music("playlists", "edit", "--print", "Lala Lisa").stdout.splitlines()
    assert len(lines) == 2
    editfile = isolated_dir / "edit.txt"
    editfile.write_text(lines[1] + "\n")
    music("playlists", "edit", "--apply", str(editfile), "Lala Lisa")
    assert [t["id"] for t in _json(music("playlists", "print", "Lala Lisa"))["tracks"]] == tracks[1:]


def test_argument_resolution(music: Music, isolated_dir: Path) -> None:
    source_dir = isolated_dir / "source"
    release = _release(music, "I Love Blackpink")
    rid = release["id"]
    track = release["tracks"][0]

    # A release is addressed by its ID, or by a path to its directory, which may be relative or a
    # symlink.
    link = isolated_dir / "link"
    link.symlink_to(source_dir / TEST_RELEASE_1.name)
    for arg in [rid, f"source/{TEST_RELEASE_1.name}/", f"./source/../source/{TEST_RELEASE_1.name}", str(link)]:
        assert _json(music("releases", "print", arg))["id"] == rid
    # Any spelling of a UUID is taken as an ID, and IDs are matched as they are written.
    for arg in [rid.upper(), rid.replace("-", ""), f"{{{rid}}}", f"urn:uuid:{rid}"]:
        res = music("releases", "print", arg, exit_code=1)
        assert res.stdout == f"music.releases.ReleaseDoesNotExistError: Release {arg} does not exist\n"
    # Anything else is rejected: a directory that is not a release, a file, and a name.
    for arg in [str(source_dir), track["source_path"], "I Love Blackpink", rid[:-1]]:
        res = music("releases", "print", arg, exit_code=1)
        assert res.stdout.startswith(f"music_cli.cli.InvalidReleaseArgError: {arg} is not a valid release argument.")
    # A well-formed ID that no release has is not found.
    missing = "00000000-0000-0000-0000-000000000000"
    res = music("releases", "print", missing, exit_code=1)
    assert res.stdout == f"music.releases.ReleaseDoesNotExistError: Release {missing} does not exist\n"
    # A copy of a release directory has the same ID. The cache ignores it, and so do we.
    copy = source_dir / "Zopy"
    shutil.copytree(source_dir / TEST_RELEASE_1.name, copy)
    music("cache", "update")
    res = music("releases", "print", str(copy), exit_code=1)
    assert res.stdout.startswith(f"music_cli.cli.DuplicateReleaseArgError: {copy} is a duplicate of the release at")
    assert _json(music("releases", "print", str(source_dir / TEST_RELEASE_1.name)))["id"] == rid
    shutil.rmtree(copy)

    # A track is addressed by its ID or by the path of its file.
    assert _json(music("tracks", "print", track["source_path"].replace(str(isolated_dir), ".")))["id"] == track["id"]
    for arg in [str(source_dir), str(isolated_dir / "config.toml"), "nonexistent.m4a", "Track 1"]:
        res = music("tracks", "print", arg, exit_code=1)
        assert res.stdout.startswith(f"music_cli.cli.InvalidTrackArgError: {arg} is not a valid track argument.")
    res = music("tracks", "print", missing, exit_code=1)
    assert res.stdout == f"music.tracks.TrackDoesNotExistError: Track {missing} does not exist\n"

    # A collage or playlist is addressed by its name or by the path of its file. A name with
    # characters outside of ASCII is found in either normalization form.
    music("collages", "create", "Rosé")
    music("collages", "add-release", "source/!collages/Rosé.toml", rid)
    for arg in ["Rosé", "Rose\u0301", str(source_dir / "!collages" / "Rosé.toml")]:
        collage = _json(music("collages", "print", arg))
        assert (collage["name"], [r["id"] for r in collage["releases"]]) == ("Rosé", [rid])
    # Other paths are taken as names.
    res = music("collages", "print", str(source_dir / TEST_RELEASE_1.name), exit_code=1)
    assert "CollageDoesNotExistError" in res.stdout
    music("playlists", "create", "Rosé")
    music("playlists", "add-track", str(source_dir / "!playlists" / "Rosé.toml"), track["source_path"])
    assert [t["id"] for t in _json(music("playlists", "print", "Rose\u0301"))["tracks"]] == [track["id"]]
    res = music("playlists", "print", str(source_dir / "!collages" / "Rosé.toml"), exit_code=1)
    assert "PlaylistDoesNotExistError" in res.stdout


@pytest.mark.parametrize(
    "args",
    [
        [],
        ["lalala"],
        ["--lalala", "version"],
        ["version", "extra"],
        ["releases"],
        ["releases", "lalala"],
        ["releases", "print"],
        ["releases", "print", "a", "b"],
        ["releases", "print", "--lalala", "a"],
        ["releases", "set-rating", "a", "five"],
        ["releases", "set-cover", "a"],
        ["releases", "edit", "a", "--resume"],
        ["collages", "rename", "a"],
        ["playlists", "add-track", "a"],
        ["rules", "run"],
        ["rules", "run", "m", "a", "--ignore"],
        ["config", "generate-completion", "powershell"],
        ["cache", "update", "--foreground"],
    ],
)
def test_usage_errors(music: Music, args: list[str]) -> None:
    """A command line that does not parse exits with status code 2, and says why on standard error."""
    res = music(*args, exit_code=2)
    assert res.stdout == ""
    assert res.stderr
    assert "Traceback" not in res.stderr


def test_help(music: Music) -> None:
    for args in [["--help"], ["releases", "--help"], ["rules", "run", "--help"], ["reflush", "--help"]]:
        res = music(*args)
        assert "Usage:" in res.stdout
        assert res.stderr == ""
    assert "Run an ad hoc rule" in music("rules", "--help").stdout
    out = music("reflush", "--help").stdout
    for option in ["--rename", "--no-rename", "--extract-covers", "--no-extract-covers"]:
        assert option in out


def test_unexpected_error(music: Music, isolated_dir: Path) -> None:
    """An error that is not one of the expected errors exits with status code 1, on standard error."""
    res = music("releases", "create-single", str(isolated_dir / "nonexistent.m4a"), exit_code=1)
    assert res.stdout == ""
    assert "nonexistent.m4a" in res.stderr


def test_logging(music: Music) -> None:
    release = _release(music, "I Love Blackpink")
    # Logs are written to standard error, so that they do not mix with the output. Debug logs are
    # only written if asked for.
    res = music("rules", "run", "--yes", "releasetitle:lalala", "genre/add:x")
    assert res.stdout == ""
    [line] = res.stderr.splitlines()
    assert re.fullmatch(r"\[\d\d:\d\d:\d\d\] INFO: No matching tracks found", line)
    res = music("rules", "run", "releasetitle:lalala")
    assert res.stderr.endswith("INFO: No-Op: No actions passed\n")
    res = music("--verbose", "releases", "print", release["id"])
    assert _json(res)["id"] == release["id"]
    assert f"DEBUG: Treating release argument {release['id']} as UUID" in res.stderr
    assert "DEBUG" not in music("releases", "print", release["id"]).stderr


@pytest.mark.skipif(
    IMPLEMENTATION == "python", reason="the Python CLI generates completions by running an installed `music`"
)
@pytest.mark.parametrize("shell", ["bash", "zsh", "fish"])
def test_completion(music: Music, shell: str) -> None:
    script = music("config", "generate-completion", shell).stdout
    assert "music" in script
    # The script is what the program prints when it is asked for it through the environment, which is
    # what shells are set up to do. That does not read the configuration file.
    res = subprocess.run(
        [*music_command(), "--config", "/nonexistent.toml"],
        env={**os.environ, "_MUSIC_COMPLETE": f"{shell}_source"},
        capture_output=True,
        text=True,
    )
    assert (res.returncode, res.stdout) == (0, script)
    # The script is one that the shell can read.
    if shell == "bash":
        res = subprocess.run(["bash", "-n"], input=script, capture_output=True, text=True)
        assert (res.returncode, res.stderr) == (0, "")


def test_cache_watch_unwatch(music: Music, isolated_dir: Path) -> None:
    pid_path = isolated_dir / "cache" / "watchdog.pid"
    # Without a watchdog, there is nothing to stop.
    music("cache", "unwatch", exit_code=1)

    # The watch command daemonizes, so the foreground process returns immediately.
    music("cache", "watch", capture_output=False)
    try:
        pid = int(pid_path.read_text())
        os.kill(pid, 0)
        # A second watchdog is refused.
        res = music("cache", "watch", exit_code=1)
        assert "DaemonAlreadyRunningError" in res.stdout
        # The watchdog picks up a new release.
        shutil.copytree(TESTDATA / "Tagger", isolated_dir / "source" / "Tagger")
        for _ in retry_for_sec(10):
            if len(_json(music("releases", "print-all"))) == 4:
                break
        else:
            raise AssertionError("timed out waiting for the watchdog to update the cache")
    finally:
        music("cache", "unwatch")
    assert not pid_path.exists()
    for _ in retry_for_sec(10):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            break
    else:
        raise AssertionError("timed out waiting for the watchdog to stop")
    music("cache", "unwatch", exit_code=1)
