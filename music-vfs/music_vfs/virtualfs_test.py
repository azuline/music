import dataclasses
import errno
import glob
import os
import shutil
import sqlite3
import subprocess
import sys
import time
import unicodedata
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from multiprocessing import Process
from pathlib import Path

import llfuse
import pytest
from music import (
    Artist,
    ArtistMapping,
    AudioTags,
    Config,
    Matcher,
    PathTemplate,
    VirtualViewConfig,
    VirtualViewEntity,
    add_release_to_collage,
    list_collages,
    list_playlists,
    update_cache,
)

from conftest import retry_for_sec
from music_vfs.virtualfs import ALL_TRACKS, VirtualFS, mount_virtualfs, unmount_virtualfs

R1_VNAME = "Techno Man & Bass Man - 2023. Release 1 [FAVORITE]"
R2_VNAME = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 [NEW]"
R3_VNAME = "Unknown Artists - 2021. Release 3"
R4_VNAME = "Unknown Artists - 2021. Release 4"


def _macfuse_available() -> bool:
    # macFUSE exposes /dev/macfuse* (older osxfuse: /dev/osxfuse*) devices once its kernel extension
    # is loaded. Loading a kext on Apple Silicon requires interactive approval and a reboot, which
    # is impossible on hosted CI runners, so the mount can never succeed there.
    return bool(glob.glob("/dev/macfuse*") or glob.glob("/dev/osxfuse*"))


@contextmanager
def start_virtual_fs(c: Config) -> Iterator[None]:
    if sys.platform == "darwin" and not _macfuse_available():
        pytest.skip("macFUSE kernel extension is not loaded; cannot mount a FUSE filesystem")
    p = Process(target=mount_virtualfs, args=[c, True])
    try:
        p.start()
        # Takes >2 seconds to mount with MacFUSE, ~100ms on Linux.
        start = time.time()
        while not list(c.vfs.mount_dir.iterdir()):
            diff = time.time() - start
            assert diff < 10, "timed out waiting for vfs to mount"
            time.sleep(0.05)
        yield
        unmount_virtualfs(c)
        p.join(timeout=1)
    finally:
        if p.exitcode is None:  # pragma: no cover
            p.terminate()


def wait_for_release(applied: Callable[[], bool]) -> None:
    # The VFS applies a write when it handles the FUSE release of the written file. The kernel sends
    # that release asynchronously: close() returns to the writer before the VFS has handled it. So
    # poll for the effects of a write instead of reading them back right after the close.
    for _ in retry_for_sec(10):
        if applied():
            return
    raise AssertionError("timed out waiting for the vfs to apply a write")


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_reads(config: Config) -> None:
    def can_read(p: Path) -> bool:
        with p.open("rb") as fp:
            return fp.read(256) != b"\x00" * 256

    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        # fmt: off
        assert not (root / "lalala").exists()

        assert (root / "1. Releases").is_dir()
        assert (root / "1. Releases" / R1_VNAME).is_dir()
        assert not (root / "1. Releases" / "lalala").exists()
        assert (root / "1. Releases" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "1. Releases" / R1_VNAME / "lala.m4a").exists()
        assert can_read(root / "1. Releases" / R1_VNAME / "01. Track 1.m4a")

        assert (root / "1. Releases" / R2_VNAME / "cover.jpg").is_file()
        assert can_read(root / "1. Releases" / R2_VNAME / "cover.jpg")
        assert not (root / "1. Releases" / R1_VNAME / "cover.jpg").exists()
        assert not (root / "1. Releases" / R2_VNAME / "cover.png").exists()

        assert (root / "1. Releases" / R2_VNAME / ".rose.r2.toml").is_file()
        assert can_read(root / "1. Releases" / R2_VNAME / ".rose.r2.toml")

        assert (root / "1. Releases - Favorites").is_dir()
        assert (root / "1. Releases - Favorites" / R1_VNAME).is_dir()
        assert not (root / "1. Releases - Favorites" / R2_VNAME).exists()
        assert not (root / "1. Releases - Favorites" / R3_VNAME).exists()
        assert (root / "1. Releases - Favorites" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "1. Releases - Favorites" / R1_VNAME / "lalala").exists()

        assert (root / "1. Releases - New").is_dir()
        assert (root / "1. Releases - New" / R2_VNAME).is_dir()
        assert not (root / "1. Releases - New" / R3_VNAME).exists()
        assert (root / "1. Releases - New" / R2_VNAME / "01. Track 1 (feat. Conductor Woman).m4a").is_file()
        assert not (root / "1. Releases - New" / R2_VNAME / "lalala").exists()

        assert (root / "1. Releases - Added On").is_dir()
        assert (root / "1. Releases - Added On" / f"[0000-01-01] {R2_VNAME}").exists()
        assert not (root / "1. Releases - Added On" / R2_VNAME).exists()
        assert (root / "1. Releases - Added On" / f"[0000-01-01] {R2_VNAME}" / "01. Track 1 (feat. Conductor Woman).m4a").is_file()
        assert not (root / "1. Releases - Added On" / R2_VNAME / "lalala").exists()

        assert (root / "1. Releases - Released On").is_dir()
        assert (root / "1. Releases - Released On" / f"[2019] {R2_VNAME}").exists()
        assert not (root / "1. Releases - Released On" / R2_VNAME).exists()
        assert (root / "1. Releases - Released On" / f"[2019] {R2_VNAME}" / "01. Track 1 (feat. Conductor Woman).m4a").is_file()
        assert not (root / "1. Releases - Released On" / R2_VNAME / "lalala").exists()

        assert (root / "2. Artists").is_dir()
        assert (root / "2. Artists" / "Bass Man").is_dir()
        assert not (root / "2. Artists" / "lalala").exists()
        assert (root / "2. Artists" / "Bass Man" / R1_VNAME).is_dir()
        assert not (root / "2. Artists" / "Bass Man" / "lalala").exists()
        assert (root / "2. Artists" / "Bass Man" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "2. Artists" / "Bass Man" / R1_VNAME / "lalala.m4a").exists()
        assert can_read(root / "2. Artists" / "Bass Man" / R1_VNAME / "01. Track 1.m4a")

        assert (root / "3. Genres").is_dir()
        assert (root / "3. Genres" / "Techno").is_dir()
        assert not (root / "3. Genres" / "lalala").exists()
        assert (root / "3. Genres" / "Techno" / R1_VNAME).is_dir()
        assert not (root / "3. Genres" / "Techno" / "lalala").exists()
        assert (root / "3. Genres" / "Techno" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "3. Genres" / "Techno" / R1_VNAME / "lalala.m4a").exists()
        assert can_read(root / "3. Genres" / "Techno" / R1_VNAME / "01. Track 1.m4a")

        assert (root / "4. Descriptors").is_dir()
        assert (root / "4. Descriptors" / "Warm").is_dir()
        assert not (root / "4. Descriptors" / "lalala").exists()
        assert (root / "4. Descriptors" / "Warm" / R1_VNAME).is_dir()
        assert not (root / "4. Descriptors" / "Warm" / "lalala").exists()
        assert (root / "4. Descriptors" / "Warm" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "4. Descriptors" / "Warm" / R1_VNAME / "lalala.m4a").exists()
        assert can_read(root / "4. Descriptors" / "Warm" / R1_VNAME / "01. Track 1.m4a")

        assert (root / "5. Labels").is_dir()
        assert (root / "5. Labels" / "Silk Music").is_dir()
        assert not (root / "5. Labels" / "lalala").exists()
        assert (root / "5. Labels" / "Silk Music" / R1_VNAME).is_dir()
        assert not (root / "5. Labels" / "Silk Music" / "lalala").exists()
        assert (root / "5. Labels" / "Silk Music" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "5. Labels" / "Silk Music" / R1_VNAME / "lalala").exists()
        assert can_read(root / "5. Labels" / "Silk Music" / R1_VNAME / "01. Track 1.m4a")

        assert (root / "6. Loose Tracks").is_dir()
        assert (root / "6. Loose Tracks" / f"{R4_VNAME}").exists()
        for vname in [R1_VNAME, R2_VNAME, R3_VNAME]:
            assert not (root / "6. Loose Tracks" / vname).exists()
        assert (root / "6. Loose Tracks" / f"{R4_VNAME}" / "01. Track 1.m4a").is_file()
        assert not (root / "6. Loose Tracks" / R4_VNAME / "lalala").exists()

        assert (root / "7. Collages").is_dir()
        assert (root / "7. Collages" / "Rose Gold").is_dir()
        assert (root / "7. Collages" / "Ruby Red").is_dir()
        assert not (root / "7. Collages" / "lalala").exists()
        assert (root / "7. Collages" / "Rose Gold" / f"1. {R1_VNAME}").is_dir()
        assert not (root / "7. Collages" / "Rose Gold" / "lalala").exists()
        assert (root / "7. Collages" / "Rose Gold" / f"1. {R1_VNAME}" / "01. Track 1.m4a").is_file()
        assert not (root / "7. Collages" / "Rose Gold" / f"1. {R1_VNAME}" / "lalala").exists()
        assert can_read(root / "7. Collages" / "Rose Gold" / f"1. {R1_VNAME}" / "01. Track 1.m4a")

        assert (root / "8. Playlists").is_dir()
        assert (root / "8. Playlists" / "Lala Lisa").is_dir()
        assert (root / "8. Playlists" / "Turtle Rabbit").is_dir()
        assert not (root / "8. Playlists" / "lalala").exists()
        assert (root / "8. Playlists" / "Lala Lisa" / "1. Techno Man & Bass Man - Track 1.m4a").is_file()
        assert (root / "8. Playlists" / "Lala Lisa" / "cover.jpg").is_file()
        assert not (root / "8. Playlists" / "Turtle Rabbit" / "1. Techno Man & Bass Man - Track 1.m4a").is_file()
        assert not (root / "8. Playlists" / "Lala Lisa" / "lalala").exists()
        assert can_read(root / "8. Playlists" / "Lala Lisa" / "1. Techno Man & Bass Man - Track 1.m4a")
        assert can_read(root / "8. Playlists" / "Lala Lisa" / "cover.jpg")
        # fmt: on


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_reads_all_tracks(config: Config) -> None:
    def can_read(p: Path) -> bool:
        with p.open("rb") as fp:
            return fp.read(256) != b"\\x00" * 256

    r1_track = "Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a"
    r2_track = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 - Track 1.m4a"
    r4_track = "Unknown Artists - 2021. Release 4 - Track 1.m4a"

    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        # fmt: off

        assert (root / "1. Releases" / ALL_TRACKS).is_dir()
        assert (root / "1. Releases" / ALL_TRACKS / r1_track).is_file()
        assert (root / "1. Releases" / ALL_TRACKS / r4_track).is_file()
        assert can_read(root / "1. Releases" / ALL_TRACKS / r1_track)

        assert (root / "1. Releases - Favorites" / ALL_TRACKS).is_dir()
        assert (root / "1. Releases - Favorites" / ALL_TRACKS / r1_track).is_file()
        assert not (root / "1. Releases - Favorites" / ALL_TRACKS / r2_track).exists()
        assert can_read(root / "1. Releases - Favorites" / ALL_TRACKS / r1_track)

        assert (root / "1. Releases - New" / ALL_TRACKS).is_dir()
        assert (root / "1. Releases - New" / ALL_TRACKS / r2_track).is_file()
        assert can_read(root / "1. Releases - New" / ALL_TRACKS / r2_track)

        assert (root / "1. Releases - Released On" / ALL_TRACKS).is_dir()
        assert (root / "1. Releases - Released On" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "1. Releases - Released On" / ALL_TRACKS / r1_track)

        assert (root / "1. Releases - Added On" / ALL_TRACKS).is_dir()
        assert (root / "1. Releases - Added On" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "1. Releases - Added On" / ALL_TRACKS / r1_track)

        assert (root / "2. Artists" / "Bass Man" / ALL_TRACKS).is_dir()
        assert (root / "2. Artists" / "Bass Man" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "2. Artists" / "Bass Man" / ALL_TRACKS / r1_track)

        assert (root / "3. Genres" / "Techno" / ALL_TRACKS).is_dir()
        assert (root / "3. Genres" / "Techno" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "3. Genres" / "Techno" / ALL_TRACKS / r1_track)

        assert (root / "4. Descriptors" / "Warm" / ALL_TRACKS).is_dir()
        assert (root / "4. Descriptors" / "Warm" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "4. Descriptors" / "Warm" / ALL_TRACKS / r1_track)

        assert (root / "5. Labels" / "Silk Music" / ALL_TRACKS).is_dir()
        assert (root / "5. Labels" / "Silk Music" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "5. Labels" / "Silk Music" / ALL_TRACKS / r1_track)

        assert (root / "6. Loose Tracks" / ALL_TRACKS).is_dir()
        assert (root / "6. Loose Tracks" / ALL_TRACKS / r4_track).is_file()
        assert not (root / "6. Loose Tracks" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "6. Loose Tracks" / ALL_TRACKS / r4_track)

        assert (root / "7. Collages" / "Rose Gold" / ALL_TRACKS).is_dir()
        assert (root / "7. Collages" / "Rose Gold" / ALL_TRACKS / r1_track).is_file()
        assert can_read(root / "7. Collages" / "Rose Gold" / ALL_TRACKS / r1_track)
        # fmt: on


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_custom_views(config: Config) -> None:
    path_templates = config.path_templates

    def view(name: str, entity: VirtualViewEntity, matcher: str | None = None) -> VirtualViewConfig:
        templates = VirtualViewConfig.default_templates(entity, path_templates)
        return VirtualViewConfig(name, entity, Matcher.parse(matcher) if matcher else None, templates)

    def ls(*parts: str) -> set[str]:
        return {x.name for x in root.joinpath(*parts).iterdir()}

    config = dataclasses.replace(
        config,
        artist_aliases_map={"Violin Woman": ["Bass Man"]},
        artist_aliases_parents_map={"Bass Man": ["Violin Woman"]},
        vfs=dataclasses.replace(
            config.vfs,
            genres_blacklist=["Deep House"],
            hide_labels_with_only_new_releases=True,
            views=[
                # `/bin` is a symlink on most hosts, which must not affect the paths in the mount.
                view("bin", "release", "genre:^Techno$"),
                view("Second Tracks", "release", "'tracktitle:^Track 2$'"),
                view("Loose", "release", "releasetype:^loosetrack$"),
                view("Guest Tracks", "track", "trackartist[guest]:Conductor"),
                view("Guest Artists", "artist", "trackartist[guest]:Conductor"),
                view("Favorite Artists", "artist", "favorite:^true$"),
                view("Second Genres", "genre", "'tracktitle:^Track 2$'"),
                view("New Labels", "label", "new:^true$"),
                view("My Collages", "collage"),
                view("My Playlists", "playlist"),
                view("Rose Gold", "release", "'collage:^Rose Gold$'"),
                view("Ruby Red", "release", "'collage:^Ruby Red$'"),
                view("Red", "release", "collage,releasetitle:R"),
                view("Lala Lisa", "track", "'playlist:^Lala Lisa$'"),
                view("Techno Or Wet", "release", "genre:^Techno$ or descriptor:^Wet$"),
                view("Not Techno", "release", "not genre:^Techno$ and not (releasetitle:lalala or descriptor:^Wet$)"),
                view("Not Techno Tracks", "track", "not genre:^Techno$ and not 'tracktitle:^Track 2$'"),
                # Shells probe for files with this name, which we ignore inside of the views.
                view("HEAD", "playlist"),
            ],
        ),
    )
    r1_track1 = "Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a"
    r1_track2 = "Techno Man & Bass Man - 2023. Release 1 - Track 2.m4a"
    r2_track1 = "Violin Woman (feat. Conductor Woman) - 2021. Release 2 - Track 1.m4a"
    r4_track1 = "Unknown Artists - 2021. Release 4 - Track 1.m4a"
    r1_files = {"01. Track 1.m4a", "02. Track 2.m4a", ".rose.r1.toml"}

    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        # The configured views replace the default views.
        assert ls() == {v.name for v in config.vfs.views}
        assert not (root / "1. Releases").exists()
        assert ls("HEAD") == {"Lala Lisa", "Turtle Rabbit"}

        # Release views, with a release matcher and a track matcher. A release is shown in full if
        # one of its tracks matches, but `!All Tracks` contains only the matching tracks.
        assert ls("bin") == {ALL_TRACKS, R1_VNAME}
        assert ls("bin", ALL_TRACKS) == {r1_track1, r1_track2}
        assert ls("bin", R1_VNAME) == r1_files
        assert (root / "bin" / R1_VNAME / "01. Track 1.m4a").is_file()
        assert not (root / "bin" / R2_VNAME).exists()
        assert ls("Second Tracks") == {ALL_TRACKS, R1_VNAME}
        assert ls("Second Tracks", ALL_TRACKS) == {r1_track2}
        assert ls("Second Tracks", R1_VNAME) == r1_files
        # Loose tracks are only listed as releases if the matcher selects them.
        assert ls("Loose") == {ALL_TRACKS, R4_VNAME}
        assert ls("Loose", ALL_TRACKS) == {r4_track1}

        # Matchers can be combined with boolean logic. A negated matcher does not select loose tracks.
        assert ls("Techno Or Wet") == {ALL_TRACKS, R1_VNAME, R2_VNAME}
        assert ls("Techno Or Wet", ALL_TRACKS) == {r1_track1, r1_track2, r2_track1}
        assert R4_VNAME not in ls("Not Techno")
        assert r4_track1 in ls("Not Techno", ALL_TRACKS)
        assert not {R1_VNAME, R2_VNAME} & ls("Not Techno")
        assert not {r1_track1, r1_track2} & ls("Not Techno Tracks")
        assert {r2_track1, r4_track1} <= ls("Not Techno Tracks")

        # Track view.
        assert ls("Guest Tracks") == {r2_track1}
        assert (root / "Guest Tracks" / r2_track1).read_bytes() == b""
        assert not (root / "Guest Tracks" / r1_track1).exists()

        # Artist, genre, and label views only contain the entities with a match, and only the
        # matching releases of those.
        assert ls("Guest Artists") == {"Violin Woman", "Conductor Woman"}
        assert ls("Guest Artists", "Violin Woman") == {ALL_TRACKS, R2_VNAME}
        assert ls("Guest Artists", "Violin Woman", ALL_TRACKS) == {r2_track1}
        assert not (root / "Guest Artists" / "Techno Man").exists()
        # The release of an alias counts for the main artist.
        assert ls("Favorite Artists") == {"Techno Man", "Bass Man", "Violin Woman"}
        assert ls("Favorite Artists", "Violin Woman") == {ALL_TRACKS, R1_VNAME}
        assert ls("Favorite Artists", "Violin Woman", ALL_TRACKS) == {r1_track1, r1_track2}
        assert (root / "Favorite Artists" / "Violin Woman" / ALL_TRACKS / r1_track1).is_file()
        # Resolved by the views above, but still not in this one.
        assert not (root / "Favorite Artists" / "Conductor Woman").exists()
        assert {"Techno", "House", "Electronic"} <= ls("Second Genres")
        assert not {"Deep House", "Modern Classical"} & ls("Second Genres")
        assert ls("Second Genres", "House") == {ALL_TRACKS, R1_VNAME}
        assert ls("Second Genres", "House", ALL_TRACKS) == {r1_track2}
        assert ls("New Labels") == {"Native State"}

        # Collage and playlist views list all of them, and are editable.
        assert ls("My Collages") == {"Rose Gold", "Ruby Red"}
        assert ls("My Collages", "Rose Gold") == {ALL_TRACKS, f"1. {R1_VNAME}", f"2. {R2_VNAME}"}
        assert ls("My Playlists") == {"Lala Lisa", "Turtle Rabbit"}
        # A single collage or playlist as a view. A loose track is listed if it is in the collage.
        assert ls("Rose Gold") == {ALL_TRACKS, R1_VNAME, R2_VNAME}
        assert ls("Ruby Red") == {ALL_TRACKS}
        assert R4_VNAME not in ls("Red")
        add_release_to_collage(config, "Ruby Red", "r4")
        assert ls("Ruby Red") == {ALL_TRACKS, R4_VNAME}
        assert R4_VNAME in ls("Red")
        assert ls("Lala Lisa") == {r1_track1, r2_track1}
        (root / "My Playlists" / "New Tee").mkdir()
        assert (config.music_source_dir / "!playlists" / "New Tee.toml").is_file()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_all_tracks_of_aliases_and_guests(config: Config) -> None:
    """Every file listed in `!All Tracks` must be readable, however the track relates to the entity."""
    config = dataclasses.replace(
        config,
        label_aliases_map={"Native State": ["Silk Music"]},
        label_aliases_parents_map={"Silk Music": ["Native State"]},
    )
    with sqlite3.connect(config.cache_database_path) as conn:
        conn.execute("UPDATE releases_artists SET artist = 'AC/DC' WHERE artist = 'Violin Woman'")
        conn.execute("INSERT INTO tracks_artists VALUES ('t1', 'AC/DC', 'guest', 3)")

    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        for path, count in [(root / "2. Artists" / "AC_DC", 2), (root / "5. Labels" / "Native State", 3)]:
            files = list((path / ALL_TRACKS).iterdir())
            assert len(files) == count
            # Wait for the short-lived attributes from the readdir to expire.
            time.sleep(1.1)
            for f in files:
                assert f.read_bytes() == b""


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_all_tracks_drops_tracks_that_stop_matching(config: Config) -> None:
    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        favorite = next((root / "1. Releases - Favorites" / ALL_TRACKS).iterdir())
        label = next((root / "5. Labels" / "Silk Music" / ALL_TRACKS).iterdir())
        with sqlite3.connect(config.cache_database_path) as conn:
            conn.execute("UPDATE releases SET favorite = false")
            conn.execute("UPDATE releases_labels SET label = 'Native State' WHERE label = 'Silk Music'")
            conn.execute("INSERT INTO releases_labels VALUES ('r3', 'Silk Music', 1)")
        # Wait for the short-lived attributes from the readdir to expire. We cannot poll, because the
        # kernel remembers a file that it finds for much longer.
        time.sleep(1.1)
        assert not favorite.exists()
        assert not label.exists()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_colliding_names_in_different_views(config: Config) -> None:
    """Names that are the same once sanitized must resolve to the one that is listed in the view."""
    templates = config.path_templates.artists
    config = dataclasses.replace(
        config,
        vfs=dataclasses.replace(
            config.vfs,
            views=[
                VirtualViewConfig("One", "artist", Matcher.parse("'releasetitle:^Release 1$'"), templates),
                VirtualViewConfig("Two", "artist", Matcher.parse("'releasetitle:^Release 2$'"), templates),
            ],
        ),
    )
    with sqlite3.connect(config.cache_database_path) as conn:
        conn.execute("UPDATE releases_artists SET artist = 'AC/DC' WHERE artist = 'Techno Man'")
        conn.execute("UPDATE releases_artists SET artist = 'AC_DC' WHERE artist = 'Violin Woman'")

    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        for view in ["One", "Two"]:
            assert "AC_DC" in {x.name for x in (root / view).iterdir()}
        for view, title in [("One", "Release 1"), ("Two", "Release 2")]:
            releases = {x.name for x in (root / view / "AC_DC").iterdir()} - {ALL_TRACKS}
            assert len(releases) == 1
            assert title in releases.pop()


def test_virtual_filesystem_write_files(
    config: Config,
    source_dir: Path,  # noqa: ARG001
) -> None:
    """Assert that 1. we can write files and 2. cache updates in response."""
    root = config.vfs.mount_dir
    path = root / "1. Releases" / "BLACKPINK - 1990. I Love Blackpink [NEW]" / "01. Track 1.m4a"
    with start_virtual_fs(config):
        # Write!
        af = AudioTags.from_file(path)
        assert af.tracktitle == "Track 1"
        af.tracktitle = "Hahahaha!!"
        af.flush(config)
        # Read! File should have been renamed post-cache update. exists() for the old file will
        # resolve because of the "legacy file resolution" grace period, but the old file should no
        # longer appear in readdir.
        new_path = path.with_name("01. Hahahaha!!.m4a")
        wait_for_release(lambda: new_path in set(path.parent.iterdir()))
        assert path not in set(path.parent.iterdir())
        path = new_path
        assert path.is_file()
        af = AudioTags.from_file(path)
        assert af.tracktitle == "Hahahaha!!"


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_collage_actions(config: Config) -> None:
    root = config.vfs.mount_dir
    src = config.music_source_dir

    with start_virtual_fs(config):
        # Create collage.
        (root / "7. Collages" / "New Tee").mkdir(parents=True)
        assert (src / "!collages" / "New Tee.toml").is_file()
        # Rename collage.
        (root / "7. Collages" / "New Tee").rename(root / "7. Collages" / "New Jeans")
        assert (src / "!collages" / "New Jeans.toml").is_file()
        assert not (src / "!collages" / "New Tee.toml").exists()
        # Add release to collage.
        collage_dir = root / "7. Collages" / "New Jeans"
        subprocess.run(
            [
                "cp",
                "-rp",
                str(root / "1. Releases" / R1_VNAME),
                str(collage_dir / f"1. {R1_VNAME}"),
            ],
            check=True,
        )
        assert (collage_dir / f"1. {R1_VNAME}").is_dir()
        assert (collage_dir / f"1. {R1_VNAME}" / "01. Track 1.m4a").is_file()
        with (src / "!collages" / "New Jeans.toml").open("r") as fp:
            assert "r1" in fp.read()
        # Delete release from collage.
        (collage_dir / f"1. {R1_VNAME}").rmdir()
        assert (collage_dir / f"1. {R1_VNAME}").exists()
        with (src / "!collages" / "New Jeans.toml").open("r") as fp:
            assert "r1" not in fp.read()
        # Delete collage.
        collage_dir.rmdir()
        assert not (src / "!collages" / "New Jeans.toml").exists()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_add_collage_release_with_any_dirname(config: Config) -> None:
    """Test that we can add a release from the esoteric views to a collage, regardless of directory name."""
    root = config.vfs.mount_dir

    with start_virtual_fs(config):
        shutil.copytree(
            root / "1. Releases" / R1_VNAME,
            root / "7. Collages" / "Ruby Red" / "LALA HAHA",
        )
        # fmt: off
        assert (root / "7. Collages" / "Ruby Red" / f"1. {R1_VNAME}").is_dir()
        assert (root / "7. Collages" / "Ruby Red" / f"1. {R1_VNAME}" / ".rose.r1.toml").is_file()
        # fmt: on


def test_virtual_filesystem_playlist_actions(
    config: Config,
    source_dir: Path,  # noqa: ARG001
) -> None:
    root = config.vfs.mount_dir
    src = config.music_source_dir

    release_dir = root / "1. Releases" / "BLACKPINK - 1990. I Love Blackpink [NEW]"
    filename = "01. Track 1.m4a"

    with start_virtual_fs(config):
        # Create playlist.
        (root / "8. Playlists" / "New Tee").mkdir(parents=True)
        assert (src / "!playlists" / "New Tee.toml").is_file()
        # Rename playlist.
        (root / "8. Playlists" / "New Tee").rename(root / "8. Playlists" / "New Jeans")
        assert (src / "!playlists" / "New Jeans.toml").is_file()
        assert not (src / "!playlists" / "New Tee.toml").exists()
        # Add track to playlist.
        # Use `cp -p` to test the ghost files behavior. A pure copy file will succeed, because it
        # stops after the release. However, cp -p also attempts to set some attributes on the moved
        # file, which fails if we immediately vanish the file post-release, which the naive
        # implementation does.
        subprocess.run(
            [
                "cp",
                "-p",
                str(release_dir / filename),
                str(root / "8. Playlists" / "New Jeans" / filename),
            ],
            check=True,
        )
        # Assert that we can see the attributes of the ghost file.
        assert (root / "8. Playlists" / "New Jeans" / filename).is_file()
        assert (root / "8. Playlists" / "New Jeans" / "1. BLACKPINK - Track 1.m4a").is_file()
        with (src / "!playlists" / "New Jeans.toml").open("r") as fp:
            assert "BLACKPINK - Track 1" in fp.read()
        # Delete track from playlist.
        (root / "8. Playlists" / "New Jeans" / "1. BLACKPINK - Track 1.m4a").unlink()
        assert not (root / "8. Playlists" / "New Jeans" / "1. BLACKPINK - Track 1.m4a").exists()
        with (src / "!playlists" / "New Jeans.toml").open("r") as fp:
            assert "BLACKPINK - Track 1" not in fp.read()
        # Delete playlist.
        (root / "8. Playlists" / "New Jeans").rmdir()
        assert not (src / "!playlists" / "New Jeans.toml").exists()


def nfd(x: str) -> str:
    return unicodedata.normalize("NFD", x)


@pytest.fixture
def unicode_source_dir(config: Config, source_dir: Path) -> Path:
    for f in (source_dir / "Test Release 1").glob("*.m4a"):
        af = AudioTags.from_file(f)
        af.releasetitle = "Ænima é"
        af.label = ["Édition"]
        af.releaseartists = ArtistMapping(main=[Artist("Hallé")])
        af.trackartists = ArtistMapping(main=[Artist("Hallé")])
        af.flush(config)
    # MacOS programs often create files with NFD names.
    (source_dir / "!collages" / "Rose Gold.toml").rename(source_dir / "!collages" / nfd("Rosé.toml"))
    (source_dir / "!playlists" / "Lala Lisa.toml").rename(source_dir / "!playlists" / nfd("Café.toml"))
    (source_dir / "!playlists" / "Lala Lisa.jpg").rename(source_dir / "!playlists" / nfd("Café.jpg"))
    update_cache(config)
    return source_dir


def test_virtual_filesystem_nfd_paths(config: Config, unicode_source_dir: Path) -> None:
    """Test that a program that decomposes names, like Finder does, can use every path that we list in NFC."""
    root = config.vfs.mount_dir
    release = "Hallé - 1990. Ænima é [NEW]"
    with start_virtual_fs(config):
        for parent in ["1. Releases", "2. Artists/Hallé", "5. Labels/Édition"]:
            assert release in [p.name for p in (root / nfd(parent)).iterdir()]
            with (root / nfd(f"{parent}/{release}/01. Track 1.m4a")).open("rb") as fp:
                assert fp.read(256) != b"\x00" * 256
        assert [p.name for p in (root / "7. Collages").iterdir()] == ["Rosé"]
        assert [p.name for p in (root / "8. Playlists").iterdir()] == ["Café"]
        assert (root / nfd("7. Collages/Rosé")).is_dir()
        assert (root / nfd("8. Playlists/Café/cover.jpg")).is_file()

        # Create, fill, rename, and delete with NFD names.
        (root / nfd("7. Collages/Olé")).mkdir()
        assert (unicode_source_dir / "!collages" / "Olé.toml").is_file()
        shutil.copytree(root / nfd(f"1. Releases/{release}"), root / nfd(f"7. Collages/Olé/{release}"))
        assert (root / "7. Collages" / "Olé" / f"1. {release}").is_dir()
        (root / nfd("7. Collages/Olé")).rename(root / nfd("7. Collages/Voilà"))
        assert {p.name for p in (root / "7. Collages").iterdir()} == {"Rosé", "Voilà"}
        (root / nfd("7. Collages/Voilà")).rmdir()
        (root / nfd("7. Collages/Rosé")).rmdir()
        assert list((root / "7. Collages").iterdir()) == []

        # Rename a playlist whose files on disk have NFD names.
        (root / nfd("8. Playlists/Café")).rename(root / nfd("8. Playlists/Thé"))
        assert {p.name for p in (unicode_source_dir / "!playlists").iterdir()} == {"Thé.toml", "Thé.jpg"}


@pytest.mark.usefixtures("unicode_source_dir")
def test_virtual_filesystem_nfd_operations(config: Config) -> None:
    """
    Test NFD names against the FUSE operations without a mount. MacOS CI cannot mount a FUSE
    filesystem, and the host filesystem there treats names differently than on Linux.
    """
    fs = VirtualFS(config)

    def walk(path: str) -> int:
        inode: int = llfuse.ROOT_INODE
        for name in path.split("/"):
            inode = fs.lookup(inode, name.encode(), None).st_ino
        return inode

    def ls(path: str) -> dict[str, int]:
        entries = fs.readdir(fs.opendir(walk(path), None))
        return {name.decode(): attrs.st_ino for name, attrs, _ in entries if name not in [b".", b".."]}

    release = "Hallé - 1990. Ænima é [NEW]"
    for parent in ["1. Releases", "2. Artists/Hallé", "5. Labels/Édition"]:
        # Look up before listing, so that the lookup is not served from the readdir cache.
        inode = walk(nfd(f"{parent}/{release}"))
        assert ls(nfd(parent))[release] == inode
        fh = fs.open(walk(nfd(f"{parent}/{release}/01. Track 1.m4a")), os.O_RDONLY, None)
        assert fs.read(fh, 0, 256) != b"\x00" * 256
        fs.release(fh)

    collages = walk("7. Collages")
    playlists = walk("8. Playlists")
    fs.mkdir(collages, nfd("Olé").encode(), 0o755, None)
    fs.rename(collages, nfd("Olé").encode(), collages, nfd("Voilà").encode(), None)
    fs.rename(playlists, nfd("Café").encode(), playlists, nfd("Thé").encode(), None)
    assert set(ls("7. Collages")) == {"Rosé", "Voilà"} == set(list_collages(config))
    assert set(ls("8. Playlists")) == {"Thé"} == set(list_playlists(config))
    assert "cover.jpg" in ls(nfd("8. Playlists/Thé"))
    fs.rmdir(collages, nfd("Rosé").encode(), None)
    fs.rmdir(collages, nfd("Voilà").encode(), None)
    assert ls("7. Collages") == {}


def test_virtual_filesystem_release_cover_art_actions(
    config: Config,
    source_dir: Path,  # noqa: ARG001
) -> None:
    root = config.vfs.mount_dir
    release_dir = root / "1. Releases" / "BLACKPINK - 1990. I Love Blackpink [NEW]"
    with start_virtual_fs(config):
        assert not (release_dir / "cover.jpg").is_file()
        # First write.
        with (release_dir / "folder.jpg").open("w") as fp:
            fp.write("hi")
        for _ in retry_for_sec(0.2):
            if not (release_dir / "cover.jpg").is_file():
                continue
            with (release_dir / "cover.jpg").open("r") as fp:
                if fp.read() != "hi":
                    continue
            break

        # Second write to same filename.
        with (release_dir / "cover.jpg").open("w") as fp:
            fp.write("hi")
        for _ in retry_for_sec(0.2):
            with (release_dir / "cover.jpg").open("r") as fp:
                if fp.read() == "hi":
                    break

        # Third write to different filename.
        with (release_dir / "front.png").open("w") as fp:
            fp.write("hi")
        for _ in retry_for_sec(0.2):
            if not (release_dir / "cover.png").is_file():
                continue
            with (release_dir / "cover.png").open("r") as fp:
                if fp.read() != "hi":
                    continue
            # Because of ghost writes, getattr succeeds, so we shouldn't check exists().
            if "cover.jpg" not in [f.name for f in release_dir.iterdir()]:
                continue
            break


def test_virtual_filesystem_playlist_cover_art_actions(
    config: Config,
    source_dir: Path,  # noqa: ARG001
) -> None:
    root = config.vfs.mount_dir
    playlist_dir = root / "8. Playlists" / "Lala Lisa"

    def cover_is(name: str, contents: bytes) -> bool:
        # Because of ghost writes, getattr succeeds on any just-written name, so read the covers
        # from readdir instead of checking exists().
        covers = [f.name for f in playlist_dir.iterdir() if f.stem == "cover"]
        return covers == [name] and (playlist_dir / name).read_bytes() == contents

    with start_virtual_fs(config):
        assert (playlist_dir / "cover.jpg").is_file()
        # First write.
        with (playlist_dir / "folder.jpg").open("w") as fp:
            fp.write("hi")
        wait_for_release(lambda: cover_is("cover.jpg", b"hi"))

        # Second write to same filename.
        with (playlist_dir / "cover.jpg").open("w") as fp:
            fp.write("bye")
        wait_for_release(lambda: cover_is("cover.jpg", b"bye"))

        # Third write to different filename.
        with (playlist_dir / "front.png").open("w") as fp:
            fp.write("hi")
        wait_for_release(lambda: cover_is("cover.png", b"hi"))

        # Now delete the cover art.
        (playlist_dir / "cover.png").unlink()
        assert not (playlist_dir / "cover.png").exists()


def test_virtual_filesystem_delete_release(config: Config, source_dir: Path) -> None:
    dirname = "NewJeans - 1990. I Love NewJeans"
    root = config.vfs.mount_dir
    with start_virtual_fs(config):
        # Fix: If we return EACCES from unlink, then `rm -r` fails despite `rmdir` succeeding. Thus
        # we no-op if we cannot unlink a file. And we test the real tool we want to use in
        # production.
        subprocess.run(["rm", "-r", str(root / "1. Releases" / dirname)], check=True)
        assert not (root / "1. Releases" / dirname).exists()
        assert not (root / "1. Releases" / f"{dirname} [NEW]").is_dir()
        assert not (source_dir / "Test Release 3").exists()


def test_virtual_filesystem_read_from_deleted_file(config: Config, source_dir: Path) -> None:
    """
    Properly catch system errors that occur due an out of date cache. Though many can occur, we
    won't test for them all. However, we've wrapped all calls to MusicLogicalCore in OSError ->
    FUSEError translations.
    """
    source_path = source_dir / "Test Release 1" / "01.m4a"
    fuse_path = config.vfs.mount_dir / "1. Releases" / "BLACKPINK - 1990. I Love Blackpink [NEW]" / "01. Track 1.m4a"

    source_path.unlink()
    with start_virtual_fs(config):
        with pytest.raises(OSError):  # noqa: PT011
            fuse_path.open("rb")
        # Assert that the virtual fs did not crash. It needs some time to propagate the crash.
        time.sleep(0.05)
        assert (config.vfs.mount_dir / "1. Releases").is_dir()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_blacklist(config: Config) -> None:
    new_config = dataclasses.replace(
        config,
        vfs=dataclasses.replace(
            config.vfs,
            artists_blacklist=["Bass Man"],
            genres_blacklist=["Techno"],
            descriptors_blacklist=["Warm"],
            labels_blacklist=["Silk Music"],
        ),
    )
    root = config.vfs.mount_dir
    with start_virtual_fs(new_config):
        assert (root / "2. Artists" / "Techno Man").is_dir()
        assert (root / "3. Genres" / "Deep House").is_dir()
        assert (root / "4. Descriptors" / "Hot").exists()
        assert (root / "5. Labels" / "Native State").is_dir()
        assert not (root / "2. Artists" / "Bass Man").exists()
        assert not (root / "3. Genres" / "Techno").exists()
        assert not (root / "4. Descriptors" / "Warm").is_dir()
        assert not (root / "5. Labels" / "Silk Music").exists()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_whitelist(config: Config) -> None:
    new_config = dataclasses.replace(
        config,
        vfs=dataclasses.replace(
            config.vfs,
            artists_whitelist=["Bass Man"],
            genres_whitelist=["Techno"],
            descriptors_whitelist=["Warm"],
            labels_whitelist=["Silk Music"],
        ),
    )
    root = config.vfs.mount_dir
    with start_virtual_fs(new_config):
        assert not (root / "2. Artists" / "Techno Man").exists()
        assert not (root / "3. Genres" / "Deep House").exists()
        assert not (root / "4. Descriptors" / "Hot").exists()
        assert not (root / "5. Labels" / "Native State").exists()
        assert (root / "2. Artists" / "Bass Man").is_dir()
        assert (root / "3. Genres" / "Techno").is_dir()
        assert (root / "4. Descriptors" / "Warm").is_dir()
        assert (root / "5. Labels" / "Silk Music").is_dir()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_pinned(config: Config) -> None:
    new_config = dataclasses.replace(
        config,
        vfs=dataclasses.replace(
            config.vfs,
            artists_pinned=["Techno Man"],
            genres_pinned=["Techno"],
            descriptors_pinned=["Warm"],
            labels_pinned=["Silk Music"],
        ),
    )
    root = config.vfs.mount_dir
    with start_virtual_fs(new_config):
        # Pinned entries are prefixed with `!`, so they sort first. Unpinned entries are unchanged.
        assert sorted(f.name for f in (root / "2. Artists").iterdir())[0] == "!Techno Man"
        assert sorted(f.name for f in (root / "3. Genres").iterdir())[0] == "!Techno"
        assert sorted(f.name for f in (root / "4. Descriptors").iterdir())[0] == "!Warm"
        assert sorted(f.name for f in (root / "5. Labels").iterdir())[0] == "!Silk Music"
        assert (root / "2. Artists" / "Bass Man").is_dir()
        # The unprefixed names of the pinned entries no longer exist.
        assert not (root / "2. Artists" / "Techno Man").exists()
        assert not (root / "3. Genres" / "Techno").exists()
        assert not (root / "4. Descriptors" / "Warm").exists()
        assert not (root / "5. Labels" / "Silk Music").exists()
        # The pinned directories contain the same releases and tracks as they would unpinned.
        for pinned in [
            root / "2. Artists" / "!Techno Man",
            root / "3. Genres" / "!Techno",
            root / "4. Descriptors" / "!Warm",
            root / "5. Labels" / "!Silk Music",
        ]:
            assert (pinned / R1_VNAME / "01. Track 1.m4a").is_file()
            assert (pinned / ALL_TRACKS / "Techno Man & Bass Man - 2023. Release 1 - Track 1.m4a").is_file()

    # The prefix is configurable.
    new_config = dataclasses.replace(new_config, vfs=dataclasses.replace(new_config.vfs, pinned_prefix="+ "))
    with start_virtual_fs(new_config):
        assert sorted(f.name for f in (root / "2. Artists").iterdir())[0] == "+ Techno Man"
        assert not (root / "2. Artists" / "!Techno Man").exists()
        assert (root / "3. Genres" / "+ Techno" / R1_VNAME / "01. Track 1.m4a").is_file()


@pytest.mark.usefixtures("seeded_cache")
def test_virtual_filesystem_hide_new_release_classifiers(config: Config) -> None:
    new_config = dataclasses.replace(
        config,
        vfs=dataclasses.replace(
            config.vfs,
            hide_genres_with_only_new_releases=True,
            hide_descriptors_with_only_new_releases=True,
            hide_labels_with_only_new_releases=True,
        ),
    )
    root = config.vfs.mount_dir
    with start_virtual_fs(new_config):
        assert not (root / "3. Genres" / "Modern Classical").exists()
        assert not (root / "4. Descriptors" / "Wet").exists()
        assert not (root / "5. Labels" / "Native State").exists()
        assert (root / "3. Genres" / "Deep House").is_dir()
        assert (root / "3. Genres" / "House").is_dir()
        assert (root / "4. Descriptors" / "Warm").is_dir()
        assert (root / "5. Labels" / "Silk Music").is_dir()


@pytest.mark.usefixtures("source_dir")
def test_virtual_filesystem_reload(config: Config) -> None:
    """
    Test swapping the configuration against the FUSE operations without a mount, as MacOS CI cannot
    mount a FUSE filesystem. The reload signal and the command are tested end to end in the CLI.
    """
    fs = VirtualFS(config)

    def walk(path: str) -> int:
        inode: int = llfuse.ROOT_INODE
        for name in path.split("/"):
            inode = fs.lookup(inode, name.encode(), None).st_ino
        return inode

    def ls(inode: int) -> list[str]:
        entries = fs.readdir(fs.opendir(inode, None))
        return sorted(name.decode() for name, _, _ in entries if name not in [b".", b".."])

    release = "BLACKPINK - 1990. I Love Blackpink [NEW]"
    artists_inode = walk("2. Artists")
    track_inode = walk(f"1. Releases/{release}/01. Track 1.m4a")
    assert ls(artists_inode) == ["BLACKPINK", "Carly Rae Jepsen", "NewJeans"]
    # Start reading a track and listing a directory under the first configuration.
    track_fh = fs.open(track_inode, os.O_RDONLY, None)
    head = fs.read(track_fh, 0, 256)
    dir_fh = fs.opendir(walk(f"1. Releases/{release}"), None)
    root_fh = fs.opendir(llfuse.ROOT_INODE, None)
    # And start writing a cover art.
    release_inode = walk(f"1. Releases/{release}")
    cover_fh = fs.create(release_inode, b"cover.png", 0o644, os.O_CREAT | os.O_WRONLY, None)[0]
    fs.write(cover_fh, 0, b"hello")

    fs.reload(
        dataclasses.replace(
            config,
            vfs=dataclasses.replace(
                config.vfs,
                artists_blacklist=["BLACKPINK"],
                views=[
                    VirtualViewConfig(
                        "Albums",
                        "release",
                        None,
                        dataclasses.replace(config.path_templates.releases, release=PathTemplate("{{ releasetitle }}")),
                    ),
                    VirtualViewConfig("2. Artists", "artist", None, config.path_templates.artists),
                ],
            ),
        )
    )

    # A listing that was opened before the reload completes with the entries it was opened with, but
    # those entries do not resolve anymore.
    assert b"1. Releases" in [name for name, _, _ in fs.readdir(root_fh)]
    fs.releasedir(root_fh)
    with pytest.raises(llfuse.FUSEError) as exc:
        walk("1. Releases")
    assert exc.value.errno == errno.ENOENT
    # The new views, names, and blacklist are served, to old and new inodes alike.
    assert ls(llfuse.ROOT_INODE) == ["2. Artists", "Albums"]
    assert ls(artists_inode) == ["Carly Rae Jepsen", "NewJeans"]
    assert "I Love Blackpink" in ls(walk("Albums"))
    # The paths that the new configuration does not serve are gone.
    for inode in [track_inode, release_inode]:
        with pytest.raises(llfuse.FUSEError) as exc:
            fs.getattr(inode, None)
        assert exc.value.errno == errno.ENOENT
    with pytest.raises(llfuse.FUSEError):
        walk("2. Artists/BLACKPINK")
    # The handles opened before the reload keep working until they are released.
    assert fs.read(track_fh, 0, 256) == head
    fs.release(track_fh)
    assert [name for name, _, _ in fs.readdir(dir_fh)][:2] == [b".", b".."]
    fs.releasedir(dir_fh)
    # Including the write that was in flight.
    fs.release(cover_fh)
    assert "cover.png" in ls(walk("Albums/I Love Blackpink"))
