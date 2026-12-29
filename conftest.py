import contextlib
import dataclasses
import fcntl
import functools
import hashlib
import json
import logging
import lzma
import multiprocessing
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
from music._rust import mount_virtualfs, unmount_virtualfs
from music.cache import update_cache
from music.common import VERSION, initialize_logging
from music.config import Config, VirtualFSConfig, VirtualViewConfig
from music.templates import PathTemplateConfig

logger = logging.getLogger(__name__)

TESTDATA = Path(__file__).resolve().parent / "testdata"
TEST_RELEASE_1 = TESTDATA / "Test Release 1"
TEST_RELEASE_2 = TESTDATA / "Test Release 2"
TEST_RELEASE_3 = TESTDATA / "Test Release 3"
TEST_COLLAGE_1 = TESTDATA / "Collage 1"
TEST_PLAYLIST_1 = TESTDATA / "Playlist 1"
TEST_TAGGER = TESTDATA / "Tagger"

REFERENCE = TESTDATA / "reference"
"""
What the Python implementation, which this project was first written in, did with the scenarios of
the `*reference_test.py` files: the reports of what it observed, and the libraries that it wrote.
The Rust implementation is held to them. See `testdata/reference/README.md`.
"""
RECORD_REFERENCE = os.environ.get("MUSIC_RECORD_REFERENCE") == "1"

MUSIC_BIN = Path(os.environ.get("MUSIC_BIN", TESTDATA.parent / "target" / "debug" / "music"))
"""The Rust `music` binary: the one that `make build` builds, unless `MUSIC_BIN` is another one."""


def music_command() -> list[str]:
    """The command that runs the `music` program."""
    return [str(MUSIC_BIN)]


CACHE_SCHEMA_PATH = TESTDATA.parent / "music-core" / "src" / "cache.sql"


@contextlib.contextmanager
def connect(c: Config) -> Iterator[sqlite3.Connection]:
    """Connect to the read cache, as the tests that read or seed its tables do."""
    conn = sqlite3.connect(
        c.cache_database_path,
        detect_types=sqlite3.PARSE_DECLTYPES,
        isolation_level=None,
        timeout=15.0,
    )
    try:
        conn.row_factory = sqlite3.Row
        conn.execute("PRAGMA foreign_keys=ON")
        conn.execute("PRAGMA journal_mode=WAL")
        yield conn
    finally:
        conn.close()


def unstyle(text: str) -> str:
    """Remove the terminal styling of a message."""
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


def process_string_for_fts(x: str) -> str:
    # The full text search index of the read cache stores every character as a token, which makes
    # substring search performant. The tokens are separated by "¬".
    return "¬".join(str(x)) if x else x


def write_config_file(c: Config) -> Path:
    """
    Write the configuration file of the `music` program for the library of a test. The file has the
    directories, the aliases, and the views of the configuration, and the defaults otherwise.
    """
    lines = [
        f"music_source_dir = {json.dumps(str(c.music_source_dir))}",
        f"cache_dir = {json.dumps(str(c.cache_dir))}",
        f"max_proc = {c.max_proc}",
        f"ignore_release_directories = {json.dumps(c.ignore_release_directories)}",
        f"cover_art_stems = {json.dumps(c.cover_art_stems)}",
        f"valid_art_exts = {json.dumps(c.valid_art_exts)}",
    ]
    for kind, aliases_map in [("artist", c.artist_aliases_map), ("label", c.label_aliases_map)]:
        lines.append(f"{kind}_aliases = [")
        lines.extend(
            f"  {{ {kind} = {json.dumps(name)}, aliases = {json.dumps(aliases)} }},"
            for name, aliases in aliases_map.items()
        )
        lines.append("]")
    lines.append("[vfs]")
    lines.append(f"mount_dir = {json.dumps(str(c.vfs.mount_dir))}")
    if c.vfs.views != VirtualViewConfig.defaults(PathTemplateConfig.with_defaults()):
        for view in c.vfs.views:
            lines.append("[[vfs.views]]")
            lines.append(f"name = {json.dumps(view.name)}")
            lines.append(f"entity = {json.dumps(view.entity)}")
            if view.matcher is not None:
                lines.append(f"matcher = {json.dumps(str(view.matcher))}")
    path = c.cache_dir.parent / "config.toml"
    path.write_text("\n".join(lines) + "\n")
    assert Config.parse(config_path_override=path) == c, "the configuration file cannot express this configuration"

    return path


def run_music(
    c: Config,
    *args: str,
    exit_code: int = 0,
    stdin: str = "",
    capture_output: bool = True,
) -> subprocess.CompletedProcess[str]:
    """
    Run the `music` program over the library of a test, as a user would: `run_music(config,
    "releases", "print-all")`. Asserts success by default. `stdin` is typed into the program. The
    output of a command that leaves a daemon behind cannot be captured, as the daemon keeps it open.
    """
    config_path = write_config_file(c)
    # The fixtures build the cache without a configuration file. Mark the cache as built with this
    # one while the program runs, so that the program reads the cache as the test left it, rather
    # than rebuilding it. These are the fields that the cache depends on, as the library hashes them.
    config_hash_fields = {
        "music_source_dir": str(c.music_source_dir),
        "cache_dir": str(c.cache_dir),
        "cover_art_stems": c.cover_art_stems,
        "valid_art_exts": c.valid_art_exts,
        "ignore_release_directories": c.ignore_release_directories,
        "write_parent_genres": c.write_parent_genres,
    }
    config_hash = hashlib.sha256(json.dumps(config_hash_fields).encode()).hexdigest()
    with contextlib.closing(sqlite3.connect(c.cache_database_path, isolation_level=None, timeout=15.0)) as conn:
        [previous_hash] = conn.execute("SELECT config_hash FROM _schema_hash").fetchone()
        conn.execute("UPDATE _schema_hash SET config_hash = ?", (config_hash,))
    try:
        res = subprocess.run(
            [*music_command(), "--config", str(config_path), *args],
            input=stdin,
            stdout=subprocess.PIPE if capture_output else subprocess.DEVNULL,
            stderr=subprocess.PIPE if capture_output else subprocess.DEVNULL,
            text=True,
        )
    finally:
        with contextlib.closing(sqlite3.connect(c.cache_database_path, isolation_level=None, timeout=15.0)) as conn:
            conn.execute("UPDATE _schema_hash SET config_hash = ?", (previous_hash,))
    assert res.returncode == exit_code, f"music {' '.join(args)} exited {res.returncode}:\n{res.stdout}\n{res.stderr}"
    return res


@functools.cache
def macfuse_available() -> bool:
    """
    Whether this machine can mount a FUSE filesystem, which we learn from mounting one. macFUSE
    needs an approval in the System Settings that the hosted CI runners cannot give, and it shows no
    device to look for when it mounts through FSKit.
    """
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        for name in ["source", "cache", "mount"]:
            (root / name).mkdir()
        config_path = root / "config.toml"
        config_path.write_text(
            f"music_source_dir = {json.dumps(str(root / 'source'))}\n"
            f"cache_dir = {json.dumps(str(root / 'cache'))}\n"
            f"[vfs]\nmount_dir = {json.dumps(str(root / 'mount'))}\n"
        )
        command = [*music_command(), "--config", str(config_path), "fs"]
        p = subprocess.Popen([*command, "mount", "--foreground"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            for _ in retry_for_sec(10):
                if p.poll() is not None:
                    return False
                if list((root / "mount").iterdir()):
                    return True
            return False
        finally:
            subprocess.run([*command, "unmount"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            p.terminate()
            p.wait()


@contextlib.contextmanager
def start_virtual_fs(c: Config) -> Iterator[None]:
    """Mount the virtual filesystem of a library in another process."""
    if sys.platform == "darwin" and not macfuse_available():
        pytest.skip("macFUSE cannot mount a FUSE filesystem on this machine")
    # macFUSE mounts through the system frameworks of macOS, which crash in a forked process once
    # the test process has used them.
    context = multiprocessing.get_context("spawn") if sys.platform == "darwin" else multiprocessing.get_context("fork")
    p = context.Process(target=mount_virtualfs, args=[c, True])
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


@pytest.fixture(autouse=True)
def multiprocessing_set_start_method() -> None:
    # Force fork on MacOS, spawn is too unperformant.
    multiprocessing.set_start_method("fork", force=True)
    # Propagate test mode to child processes. Children created with the spawn start method (e.g. the
    # watchdog watcher, which must use spawn on macOS — see watcher_test.start_watcher) do not
    # inherit imported modules, so code that detects tests via `"pytest" in sys.modules` needs this
    # environment variable (which spawned children do inherit) to know it is running under a test.
    os.environ["MUSIC_IN_TEST"] = "1"


@pytest.fixture(autouse=True)
def debug_logging() -> None:
    initialize_logging(output="stderr")
    logging.getLogger().setLevel(logging.DEBUG)


@pytest.fixture
def isolated_dir() -> Iterator[Path]:
    """A temporary directory, which is the working directory for the duration of the test."""
    cwd = Path.cwd()
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        try:
            yield Path.cwd()
        finally:
            os.chdir(cwd)


@pytest.fixture
def config(isolated_dir: Path) -> Config:
    return _make_config(isolated_dir)


def _make_config(isolated_dir: Path) -> Config:
    cache_dir = isolated_dir / "cache"
    cache_dir.mkdir()

    cache_database_path = cache_dir / "cache.sqlite3"
    with sqlite3.connect(cache_database_path) as conn:
        with CACHE_SCHEMA_PATH.open("r") as fp:
            conn.executescript(fp.read())
        conn.execute(
            """
            CREATE TABLE _schema_hash (
                schema_hash TEXT
              , config_hash TEXT
              , version TEXT
              , PRIMARY KEY (schema_hash, config_hash, version)
            )
            """
        )
        with CACHE_SCHEMA_PATH.open("rb") as fp:
            schema_hash = hashlib.sha256(fp.read()).hexdigest()
        conn.execute(
            "INSERT INTO _schema_hash (schema_hash, config_hash, version) VALUES (?, ?, ?)",
            (schema_hash, "00ff", VERSION),
        )

    music_source_dir = isolated_dir / "source"
    music_source_dir.mkdir()

    mount_dir = isolated_dir / "mount"
    mount_dir.mkdir()

    return Config(
        music_source_dir=music_source_dir,
        cache_dir=cache_dir,
        max_proc=2,
        artist_aliases_map={},
        artist_aliases_parents_map={},
        label_aliases_map={},
        label_aliases_parents_map={},
        cover_art_stems=["cover", "folder", "art", "front"],
        valid_art_exts=["jpg", "jpeg", "png"],
        write_parent_genres=False,
        max_filename_bytes=180,
        path_templates=PathTemplateConfig.with_defaults(),
        rename_source_files=False,
        extract_embedded_cover_arts=False,
        ignore_release_directories=[],
        stored_metadata_rules=[],
        vfs=VirtualFSConfig(
            mount_dir=mount_dir,
            views=VirtualViewConfig.defaults(PathTemplateConfig.with_defaults()),
            artists_whitelist=None,
            genres_whitelist=None,
            descriptors_whitelist=None,
            labels_whitelist=None,
            artists_blacklist=None,
            genres_blacklist=None,
            descriptors_blacklist=None,
            labels_blacklist=None,
            artists_pinned=[],
            genres_pinned=[],
            descriptors_pinned=[],
            labels_pinned=[],
            pinned_prefix="!",
            hide_genres_with_only_new_releases=False,
            hide_descriptors_with_only_new_releases=False,
            hide_labels_with_only_new_releases=False,
        ),
    )


@pytest.fixture
def seeded_cache(config: Config) -> None:
    _seed_cache(config, True)


@pytest.fixture
def static_cache(config: Config) -> None:
    """A variant of the seeded cache with static hardcoded (fake) paths. Useful for snapshot tests."""
    config = dataclasses.replace(config, music_source_dir=Path("/dummy"))
    _seed_cache(config, False)


def _seed_cache(config: Config, mkfiles: bool) -> None:
    dirpaths = [
        config.music_source_dir / "r1",
        config.music_source_dir / "r2",
        config.music_source_dir / "r3",
        config.music_source_dir / "r4",
    ]
    musicpaths = [
        config.music_source_dir / "r1" / "01.m4a",
        config.music_source_dir / "r1" / "02.m4a",
        config.music_source_dir / "r2" / "01.m4a",
        config.music_source_dir / "r3" / "01.m4a",
        config.music_source_dir / "r4" / "01.m4a",
    ]
    imagepaths = [
        config.music_source_dir / "r2" / "cover.jpg",
        config.music_source_dir / "!playlists" / "Lala Lisa.jpg",
    ]

    with sqlite3.connect(config.cache_database_path) as conn:
        conn.executescript(
            f"""\
INSERT INTO releases
       (id  , source_path    , cover_image_path , added_at                   , datafile_mtime, title      , releasetype , releasedate , originaldate, compositiondate, recordingdate           , catalognumber, edition , media, disctotal, new  , favorite, metahash)
VALUES ('r1', '{dirpaths[0]}', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 1', 'album'     , '2023'      , null        , null           , null                    , null         , null    , null , 1        , false, true    , '1')
     , ('r2', '{dirpaths[1]}', '{imagepaths[0]}', '0000-01-01T00:00:00+00:00', '999'         , 'Release 2', 'album'     , '2021'      , '2019'      , null           , null                    , 'DG-001'     , 'Deluxe', 'CD' , 1        , true , false   , '2')
     , ('r3', '{dirpaths[2]}', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 3', 'album'     , '2021-04-20', null        , '1780'         , '1955-06-10/1955-06-16' , 'DG-002'     , null    , null , 1        , false, false   , '3')
     , ('r4', '{dirpaths[3]}', null             , '0000-01-01T00:00:00+00:00', '999'         , 'Release 4', 'loosetrack', '2021-04-20', null        , '1780'         , null                    , 'DG-002'     , null    , null , 1        , false, false   , '4');

INSERT INTO releases_genres
       (release_id, genre             , position)
VALUES ('r1'      , 'Techno'          , 1)
     , ('r1'      , 'Deep House'      , 2)
     , ('r2'      , 'Modern Classical', 1);

INSERT INTO releases_secondary_genres
       (release_id, genre             , position)
VALUES ('r1'      , 'Rominimal'       , 1)
     , ('r1'      , 'Ambient'         , 2)
     , ('r2'      , 'Orchestral Music', 1);

INSERT INTO releases_descriptors
       (release_id, descriptor, position)
VALUES ('r1'      , 'Warm'    , 1)
     , ('r1'      , 'Hot'     , 2)
     , ('r2'      , 'Wet'     , 1);

INSERT INTO releases_labels
       (release_id, label         , position)
VALUES ('r1'      , 'Silk Music'  , 1)
     , ('r2'      , 'Native State', 1);

INSERT INTO tracks
       (id  , source_path      , source_mtime, title    , release_id, tracknumber, tracktotal, discnumber, duration_seconds, needs_tag_flush, has_embedded_art, metahash)
VALUES ('t1', '{musicpaths[0]}', '999'       , 'Track 1', 'r1'      , '01'       , 2         , '01'      , 120             , false          , false           , '1')
     , ('t2', '{musicpaths[1]}', '999'       , 'Track 2', 'r1'      , '02'       , 2         , '01'      , 240             , false          , false           , '2')
     , ('t3', '{musicpaths[2]}', '999'       , 'Track 1', 'r2'      , '01'       , 1         , '01'      , 120             , false          , false           , '3')
     , ('t4', '{musicpaths[3]}', '999'       , 'Track 1', 'r3'      , '01'       , 1         , '01'      , 120             , false          , false           , '4')
     , ('t5', '{musicpaths[4]}', '999'       , 'Track 1', 'r4'      , '01'       , 1         , '01'      , 120             , false          , false           , '5');

INSERT INTO releases_artists
       (release_id, artist           , role   , position)
VALUES ('r1'      , 'Techno Man'     , 'main' , 1)
     , ('r1'      , 'Bass Man'       , 'main' , 2)
     , ('r2'      , 'Violin Woman'   , 'main' , 1)
     , ('r2'      , 'Conductor Woman', 'guest', 2);

INSERT INTO tracks_artists
       (track_id, artist           , role   , position)
VALUES ('t1'    , 'Techno Man'     , 'main' , 1)
     , ('t1'    , 'Bass Man'       , 'main' , 2)
     , ('t2'    , 'Techno Man'     , 'main' , 1)
     , ('t2'    , 'Bass Man'       , 'main' , 2)
     , ('t3'    , 'Violin Woman'   , 'main' , 1)
     , ('t3'    , 'Conductor Woman', 'guest', 2);

INSERT INTO collages
       (name       , source_mtime)
VALUES ('Rose Gold', '999')
     , ('Ruby Red' , '999');

INSERT INTO collages_releases
       (collage_name, release_id, position, missing)
VALUES ('Rose Gold' , 'r1'      , 1       , false)
     , ('Rose Gold' , 'r2'      , 2       , false);

INSERT INTO playlists
       (name           , source_mtime, cover_path)
VALUES ('Lala Lisa'    , '999',        '{imagepaths[1]}')
     , ('Turtle Rabbit', '999',        null);

INSERT INTO playlists_tracks
       (playlist_name, track_id, position, missing)
VALUES ('Lala Lisa'  , 't1'    , 1       , false)
     , ('Lala Lisa'  , 't3'    , 2       , false);
            """
        )

        # And update the FTS index too...
        conn.create_function("process_string_for_fts", 1, process_string_for_fts)
        conn.execute(
            """
            INSERT INTO rules_engine_fts (
                rowid
              , tracktitle
              , tracknumber
              , discnumber
              , disctotal
              , releasetitle
              , releasedate
              , originaldate
              , compositiondate
              , recordingdate
              , catalognumber
              , media
              , edition
              , releasetype
              , genre
              , secondarygenre
              , descriptor
              , label
              , releaseartist
              , trackartist
              , new
              , favorite
            )
            SELECT
                t.rowid
              , process_string_for_fts(t.title) AS tracktitle
              , process_string_for_fts(t.tracknumber) AS tracknumber
              , process_string_for_fts(t.discnumber) AS discnumber
              , process_string_for_fts(r.disctotal) AS disctotal
              , process_string_for_fts(r.title) AS releasetitle
              , process_string_for_fts(r.releasedate) AS releasedate
              , process_string_for_fts(r.originaldate) AS originaldate
              , process_string_for_fts(r.compositiondate) AS compositiondate
              , process_string_for_fts(r.recordingdate) AS recordingdate
              , process_string_for_fts(r.catalognumber) AS catalognumber
              , process_string_for_fts(r.media) AS media
              , process_string_for_fts(r.edition) AS edition
              , process_string_for_fts(r.releasetype) AS releasetype
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rg.genre, ' '), '')) AS genre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rs.genre, ' '), '')) AS secondarygenre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rd.descriptor, ' '), '')) AS descriptor
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rl.label, ' '), '')) AS label
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ra.artist, ' '), '')) AS releaseartist
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ta.artist, ' '), '')) AS trackartist
              , process_string_for_fts(CASE WHEN r.new THEN 'true' ELSE 'false' END) AS new
              , process_string_for_fts(CASE WHEN r.favorite THEN 'true' ELSE 'false' END) AS favorite
            FROM tracks t
            JOIN releases r ON r.id = t.release_id
            LEFT JOIN releases_genres rg ON rg.release_id = r.id
            LEFT JOIN releases_secondary_genres rs ON rs.release_id = r.id
            LEFT JOIN releases_descriptors rd ON rd.release_id = r.id
            LEFT JOIN releases_labels rl ON rl.release_id = r.id
            LEFT JOIN releases_artists ra ON ra.release_id = r.id
            LEFT JOIN tracks_artists ta ON ta.track_id = t.id
            GROUP BY t.id
            """,
        )

    if mkfiles:
        (config.music_source_dir / "!collages").mkdir()
        (config.music_source_dir / "!playlists").mkdir()

        for d in dirpaths:
            d.mkdir()
            (d / f".rose.{d.name}.toml").touch()
        for f in musicpaths + imagepaths:
            f.touch()
        for cn in ["Rose Gold", "Ruby Red"]:
            (config.music_source_dir / "!collages" / f"{cn}.toml").touch()
        for pn in ["Lala Lisa", "Turtle Rabbit"]:
            (config.music_source_dir / "!playlists" / f"{pn}.toml").touch()


@pytest.fixture(scope="session")
def source_dir_template(tmp_path_factory: pytest.TempPathFactory) -> Config:
    """
    The testdata copied into a source directory and run through a real cache update. This is built
    once per test process (so once per pytest-xdist worker), because the cache update dominates the
    setup time of the tests that use `source_dir`. Each of those tests gets its own copy.
    """
    initialize_logging(output="stderr")
    config = _make_config(tmp_path_factory.mktemp("source_dir_template"))
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, config.music_source_dir / TEST_RELEASE_3.name)
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    shutil.copytree(TEST_PLAYLIST_1, config.music_source_dir / "!playlists")
    update_cache(config)
    return config


@pytest.fixture
def source_dir(config: Config, source_dir_template: Config) -> Path:
    # The copy preserves mtimes, so the copied cache stays in sync with the copied files.
    shutil.copytree(source_dir_template.music_source_dir, config.music_source_dir, dirs_exist_ok=True)
    old = str(source_dir_template.music_source_dir)
    new = str(config.music_source_dir)
    with (
        contextlib.closing(sqlite3.connect(source_dir_template.cache_database_path)) as src,
        contextlib.closing(sqlite3.connect(config.cache_database_path)) as dst,
    ):
        src.backup(dst)
        # The cache stores absolute paths, and the metahashes cover them.
        dst.create_function("rehash", 1, lambda h: hashlib.sha256(f"{h}{new}".encode()).hexdigest())
        with dst:
            dst.execute(
                """
                UPDATE releases
                SET source_path = replace(source_path, :old, :new)
                  , cover_image_path = replace(cover_image_path, :old, :new)
                  , metahash = rehash(metahash)
                """,
                {"old": old, "new": new},
            )
            dst.execute(
                "UPDATE tracks SET source_path = replace(source_path, :old, :new), metahash = rehash(metahash)",
                {"old": old, "new": new},
            )
            dst.execute("UPDATE playlists SET cover_path = replace(cover_path, :old, :new)", {"old": old, "new": new})
    return config.music_source_dir


def retry_for_sec(timeout_sec: float) -> Iterator[None]:
    start = time.time()
    while True:
        yield
        time.sleep(0.01)
        if time.time() - start >= timeout_sec:
            break


def read_reference(name: str, home: Path | None = None) -> Any:
    """
    Read a recorded report. The paths of the directory that the scenario ran in are recorded as
    `<home>`, and are replaced with `home`.
    """
    with lzma.open(REFERENCE / f"{name}.json.xz", "rt", encoding="utf-8") as fp:
        text = fp.read()
    if home is not None:
        text = text.replace("<home>", str(home))
    return json.loads(text)


def write_reference(name: str, report: Any, home: Path | None = None) -> None:
    text = json.dumps(report, sort_keys=True)
    if home is not None:
        assert "<home>" not in text
        text = text.replace(str(home), "<home>")
    with lzma.open(REFERENCE / f"{name}.json.xz", "wt", encoding="utf-8") as fp:
        fp.write(text)


def update_reference(name: str, key: str, value: Any) -> None:
    """Record one entry of a report that is recorded by more than one test."""
    with (REFERENCE / f"{name}.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        report = read_reference(name) if (REFERENCE / f"{name}.json.xz").exists() else {}
        report[key] = value
        write_reference(name, report)


def extract_reference(name: str, directory: Path) -> None:
    """Extract a recorded library into a directory, with the mtimes that its files had."""
    with tarfile.open(REFERENCE / f"{name}.tar.xz") as tar:
        tar.extractall(directory, filter="data")


def shared_report(
    tmp_path_factory: pytest.TempPathFactory, worker_id: str, name: str, make: Callable[[Path], Any]
) -> tuple[Path, Any]:
    """
    Make a report that is expensive to make once per test run: the test processes of a parallel run
    share the one that the first of them to get here makes. Returns the directory that `make` worked
    in, and the report that it returned.
    """
    root = tmp_path_factory.getbasetemp()
    if worker_id != "master":
        root = root.parent
    root /= name
    root.mkdir(exist_ok=True)
    with (root / "lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (root / "report.json").exists():
            # Another test process may have failed partway through.
            shutil.rmtree(root / "work", ignore_errors=True)
            (root / "work").mkdir()
            report = make(root / "work")
            with (root / "report.json.tmp").open("w") as fp:
                json.dump(report, fp)
            (root / "report.json.tmp").rename(root / "report.json")
    with (root / "report.json").open() as fp:
        return root / "work", json.load(fp)
