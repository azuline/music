import dataclasses
import hashlib
import multiprocessing
import re
import shutil
import threading
import time
import tomllib
from pathlib import Path
from typing import Any

import pytest

from conftest import (
    CACHE_SCHEMA_PATH,
    TEST_COLLAGE_1,
    TEST_PLAYLIST_1,
    TEST_RELEASE_1,
    TEST_RELEASE_2,
    TEST_RELEASE_3,
    connect,
)
from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.cache import (
    Collage,
    DescriptorEntry,
    GenreEntry,
    LabelEntry,
    Playlist,
    Release,
    Track,
    artist_exists,
    descriptor_exists,
    filter_releases,
    genre_exists,
    get_collage,
    get_collage_releases,
    get_playlist,
    get_playlist_tracks,
    get_release,
    get_release_logtext,
    get_track,
    get_track_logtext,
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
    list_tracks,
    maybe_invalidate_cache_database,
    release_within_collage,
    track_within_playlist,
    track_within_release,
    update_cache,
    update_cache_evict_nonexistent_releases,
    update_cache_for_releases,
    write_lock,
)
from music.common import VERSION, Artist, ArtistMapping
from music.config import Config

STORED_DATA_FILE_REGEX = re.compile(r"^\.rose\.([^.]+)\.toml$")


def test_schema(config: Config) -> None:
    """Test that the schema successfully bootstraps."""
    with CACHE_SCHEMA_PATH.open("rb") as fp:
        schema_hash = hashlib.sha256(fp.read()).hexdigest()
    maybe_invalidate_cache_database(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT schema_hash, config_hash, version FROM _schema_hash")
        row = cursor.fetchone()
        assert row["schema_hash"] == schema_hash
        assert row["config_hash"] is not None
        assert row["version"] == VERSION


def test_migration(config: Config) -> None:
    """Test that "migrating" the database correctly migrates it."""
    config.cache_database_path.unlink()
    with connect(config) as conn:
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
        conn.execute(
            """
            INSERT INTO _schema_hash (schema_hash, config_hash, version)
            VALUES ('haha', 'lala', 'blabla')
            """,
        )

    with CACHE_SCHEMA_PATH.open("rb") as fp:
        latest_schema_hash = hashlib.sha256(fp.read()).hexdigest()
    maybe_invalidate_cache_database(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT schema_hash, config_hash, version FROM _schema_hash")
        row = cursor.fetchone()
        assert row["schema_hash"] == latest_schema_hash
        assert row["config_hash"] is not None
        assert row["version"] == VERSION
        cursor = conn.execute("SELECT COUNT(*) FROM _schema_hash")
        assert cursor.fetchone()[0] == 1


def test_migration_replaces_stale_views(config: Config) -> None:
    """Test that a cache created with an older definition of the views is rebuilt with the current ones."""
    config.cache_database_path.unlink()
    with connect(config) as conn:
        conn.executescript(
            """
            CREATE TABLE releases (id TEXT PRIMARY KEY);
            INSERT INTO releases (id) VALUES ('stale');
            CREATE VIEW releases_view AS SELECT id AS stale_id FROM releases;
            CREATE VIEW tracks_view AS SELECT id AS stale_id FROM releases;
            CREATE TABLE _schema_hash (
                schema_hash TEXT
              , config_hash TEXT
              , version TEXT
              , PRIMARY KEY (schema_hash, config_hash, version)
            );
            INSERT INTO _schema_hash (schema_hash, config_hash, version) VALUES ('haha', 'lala', 'blabla');
            """
        )

    maybe_invalidate_cache_database(config)
    with connect(config) as conn:
        # The stale rows are gone, and the views have the current columns.
        cursor = conn.execute("SELECT id, genres, releaseartist_names, releaseartist_roles FROM releases_view")
        assert cursor.fetchall() == []
        cursor = conn.execute("SELECT id, release_id, trackartist_names, trackartist_roles FROM tracks_view")
        assert cursor.fetchall() == []


def test_releases_view_aggregates_relations(config: Config) -> None:
    """Test that the releases view joins each relation of a release into one delimited column."""
    with connect(config) as conn:
        # Positions are inserted out of order and have gaps, and differ from the alphabetical order.
        # `full` and `other` share values, to check that the relations of one release do not leak
        # into another. `bare` has no relations at all.
        conn.executescript(
            """
            INSERT INTO releases
                   (id     , source_path, added_at, datafile_mtime, title  , releasetype, disctotal, metahash)
            VALUES ('bare' , '/bare'    , '0000'  , '999'         , 'Bare' , 'album'    , 1        , '1')
                 , ('full' , '/full'    , '0000'  , '999'         , 'Full' , 'album'    , 1        , '2')
                 , ('other', '/other'   , '0000'  , '999'         , 'Other', 'album'    , 1        , '3');

            INSERT INTO releases_genres (release_id, genre, position)
            VALUES ('full', 'Techno', 7), ('other', 'Techno', 1), ('full', 'Ambient, Dub', 9), ('full', 'K-Pop', 2);

            INSERT INTO releases_secondary_genres (release_id, genre, position)
            VALUES ('full', 'Electronic', 3), ('other', 'Dance', 1), ('full', 'Pop', 1);

            INSERT INTO releases_descriptors (release_id, descriptor, position)
            VALUES ('full', 'warm', 2), ('other', 'cold', 1), ('full', 'lush', 1);

            INSERT INTO releases_labels (release_id, label, position)
            VALUES ('full', 'Warp', 2), ('other', 'Warp', 1), ('full', 'A Label', 4), ('full', 'Zzz', 1);

            -- An artist can have multiple roles. The names and the roles must stay aligned.
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('full' , 'Zed'   , 'producer', 4)
                 , ('other', 'Zed'   , 'main'    , 1)
                 , ('full' , 'Abel'  , 'guest'   , 6)
                 , ('full' , 'Zed'   , 'main'    , 1)
                 , ('full' , 'Middle', 'main'    , 2);
            """
        )
        cursor = conn.execute(
            """
            SELECT id, genres, secondary_genres, descriptors, labels, releaseartist_names, releaseartist_roles
            FROM releases_view
            ORDER BY id
            """
        )
        assert [tuple(row) for row in cursor] == [
            ("bare", "", "", "", "", "", ""),
            (
                "full",
                "K-Pop ¬ Techno ¬ Ambient, Dub",
                "Pop ¬ Electronic",
                "lush ¬ warm",
                "Zzz ¬ Warp ¬ A Label",
                "Zed ¬ Middle ¬ Zed ¬ Abel",
                "main ¬ main ¬ producer ¬ guest",
            ),
            ("other", "Techno", "Dance", "cold", "Warp", "Zed", "main"),
        ]

        # A lookup of one release returns the same row as the listing.
        cursor = conn.execute("SELECT id, genres, releaseartist_names FROM releases_view WHERE id = 'full'")
        assert [tuple(row) for row in cursor] == [
            ("full", "K-Pop ¬ Techno ¬ Ambient, Dub", "Zed ¬ Middle ¬ Zed ¬ Abel")
        ]

        # The aggregated columns are filterable.
        cursor = conn.execute("SELECT id FROM releases_view WHERE genres = '' OR labels = 'Warp' ORDER BY id")
        assert [row["id"] for row in cursor] == ["bare", "other"]


def test_tracks_view_aggregates_artists(config: Config) -> None:
    """Test that the tracks view joins the artists of a track into delimited columns."""
    with connect(config) as conn:
        conn.executescript(
            """
            INSERT INTO releases
                   (id  , source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('r1', '/r1'      , '0000'  , '999'         , 'R1' , 'album'    , 1        , '1')
                 , ('r2', '/r2'      , '0000'  , '999'         , 'R2' , 'album'    , 1        , '2');

            INSERT INTO tracks
                   (id     , source_path, source_mtime, title  , release_id, tracknumber, tracktotal, discnumber, duration_seconds, needs_tag_flush, has_embedded_art, metahash)
            VALUES ('bare' , '/r1/1'    , '999'       , 'Bare' , 'r1'      , '1'        , 2         , '1'       , 1               , false          , false           , '1')
                 , ('full' , '/r1/2'    , '999'       , 'Full' , 'r1'      , '2'        , 2         , '1'       , 1               , false          , false           , '2')
                 , ('other', '/r2/1'    , '999'       , 'Other', 'r2'      , '1'        , 1         , '1'       , 1               , false          , false           , '3');

            -- The release artists must not show up on the tracks.
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('r1', 'Release Artist', 'main', 1);

            INSERT INTO tracks_artists (track_id, artist, role, position)
            VALUES ('full' , 'Zed'   , 'remixer', 5)
                 , ('other', 'Zed'   , 'main'   , 1)
                 , ('full' , 'Abel'  , 'guest'  , 8)
                 , ('full' , 'Zed'   , 'main'   , 1)
                 , ('full' , 'Middle', 'main'   , 3);
            """
        )
        expected = [
            ("bare", "r1", "", ""),
            ("full", "r1", "Zed ¬ Middle ¬ Zed ¬ Abel", "main ¬ main ¬ remixer ¬ guest"),
            ("other", "r2", "Zed", "main"),
        ]
        columns = "id, release_id, trackartist_names, trackartist_roles"
        cursor = conn.execute(f"SELECT {columns} FROM tracks_view ORDER BY id")
        assert [tuple(row) for row in cursor] == expected

        # Lookups of one track and of the tracks of one release return the same rows as the listing.
        cursor = conn.execute(f"SELECT {columns} FROM tracks_view WHERE id = 'full'")
        assert [tuple(row) for row in cursor] == expected[1:2]
        cursor = conn.execute(f"SELECT {columns} FROM tracks_view WHERE release_id = 'r1' ORDER BY id")
        assert [tuple(row) for row in cursor] == expected[:2]

        # The two views can be joined.
        cursor = conn.execute(
            """
            SELECT t.id, t.trackartist_names, r.releaseartist_names
            FROM tracks_view t
            JOIN releases_view r ON r.id = t.release_id
            WHERE t.id IN ('full', 'other')
            ORDER BY t.id
            """
        )
        assert [tuple(row) for row in cursor] == [
            ("full", "Zed ¬ Middle ¬ Zed ¬ Abel", "Release Artist"),
            ("other", "Zed", ""),
        ]


@pytest.mark.parametrize(
    "query",
    [
        "SELECT * FROM releases_view WHERE id = 'r1'",
        "SELECT * FROM releases_view WHERE id IN ('r1', 'r2')",
        "SELECT * FROM releases_view WHERE source_path = '/r1'",
        "SELECT * FROM tracks_view WHERE id = 't1'",
        "SELECT * FROM tracks_view WHERE id IN ('t1', 't2')",
        "SELECT * FROM tracks_view WHERE release_id = 'r1'",
        "SELECT * FROM tracks_view WHERE release_id IN ('r1', 'r2')",
        "SELECT * FROM tracks_view WHERE source_path = '/r1/1'",
        "SELECT t.*, r.* FROM tracks_view t JOIN releases_view r ON r.id = t.release_id WHERE t.id = 't1'",
        """
        SELECT r.* FROM releases_view r
        JOIN collages_releases cr ON cr.release_id = r.id
        WHERE cr.collage_name = 'c' AND NOT cr.missing
        """,
        """
        SELECT t.* FROM tracks_view t
        JOIN playlists_tracks pt ON pt.track_id = t.id
        WHERE pt.playlist_name = 'p' AND NOT pt.missing
        """,
    ],
)
@pytest.mark.usefixtures("seeded_cache")
def test_views_lookups_do_not_scan_library(config: Config, query: str) -> None:
    """
    Test that a lookup of specific releases or tracks seeks into indexes, instead of reading or
    aggregating the tables of the whole library.
    """
    library_tables = [
        "releases",
        "releases_genres",
        "releases_secondary_genres",
        "releases_descriptors",
        "releases_labels",
        "releases_artists",
        "tracks",
        "tracks_artists",
    ]
    with connect(config) as conn:
        plan = [row["detail"] for row in conn.execute(f"EXPLAIN QUERY PLAN {query}")]

    accesses = [(step.split()[0], step.split()[1]) for step in plan if step.split()[1] in library_tables + ["r", "t"]]
    # Every relation is read, and every read is an index seek.
    assert accesses
    assert [a for a in accesses if a[0] != "SEARCH"] == [], plan
    # Nothing is aggregated up front and then joined against.
    assert [step for step in plan if "MATERIALIZE" in step or "AUTOMATIC" in step] == [], plan
    relations = library_tables[1:6] if "releases_view" in query else []
    relations += ["tracks_artists"] if "tracks_view" in query else []
    assert {table for _, table in accesses} >= set(relations), plan


def _hold_write_lock(config: Config, held: Any) -> None:
    with write_lock(config):
        held.send(True)
        time.sleep(600)


def test_write_lock(config: Config) -> None:
    """Test that the write lock excludes the other threads and processes until it is released."""

    def start_waiter() -> tuple[threading.Thread, threading.Event]:
        acquired = threading.Event()

        def wait_for_lock() -> None:
            with write_lock(config):
                acquired.set()

        thread = threading.Thread(target=wait_for_lock)
        thread.start()
        return thread, acquired

    # The thread that holds the lock can take it again. Another thread waits until the holder has
    # released every one of its acquisitions.
    with write_lock(config):
        with write_lock(config):
            thread, acquired = start_waiter()
            assert not acquired.wait(0.3)
        assert not acquired.wait(0.3)
    assert acquired.wait(30)
    thread.join()

    # Another process excludes us too. The lock of a process that is killed is released: no one is
    # locked out by a crash.
    ctx = multiprocessing.get_context("spawn")
    held, child_held = ctx.Pipe(duplex=False)
    process = ctx.Process(target=_hold_write_lock, args=(config, child_held))
    process.start()
    try:
        assert held.poll(60)
        thread, acquired = start_waiter()
        assert not acquired.wait(0.3)
    finally:
        process.kill()
        process.join()
    assert acquired.wait(30)
    thread.join()

    # And a released lock is free to take.
    with write_lock(config):
        pass


def test_update_cache_all(config: Config) -> None:
    """Test that the update all function works."""
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)

    # Test that we prune deleted releases too.
    with connect(config) as conn:
        conn.execute(
            """
            INSERT INTO releases (id, source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('aaaaaa', '0000-01-01T00:00:00+00:00', '999', 'nonexistent', 'aa', 'unknown', false, '0')
            """
        )

    update_cache(config)

    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 2
        cursor = conn.execute("SELECT COUNT(*) FROM tracks")
        assert cursor.fetchone()[0] == 4


def test_update_cache_multiprocessing(config: Config) -> None:
    """Test that the update all function works."""
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    update_cache_for_releases(config, force_multiprocessing=True)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 2
        cursor = conn.execute("SELECT COUNT(*) FROM tracks")
        assert cursor.fetchone()[0] == 4


def test_update_cache_releases(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])

    # Check that the release directory was given a UUID.
    release_id: str | None = None
    for f in release_dir.iterdir():
        if m := STORED_DATA_FILE_REGEX.match(f.name):
            release_id = m[1]
    assert release_id is not None

    # Assert that the release metadata was read correctly.
    with connect(config) as conn:
        cursor = conn.execute(
            """
            SELECT id, source_path, title, releasetype, releasedate, compositiondate, recordingdate, catalognumber, new
            FROM releases WHERE id = ?
            """,
            (release_id,),
        )
        row = cursor.fetchone()
        assert row["source_path"] == str(release_dir)
        assert row["title"] == "I Love Blackpink"
        assert row["releasetype"] == "album"
        assert row["releasedate"] == "1990-02-05"
        assert row["compositiondate"] is None
        assert row["recordingdate"] is None
        assert row["catalognumber"] is None
        assert row["new"]

        cursor = conn.execute(
            "SELECT genre FROM releases_genres WHERE release_id = ?",
            (release_id,),
        )
        genres = {r["genre"] for r in cursor.fetchall()}
        assert genres == {"K-Pop", "Pop"}

        cursor = conn.execute(
            "SELECT label FROM releases_labels WHERE release_id = ?",
            (release_id,),
        )
        labels = {r["label"] for r in cursor.fetchall()}
        assert labels == {"A Cool Label"}

        cursor = conn.execute(
            "SELECT artist, role FROM releases_artists WHERE release_id = ?",
            (release_id,),
        )
        artists = {(r["artist"], r["role"]) for r in cursor.fetchall()}
        assert artists == {
            ("BLACKPINK", "main"),
        }

        for f in release_dir.iterdir():
            if f.suffix != ".m4a":
                continue

            # Assert that the track metadata was read correctly.
            cursor = conn.execute(
                """
                SELECT
                    id, source_path, title, release_id, tracknumber, discnumber, duration_seconds
                FROM tracks WHERE source_path = ?
                """,
                (str(f),),
            )
            row = cursor.fetchone()
            track_id = row["id"]
            assert row["title"].startswith("Track")
            assert row["release_id"] == release_id
            assert row["tracknumber"] != ""
            assert row["discnumber"] == "1"
            assert row["duration_seconds"] == 2

            cursor = conn.execute(
                "SELECT artist, role FROM tracks_artists WHERE track_id = ?",
                (track_id,),
            )
            artists = {(r["artist"], r["role"]) for r in cursor.fetchall()}
            assert artists == {
                ("BLACKPINK", "main"),
            }


def test_update_cache_releases_uncached_with_existing_id(config: Config) -> None:
    """Test that IDs in filenames are read and preserved."""
    release_dir = config.music_source_dir / TEST_RELEASE_2.name
    shutil.copytree(TEST_RELEASE_2, release_dir)
    update_cache_for_releases(config, [release_dir])

    # Check that the release directory was given a UUID.
    release_id: str | None = None
    for f in release_dir.iterdir():
        if m := STORED_DATA_FILE_REGEX.match(f.name):
            release_id = m[1]
    assert release_id == "ilovecarly"  # Hardcoded ID for testing.


def test_update_cache_releases_preserves_track_ids_across_rebuilds(config: Config) -> None:
    """Test that track IDs are preserved across cache rebuilds."""
    release_dir = config.music_source_dir / TEST_RELEASE_3.name
    shutil.copytree(TEST_RELEASE_3, release_dir)
    update_cache_for_releases(config, [release_dir])
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM tracks")
        first_track_ids = {r["id"] for r in cursor}

    # Nuke the database.
    config.cache_database_path.unlink()
    maybe_invalidate_cache_database(config)

    # Repeat cache population.
    update_cache_for_releases(config, [release_dir])
    with connect(config) as conn:
        cursor = conn.execute("SELECT id FROM tracks")
        second_track_ids = {r["id"] for r in cursor}

    # Assert IDs are equivalent.
    assert first_track_ids == second_track_ids


def test_update_cache_releases_writes_ids_to_tags(config: Config) -> None:
    """Test that track IDs and release IDs are written to files."""
    release_dir = config.music_source_dir / TEST_RELEASE_3.name
    shutil.copytree(TEST_RELEASE_3, release_dir)

    af = AudioTags.from_file(release_dir / "01.m4a")
    assert af.id is None
    assert af.release_id is None
    af = AudioTags.from_file(release_dir / "02.m4a")
    assert af.id is None
    assert af.release_id is None

    update_cache_for_releases(config, [release_dir])

    af = AudioTags.from_file(release_dir / "01.m4a")
    assert af.id is not None
    assert af.release_id is not None
    af = AudioTags.from_file(release_dir / "02.m4a")
    assert af.id is not None
    assert af.release_id is not None


def test_update_cache_releases_already_fully_cached(config: Config) -> None:
    """Test that a fully cached release No Ops when updated again."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    update_cache_for_releases(config, [release_dir])

    # Assert that the release metadata was read correctly.
    with connect(config) as conn:
        cursor = conn.execute(
            "SELECT id, source_path, title, releasetype, releasedate, new FROM releases",
        )
        row = cursor.fetchone()
        assert row["source_path"] == str(release_dir)
        assert row["title"] == "I Love Blackpink"
        assert row["releasetype"] == "album"
        assert row["releasedate"] == "1990-02-05"
        assert row["new"]


def test_update_cache_releases_to_empty_multi_value_tag(config: Config) -> None:
    """Test that 1:many relations are properly emptied when they are updated from something to nothing."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)

    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT EXISTS(SELECT * FROM releases_labels)")
        assert cursor.fetchone()[0]

    for fn in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / fn)
        af.label = []
        af.flush(config)

    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT EXISTS(SELECT * FROM releases_labels)")
        assert not cursor.fetchone()[0]


def test_update_cache_releases_disk_update_to_previously_cached(config: Config) -> None:
    """Test that a cached release is updated after a track updates."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    # I'm too lazy to mutagen update the files, so instead we're going to update the database. And
    # then touch a file to signify that "we modified it."
    with connect(config) as conn:
        conn.execute("UPDATE releases SET title = 'An Uncool Album'")
        (release_dir / "01.m4a").touch()
    update_cache_for_releases(config, [release_dir])

    # Assert that the release metadata was re-read and updated correctly.
    with connect(config) as conn:
        cursor = conn.execute(
            "SELECT id, source_path, title, releasetype, releasedate, new FROM releases",
        )
        row = cursor.fetchone()
        assert row["source_path"] == str(release_dir)
        assert row["title"] == "I Love Blackpink"
        assert row["releasetype"] == "album"
        assert row["releasedate"] == "1990-02-05"
        assert row["new"]


def test_update_cache_releases_disk_update_to_datafile(config: Config) -> None:
    """Test that a cached release is updated after a datafile updates."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    with connect(config) as conn:
        conn.execute("UPDATE releases SET datafile_mtime = '0' AND new = false")
    update_cache_for_releases(config, [release_dir])

    # Assert that the release metadata was re-read and updated correctly.
    with connect(config) as conn:
        cursor = conn.execute("SELECT new, added_at FROM releases")
        row = cursor.fetchone()
        assert row["new"]
        assert row["added_at"]


def test_update_cache_releases_datafile_values_written_by_hand(config: Config) -> None:
    """Test the values of a datafile that TOML reads as other types than the ones that we write."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    [datafile] = release_dir.glob(".rose.*.toml")
    # A rating that is a boolean is a number, and a date that is not in quotes is a string.
    datafile.write_text("new = 0\nfavorite = 1\nrating = true\nadded_at = 2023-10-23T01:02:03-04:00\n")
    update_cache_for_releases(config, [release_dir], force=True)

    with connect(config) as conn:
        row = conn.execute("SELECT new, favorite, rating, added_at FROM releases").fetchone()
        assert tuple(row) == (0, 1, 1, "2023-10-23 01:02:03-04:00")


def test_update_cache_releases_disk_upgrade_old_datafile(config: Config) -> None:
    """Test that a legacy invalid datafile is upgraded on index."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    datafile = release_dir / ".rose.lalala.toml"
    datafile.touch()
    update_cache_for_releases(config, [release_dir])

    # Assert that the release metadata was re-read and updated correctly.
    with connect(config) as conn:
        cursor = conn.execute("SELECT id, new, added_at FROM releases")
        row = cursor.fetchone()
        assert row["id"] == "lalala"
        assert row["new"]
        assert row["added_at"]
    with datafile.open("r") as fp:
        data = fp.read()
        assert "new = true" in data
        assert "added_at = " in data


def test_update_cache_releases_source_path_renamed(config: Config) -> None:
    """Test that a cached release is updated after a directory rename."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    moved_release_dir = config.music_source_dir / "moved lol"
    release_dir.rename(moved_release_dir)
    update_cache_for_releases(config, [moved_release_dir])

    # Assert that the release metadata was re-read and updated correctly.
    with connect(config) as conn:
        cursor = conn.execute(
            "SELECT id, source_path, title, releasetype, releasedate, new FROM releases",
        )
        row = cursor.fetchone()
        assert row["source_path"] == str(moved_release_dir)
        assert row["title"] == "I Love Blackpink"
        assert row["releasetype"] == "album"
        assert row["releasedate"] == "1990-02-05"
        assert row["new"]


def _release_rows(config: Config) -> list[tuple[str, str]]:
    with connect(config) as conn:
        return [(r["id"], r["source_path"]) for r in conn.execute("SELECT id, source_path FROM releases ORDER BY id")]


def _track_rows(config: Config) -> list[tuple[str, str]]:
    with connect(config) as conn:
        return [(r["id"], r["source_path"]) for r in conn.execute("SELECT id, source_path FROM tracks ORDER BY id")]


def test_update_cache_releases_source_path_taken_over(config: Config) -> None:
    """Test that a release can move to a path that the cache still has for another release."""
    dir_a = config.music_source_dir / "a"
    dir_b = config.music_source_dir / "b"
    dir_c = config.music_source_dir / "c"
    shutil.copytree(TEST_RELEASE_1, dir_a)
    shutil.copytree(TEST_RELEASE_3, dir_b)
    update_cache(config)
    (id_a, _), (id_b, _) = sorted(_release_rows(config), key=lambda r: r[1])
    tracks_a = {tid: Path(p).name for tid, p in _track_rows(config) if Path(p).parent == dir_a}
    tracks_b = {tid: Path(p).name for tid, p in _track_rows(config) if Path(p).parent == dir_b}

    def track_rows(paths: dict[Path, dict[str, str]]) -> list[tuple[str, str]]:
        return sorted((tid, str(d / name)) for d, tracks in paths.items() for tid, name in tracks.items())

    # The first release moves away and the second release takes its path. Only the second release
    # is updated, so the cache still has the first release at that path. The second release evicts
    # it.
    dir_a.rename(dir_c)
    dir_b.rename(dir_a)
    update_cache_for_releases(config, [dir_a])
    assert _release_rows(config) == [(id_b, str(dir_a))]
    assert _track_rows(config) == track_rows({dir_a: tracks_b})
    # And the first release comes back once its new path is updated.
    update_cache_for_releases(config, [dir_c])
    assert sorted(_release_rows(config)) == sorted([(id_a, str(dir_c)), (id_b, str(dir_a))])
    assert _track_rows(config) == track_rows({dir_c: tracks_a, dir_a: tracks_b})

    # The two releases swap paths, so that each one moves to the cached path of the other.
    dir_a.rename(dir_b)
    dir_c.rename(dir_a)
    dir_b.rename(dir_c)
    update_cache(config)
    assert sorted(_release_rows(config)) == sorted([(id_a, str(dir_a)), (id_b, str(dir_c))])
    assert _track_rows(config) == track_rows({dir_a: tracks_a, dir_c: tracks_b})


def test_update_cache_releases_multiple_datafiles(config: Config, caplog: pytest.LogCaptureFixture) -> None:
    """Test that the alphanumerically first datafile wins and that the other one is ignored."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    release_id = _release_rows(config)[0][0]
    # Write datafiles that sort before and after the existing one.
    (release_dir / ".rose.zzzz.toml").write_text('new = false\nadded_at = "2020-01-01T00:00:00+00:00"\n')
    update_cache_for_releases(config, [release_dir])
    assert _release_rows(config) == [(release_id, str(release_dir))]
    assert "multiple datafiles" in caplog.text
    assert "ignoring .rose.zzzz.toml" in caplog.text

    (release_dir / ".rose.0000.toml").write_text('new = false\nadded_at = "2020-01-01T00:00:00+00:00"\n')
    update_cache_for_releases(config, [release_dir])
    assert _release_rows(config) == [("0000", str(release_dir))]
    release = get_release(config, "0000")
    assert release is not None
    assert not release.new
    assert len(get_tracks_of_release(config, release)) == 2
    for f in release_dir.glob("*.m4a"):
        assert AudioTags.from_file(f).release_id == "0000"
    # Nothing is deleted.
    assert {f.name for f in release_dir.glob(".rose.*.toml")} == {
        ".rose.0000.toml",
        f".rose.{release_id}.toml",
        ".rose.zzzz.toml",
    }


@pytest.mark.parametrize("winner_first", [True, False])
def test_update_cache_releases_duplicate_release_id(
    config: Config,
    caplog: pytest.LogCaptureFixture,
    winner_first: bool,
) -> None:
    """Test that the alphanumerically first directory wins when two directories share a release ID."""
    winner = config.music_source_dir / "a"
    loser = config.music_source_dir / "b"
    first, second = (winner, loser) if winner_first else (loser, winner)
    shutil.copytree(TEST_RELEASE_1, first)
    update_cache_for_releases(config, [first])
    release_id = _release_rows(config)[0][0]
    # Copying the directory duplicates the release ID and the track IDs.
    shutil.copytree(first, second)
    # And give the loser an extra track with its own ID, which must not leak into the winner.
    shutil.copyfile(TEST_RELEASE_2 / "01.m4a", loser / "03.m4a")

    for release_dirs in [[second], [first], None, [loser, winner], [winner, loser]]:
        caplog.clear()
        update_cache_for_releases(config, release_dirs)
        assert _release_rows(config) == [(release_id, str(winner))]
        assert sorted(p for _, p in _track_rows(config)) == [str(winner / "01.m4a"), str(winner / "02.m4a")]
        if release_dirs is None or loser in release_dirs:
            assert f"Ignoring release directory {loser}" in caplog.text
        assert f"Ignoring release directory {winner}" not in caplog.text
    # The loser is untouched on disk.
    assert sorted(f.name for f in loser.iterdir()) == sorted([*(f.name for f in winner.iterdir()), "03.m4a"])

    # Once the winner is gone, the loser takes over the release ID.
    shutil.rmtree(winner)
    update_cache(config)
    assert _release_rows(config) == [(release_id, str(loser))]
    assert len(_track_rows(config)) == 3


def test_update_cache_releases_duplicate_release_id_from_scratch(config: Config) -> None:
    """Test that duplicate release IDs resolve the same way when nothing is cached yet."""
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / "b")
    update_cache_for_releases(config, [config.music_source_dir / "b"])
    shutil.copytree(config.music_source_dir / "b", config.music_source_dir / "a")
    for release_dirs in [["a", "b"], ["b", "a"]]:
        config.cache_database_path.unlink()
        maybe_invalidate_cache_database(config)
        update_cache_for_releases(config, [config.music_source_dir / d for d in release_dirs])
        assert _release_rows(config) == [("ilovecarly", str(config.music_source_dir / "a"))]
        assert {p for _, p in _track_rows(config)} == {
            str(config.music_source_dir / "a" / "01.m4a"),
            str(config.music_source_dir / "a" / "02.m4a"),
        }


@pytest.mark.parametrize("winner_first", [True, False])
def test_update_cache_releases_duplicate_ids_across_processes(config: Config, winner_first: bool) -> None:
    """Test that duplicate IDs resolve deterministically when the paths are scanned by different processes."""
    winner = config.music_source_dir / "a"
    loser = config.music_source_dir / "b"
    shutil.copytree(TEST_RELEASE_1, winner)
    update_cache_for_releases(config, [winner])
    release_id = _release_rows(config)[0][0]
    shutil.copytree(winner, loser)
    # Two other releases, in different batches, share a track ID.
    track_winner = config.music_source_dir / "c"
    track_loser = config.music_source_dir / "d"
    shutil.copytree(TEST_RELEASE_2, track_winner)
    shutil.copytree(TEST_RELEASE_3, track_loser)
    update_cache_for_releases(config, [track_winner])
    shutil.copyfile(track_winner / "01.m4a", track_loser / "01.m4a")
    track_id = AudioTags.from_file(track_winner / "01.m4a").id
    assert track_id is not None

    fillers = [config.music_source_dir / f"filler {i}" for i in range(98)]
    for f in fillers:
        shutil.copytree(TEST_RELEASE_1, f)
    # 102 directories split into two batches of 52 and 50.
    first, second = ([winner, track_winner], [loser, track_loser])
    if not winner_first:
        first, second = second, first
    release_dirs = [*first, *fillers[:50], *second, *fillers[50:]]

    config.cache_database_path.unlink()
    maybe_invalidate_cache_database(config)
    update_cache_for_releases(config, release_dirs, force_multiprocessing=True)

    assert (release_id, str(winner)) in _release_rows(config)
    assert len(_release_rows(config)) == 101
    track_rows = _track_rows(config)
    assert (track_id, str(track_winner / "01.m4a")) in track_rows
    assert not any(p.startswith(f"{loser}/") for _, p in track_rows)
    assert str(track_loser / "01.m4a") not in [p for _, p in track_rows]
    assert len(track_rows) == 2 + 2 + 1 + 98 * 2


def test_update_cache_releases_duplicate_track_id_same_release(
    config: Config,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Test that the alphanumerically first file wins when two files in a release share a track ID."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    track_id = AudioTags.from_file(release_dir / "02.m4a").id
    assert track_id is not None

    # A copy that sorts after the original is ignored.
    shutil.copyfile(release_dir / "02.m4a", release_dir / "03.m4a")
    update_cache_for_releases(config, [release_dir])
    assert (track_id, str(release_dir / "02.m4a")) in _track_rows(config)
    assert len(_track_rows(config)) == 2
    assert f"Ignoring track {release_dir / '03.m4a'}: its track ID {track_id} is already used by" in caplog.text
    track = get_track(config, track_id)
    assert track is not None
    assert track.tracktotal == 2

    # A copy that sorts before the original takes over the ID.
    caplog.clear()
    shutil.copyfile(release_dir / "02.m4a", release_dir / "00.m4a")
    update_cache_for_releases(config, [release_dir])
    assert (track_id, str(release_dir / "00.m4a")) in _track_rows(config)
    assert len(_track_rows(config)) == 2
    assert f"Ignoring track {release_dir / '02.m4a'}" in caplog.text
    assert f"Ignoring track {release_dir / '03.m4a'}" in caplog.text

    # And the result is the same when rebuilding from scratch.
    for force in [True, False]:
        if not force:
            config.cache_database_path.unlink()
            maybe_invalidate_cache_database(config)
        update_cache_for_releases(config, [release_dir], force=force)
        assert (track_id, str(release_dir / "00.m4a")) in _track_rows(config)
        assert len(_track_rows(config)) == 2
    # Nothing is deleted.
    assert {f.name for f in release_dir.glob("*.m4a")} == {"00.m4a", "01.m4a", "02.m4a", "03.m4a"}


@pytest.mark.parametrize("winner_first", [True, False])
def test_update_cache_releases_duplicate_track_id_across_releases(
    config: Config,
    caplog: pytest.LogCaptureFixture,
    winner_first: bool,
) -> None:
    """Test that the alphanumerically first file wins when files in two releases share a track ID."""
    winner_dir = config.music_source_dir / "a"
    loser_dir = config.music_source_dir / "b"
    first, second = (winner_dir, loser_dir) if winner_first else (loser_dir, winner_dir)
    shutil.copytree(TEST_RELEASE_1, first)
    shutil.copytree(TEST_RELEASE_3, second)
    update_cache_for_releases(config, [first, second])
    track_id = AudioTags.from_file(first / "01.m4a").id
    assert track_id is not None
    # 09.m4a is a new file in the second release with the track ID of a track in the first release.
    shutil.copyfile(first / "01.m4a", second / "09.m4a")
    winner = winner_dir / ("01.m4a" if winner_first else "09.m4a")
    loser = loser_dir / ("09.m4a" if winner_first else "01.m4a")

    def check(loser_rescanned: bool = True) -> None:
        track_rows = _track_rows(config)
        assert (track_id, str(winner)) in track_rows
        assert str(loser) not in [p for _, p in track_rows]
        assert len(track_rows) == 4
        # The ignored track does not count towards its release's track total. The track total is
        # only recomputed once the release that lost the track is rescanned.
        if not loser_rescanned:
            return
        tracktotals = {winner_dir: 2, loser_dir: 2} if winner_first else {winner_dir: 3, loser_dir: 1}
        for t in list_tracks(config):
            assert t.tracktotal == tracktotals[t.release.source_path]

    for release_dirs in [[second], [first], None, [loser_dir, winner_dir], [winner_dir, loser_dir]]:
        caplog.clear()
        update_cache_for_releases(config, release_dirs)
        check(loser_rescanned=release_dirs != [winner_dir])
        if release_dirs is None or loser_dir in release_dirs:
            assert f"Ignoring track {loser}: its track ID {track_id} is already used by {winner}" in caplog.text

    for release_dirs in [[loser_dir, winner_dir], [winner_dir, loser_dir]]:
        config.cache_database_path.unlink()
        maybe_invalidate_cache_database(config)
        update_cache_for_releases(config, release_dirs)
        check()
    assert loser.is_file()


def test_update_cache_releases_duplicate_release_id_holder_changes_id(config: Config) -> None:
    """Test that a directory that no longer selects a release ID does not keep other directories off of it."""
    holder = config.music_source_dir / "a"
    other = config.music_source_dir / "b"
    shutil.copytree(TEST_RELEASE_2, holder)
    shutil.copytree(TEST_RELEASE_3, other)
    (other / ".rose.ilovecarly.toml").write_text('new = false\nadded_at = "2020-01-01T00:00:00+00:00"\n')
    update_cache(config)
    assert _release_rows(config) == [("ilovecarly", str(holder))]

    # The holder gains a datafile that sorts before its old one, so it moves to a new release ID. The
    # old datafile is still on disk, but ignored, so the other directory takes the old ID.
    (holder / ".rose.0000.toml").write_text('new = false\nadded_at = "2020-01-01T00:00:00+00:00"\n')
    update_cache(config)
    assert _release_rows(config) == [("0000", str(holder)), ("ilovecarly", str(other))]
    assert (holder / ".rose.ilovecarly.toml").is_file()


def test_update_cache_releases_duplicate_release_id_won_by_cached_directory(config: Config) -> None:
    """Test that a directory cached under another release ID can win a duplicated release ID."""
    winner = config.music_source_dir / "a"
    loser = config.music_source_dir / "b"
    shutil.copytree(TEST_RELEASE_3, winner)
    shutil.copytree(TEST_RELEASE_2, loser)
    (winner / ".rose.0000.toml").write_text('new = false\nadded_at = "2020-01-01T00:00:00+00:00"\n')
    update_cache(config)
    assert _release_rows(config) == [("0000", str(winner)), ("ilovecarly", str(loser))]

    # The first directory's datafile is replaced with one that has the second directory's ID.
    (winner / ".rose.0000.toml").rename(winner / ".rose.ilovecarly.toml")
    update_cache(config)
    assert _release_rows(config) == [("ilovecarly", str(winner))]


def test_update_cache_releases_duplicate_track_id_holder_changes_id(config: Config) -> None:
    """Test that a file that no longer has a track ID does not keep other files off of it."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    track_id = AudioTags.from_file(release_dir / "01.m4a").id
    assert track_id is not None

    # 03.m4a keeps the track ID, while 01.m4a is given a new one.
    shutil.copyfile(release_dir / "01.m4a", release_dir / "03.m4a")
    af = AudioTags.from_file(release_dir / "01.m4a")
    af.id = "0000"
    af.flush(config)
    update_cache_for_releases(config, [release_dir])
    track_rows = _track_rows(config)
    assert ("0000", str(release_dir / "01.m4a")) in track_rows
    assert (track_id, str(release_dir / "03.m4a")) in track_rows
    assert len(track_rows) == 3


def test_update_cache_releases_delete_nonexistent(config: Config) -> None:
    """Test that deleted releases that are no longer on disk are cleared from cache."""
    with connect(config) as conn:
        conn.execute(
            """
            INSERT INTO releases (id, source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('aaaaaa', '0000-01-01T00:00:00+00:00', '999', 'nonexistent', 'aa', 'unknown', false, '0')
            """
        )
    update_cache_evict_nonexistent_releases(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0


def test_update_cache_releases_skips_empty_directory(config: Config) -> None:
    """Test that an directory with no audio files is skipped."""
    rd = config.music_source_dir / "lalala"
    rd.mkdir()
    (rd / "ignoreme.file").touch()
    update_cache_for_releases(config, [rd])
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0


def test_update_cache_releases_uncaches_empty_directory(config: Config) -> None:
    """Test that a previously-cached directory with no audio files now is cleared from cache."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache_for_releases(config, [release_dir])
    shutil.rmtree(release_dir)
    release_dir.mkdir()
    update_cache_for_releases(config, [release_dir])
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0


def test_update_cache_releases_evicts_relations(config: Config) -> None:
    """
    Test that related entities (artist, genre, label) that have been removed from the tags are
    properly evicted from the cache on update.
    """
    release_dir = config.music_source_dir / TEST_RELEASE_2.name
    shutil.copytree(TEST_RELEASE_2, release_dir)
    # Initial cache population.
    update_cache_for_releases(config, [release_dir])
    # Pretend that we have more artists in the cache.
    with connect(config) as conn:
        conn.execute(
            """
            INSERT INTO releases_genres (release_id, genre, position)
            VALUES ('ilovecarly', 'lalala', 2)
            """,
        )
        conn.execute(
            """
            INSERT INTO releases_labels (release_id, label, position)
            VALUES ('ilovecarly', 'lalala', 1)
            """,
        )
        conn.execute(
            """
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('ilovecarly', 'lalala', 'main', 1)
            """,
        )
        conn.execute(
            """
            INSERT INTO tracks_artists (track_id, artist, role, position)
            SELECT id, 'lalala', 'main', 1 FROM tracks
            """,
        )
    # Second cache refresh.
    update_cache_for_releases(config, [release_dir], force=True)
    # Assert that all of the above were evicted.
    with connect(config) as conn:
        cursor = conn.execute("SELECT EXISTS (SELECT * FROM releases_genres WHERE genre = 'lalala')")
        assert not cursor.fetchone()[0]
        cursor = conn.execute("SELECT EXISTS (SELECT * FROM releases_labels WHERE label = 'lalala')")
        assert not cursor.fetchone()[0]
        cursor = conn.execute("SELECT EXISTS (SELECT * FROM releases_artists WHERE artist = 'lalala')")
        assert not cursor.fetchone()[0]
        cursor = conn.execute("SELECT EXISTS (SELECT * FROM tracks_artists WHERE artist = 'lalala')")
        assert not cursor.fetchone()[0]


def test_update_cache_releases_ignores_directories(config: Config) -> None:
    """Test that the ignore_release_directories configuration value works."""
    config = dataclasses.replace(config, ignore_release_directories=["lalala"])
    release_dir = config.music_source_dir / "lalala"
    shutil.copytree(TEST_RELEASE_1, release_dir)

    # Test that both arg+no-arg ignore the directory.
    update_cache_for_releases(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0

    update_cache_for_releases(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0


def test_update_cache_releases_notices_deleted_track(config: Config) -> None:
    """Test that we notice when a track is deleted."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)

    (release_dir / "02.m4a").unlink()
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM tracks")
        assert cursor.fetchone()[0] == 1


def test_update_cache_releases_ignores_partially_written_directory(config: Config) -> None:
    """Test that a partially-written cached release is ignored."""
    # 1. Write the directory and index it. This should give it IDs and shit.
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)

    # 2. Move the directory and "remove" the ID file.
    renamed_release_dir = config.music_source_dir / "lalala"
    release_dir.rename(renamed_release_dir)
    datafile = next(f for f in renamed_release_dir.iterdir() if f.stem.startswith(".rose"))
    tmpfile = datafile.with_name("tmp")
    datafile.rename(tmpfile)

    # 3. Re-update cache. We should see an empty cache now.
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0

    # 4. Put the datafile back. We should now see the release cache again properly.
    datafile.with_name("tmp").rename(datafile)
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 1

    # 5. Rename and remove the ID file again. We should see an empty cache again.
    release_dir = renamed_release_dir
    renamed_release_dir = config.music_source_dir / "bahaha"
    release_dir.rename(renamed_release_dir)
    next(f for f in renamed_release_dir.iterdir() if f.stem.startswith(".rose")).unlink()
    update_cache(config)
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 0

    # 6. Run with force=True. This should index the directory and make a new .rose.toml file.
    update_cache(config, force=True)
    assert (renamed_release_dir / datafile.name).is_file()
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM releases")
        assert cursor.fetchone()[0] == 1


def test_update_cache_does_not_rename_source_files(config: Config) -> None:
    """Test that the cache update never renames source files, even if rename_source_files is on."""
    config = dataclasses.replace(config, rename_source_files=True)
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)
    update_cache(config, force=True)

    assert [p for p in config.music_source_dir.iterdir() if not p.name.startswith("!")] == [release_dir]
    assert {f.name for f in release_dir.iterdir() if f.suffix == ".m4a"} == {"01.m4a", "02.m4a"}
    with connect(config) as conn:
        cursor = conn.execute("SELECT source_path FROM tracks")
        assert {Path(r[0]) for r in cursor} == {release_dir / "01.m4a", release_dir / "02.m4a"}


def test_update_cache_add_cover_art(config: Config) -> None:
    """
    Test that adding a cover art (i.e. modifying release w/out modifying tracks) does not affect
    the tracks.
    """
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    update_cache(config)
    expected_dir = config.music_source_dir / TEST_RELEASE_1.name

    (expected_dir / "cover.jpg").touch()
    update_cache(config)

    with connect(config) as conn:
        cursor = conn.execute("SELECT source_path, cover_image_path FROM releases")
        row = cursor.fetchone()
        assert Path(row["source_path"]) == expected_dir
        assert Path(row["cover_image_path"]) == expected_dir / "cover.jpg"
        cursor = conn.execute("SELECT source_path FROM tracks")
        assert {Path(r[0]) for r in cursor} == {
            expected_dir / "01.m4a",
            expected_dir / "02.m4a",
        }


def test_update_cache_releases_updates_full_text_search(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)

    update_cache_for_releases(config, [release_dir])
    with connect(config) as conn:
        cursor = conn.execute(
            """
            SELECT rowid, * FROM rules_engine_fts
            """
        )
        cursor = conn.execute(
            """
            SELECT rowid, * FROM tracks
            """
        )
    with connect(config) as conn:
        cursor = conn.execute(
            """
            SELECT t.source_path
            FROM rules_engine_fts s
            JOIN tracks t ON t.rowid = s.rowid
            WHERE s.tracktitle MATCH 'r a c k'
            """
        )
        fnames = {Path(r["source_path"]) for r in cursor}
        assert fnames == {
            release_dir / "01.m4a",
            release_dir / "02.m4a",
        }

    # And then test the DELETE+INSERT behavior. And that the query still works.
    update_cache_for_releases(config, [release_dir], force=True)
    with connect(config) as conn:
        cursor = conn.execute(
            """
            SELECT t.source_path
            FROM rules_engine_fts s
            JOIN tracks t ON t.rowid = s.rowid
            WHERE s.tracktitle MATCH 'r a c k'
            """
        )
        fnames = {Path(r["source_path"]) for r in cursor}
        assert fnames == {
            release_dir / "01.m4a",
            release_dir / "02.m4a",
        }


def test_update_cache_releases_new_directory_same_path(config: Config) -> None:
    """If a previous release is replaced by a new release with the same path, avoid a source_path unique conflict."""
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    update_cache(config)
    shutil.rmtree(release_dir)
    shutil.copytree(TEST_RELEASE_2, release_dir)
    # Should not error.
    update_cache(config)


def test_update_cache_collages(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    update_cache(config)

    # Assert that the collage metadata was read correctly.
    with connect(config) as conn:
        cursor = conn.execute("SELECT name, source_mtime FROM collages")
        rows = cursor.fetchall()
        assert len(rows) == 1
        row = rows[0]
        assert row["name"] == "Rose Gold"
        assert row["source_mtime"]

        cursor = conn.execute("SELECT collage_name, release_id, position FROM collages_releases WHERE NOT missing")
        rows = cursor.fetchall()
        assert len(rows) == 1
        row = rows[0]
        assert row["collage_name"] == "Rose Gold"
        assert row["release_id"] == "ilovecarly"
        assert row["position"] == 1


def test_update_cache_collages_missing_release_id(config: Config) -> None:
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    update_cache(config)

    # Assert that the releases in the collage were read as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM collages_releases WHERE missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to set the releases missing.
    with (config.music_source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len(data["releases"]) == 2
    assert len([r for r in data["releases"] if r["missing"]]) == 2

    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, config.music_source_dir / TEST_RELEASE_3.name)
    update_cache(config)

    # Assert that the releases in the collage were unflagged as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM collages_releases WHERE NOT missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to remove the missing flag.
    with (config.music_source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len([r for r in data["releases"] if "missing" not in r]) == 2


def test_update_cache_collages_missing_release_id_multiprocessing(config: Config) -> None:
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    update_cache(config)

    # Assert that the releases in the collage were read as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM collages_releases WHERE missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to set the releases missing.
    with (config.music_source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len(data["releases"]) == 2
    assert len([r for r in data["releases"] if r["missing"]]) == 2

    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, config.music_source_dir / TEST_RELEASE_3.name)
    update_cache(config, force_multiprocessing=True)

    # Assert that the releases in the collage were unflagged as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM collages_releases WHERE NOT missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to remove the missing flag.
    with (config.music_source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len([r for r in data["releases"] if "missing" not in r]) == 2


def test_update_cache_collages_on_release_rename(config: Config) -> None:
    """
    Test that a renamed release source directory does not remove the release from any collages. This
    can occur because the rename operation is executed in SQL as release deletion followed by
    release creation.
    """
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, config.music_source_dir / TEST_RELEASE_3.name)
    update_cache(config)

    (config.music_source_dir / TEST_RELEASE_2.name).rename(config.music_source_dir / "lalala")
    update_cache(config)

    with connect(config) as conn:
        cursor = conn.execute("SELECT collage_name, release_id, position FROM collages_releases")
        rows = [dict(r) for r in cursor]
        assert rows == [
            {"collage_name": "Rose Gold", "release_id": "ilovecarly", "position": 1},
            {"collage_name": "Rose Gold", "release_id": "ilovenewjeans", "position": 2},
        ]

    # Assert that source file was not updated to remove the release.
    with (config.music_source_dir / "!collages" / "Rose Gold.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert not [r for r in data["releases"] if "missing" in r]
    assert len(data["releases"]) == 2


def test_update_cache_playlists(config: Config) -> None:
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_PLAYLIST_1, config.music_source_dir / "!playlists")
    update_cache(config)

    # Assert that the playlist metadata was read correctly.
    with connect(config) as conn:
        cursor = conn.execute("SELECT name, source_mtime, cover_path FROM playlists")
        rows = cursor.fetchall()
        assert len(rows) == 1
        row = rows[0]
        assert row["name"] == "Lala Lisa"
        assert row["source_mtime"] is not None
        assert row["cover_path"] == str(config.music_source_dir / "!playlists" / "Lala Lisa.jpg")

        cursor = conn.execute("SELECT playlist_name, track_id, position FROM playlists_tracks ORDER BY position")
        assert [dict(r) for r in cursor] == [
            {"playlist_name": "Lala Lisa", "track_id": "iloveloona", "position": 1},
            {"playlist_name": "Lala Lisa", "track_id": "ilovetwice", "position": 2},
        ]


def test_update_cache_playlists_missing_track_id(config: Config) -> None:
    shutil.copytree(TEST_PLAYLIST_1, config.music_source_dir / "!playlists")
    update_cache(config)

    # Assert that the tracks in the playlist were read as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM playlists_tracks WHERE missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to set the tracks missing.
    with (config.music_source_dir / "!playlists" / "Lala Lisa.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len(data["tracks"]) == 2
    assert len([r for r in data["tracks"] if r["missing"]]) == 2

    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    update_cache(config)

    # Assert that the tracks in the playlist were unflagged as missing.
    with connect(config) as conn:
        cursor = conn.execute("SELECT COUNT(*) FROM playlists_tracks WHERE NOT missing")
        assert cursor.fetchone()[0] == 2
    # Assert that source file was updated to remove the missing flag.
    with (config.music_source_dir / "!playlists" / "Lala Lisa.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert len([r for r in data["tracks"] if "missing" not in r]) == 2


@pytest.mark.parametrize("multiprocessing", [True, False])
def test_update_releases_updates_collages_description_meta(config: Config, multiprocessing: bool) -> None:
    shutil.copytree(TEST_RELEASE_1, config.music_source_dir / TEST_RELEASE_1.name)
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_RELEASE_3, config.music_source_dir / TEST_RELEASE_3.name)
    shutil.copytree(TEST_COLLAGE_1, config.music_source_dir / "!collages")
    cpath = config.music_source_dir / "!collages" / "Rose Gold.toml"

    # First cache update: releases are inserted, collage is new. This should update the collage
    # TOML.
    update_cache(config)
    with cpath.open("r") as fp:
        cfg = fp.read()
        assert (
            cfg
            == """\
releases = [
    { uuid = "ilovecarly", description_meta = "[1990-02-05] Carly Rae Jepsen - I Love Carly" },
    { uuid = "ilovenewjeans", description_meta = "[1990-02-05] NewJeans - I Love NewJeans" },
]
"""
        )

    # Now prep for the second update. Reset the TOML to have garbage again, and update the database
    # such that the virtual dirnames are also incorrect.
    with cpath.open("w") as fp:
        fp.write(
            """\
[[releases]]
uuid = "ilovecarly"
description_meta = "lalala"
[[releases]]
uuid = "ilovenewjeans"
description_meta = "hahaha"
"""
        )

    # Second cache update: releases exist, collages exist, release is "updated." This should also
    # trigger a metadata update.
    update_cache_for_releases(config, force=True, force_multiprocessing=multiprocessing)
    with cpath.open("r") as fp:
        cfg = fp.read()
        assert (
            cfg
            == """\
releases = [
    { uuid = "ilovecarly", description_meta = "[1990-02-05] Carly Rae Jepsen - I Love Carly" },
    { uuid = "ilovenewjeans", description_meta = "[1990-02-05] NewJeans - I Love NewJeans" },
]
"""
        )


@pytest.mark.parametrize("multiprocessing", [True, False])
def test_update_tracks_updates_playlists_description_meta(config: Config, multiprocessing: bool) -> None:
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    shutil.copytree(TEST_PLAYLIST_1, config.music_source_dir / "!playlists")
    ppath = config.music_source_dir / "!playlists" / "Lala Lisa.toml"

    # First cache update: tracks are inserted, playlist is new. This should update the playlist
    # TOML.
    update_cache(config)
    with ppath.open("r") as fp:
        cfg = fp.read()
        assert (
            cfg
            == """\
tracks = [
    { uuid = "iloveloona", description_meta = "[1990-02-05] Carly Rae Jepsen - Track 1" },
    { uuid = "ilovetwice", description_meta = "[1990-02-05] Carly Rae Jepsen - Track 2" },
]
"""
        )

    # Now prep for the second update. Reset the TOML to have garbage again, and update the database
    # such that the virtual filenames are also incorrect.
    with ppath.open("w") as fp:
        fp.write(
            """\
[[tracks]]
uuid = "iloveloona"
description_meta = "lalala"
[[tracks]]
uuid = "ilovetwice"
description_meta = "hahaha"
"""
        )

    # Second cache update: tracks exist, playlists exist, track is "updated." This should also
    # trigger a metadata update.
    update_cache_for_releases(config, force=True, force_multiprocessing=multiprocessing)
    with ppath.open("r") as fp:
        cfg = fp.read()
        assert (
            cfg
            == """\
tracks = [
    { uuid = "iloveloona", description_meta = "[1990-02-05] Carly Rae Jepsen - Track 1" },
    { uuid = "ilovetwice", description_meta = "[1990-02-05] Carly Rae Jepsen - Track 2" },
]
"""
        )


def test_update_cache_playlists_on_release_rename(config: Config) -> None:
    """
    Test that a renamed release source directory does not remove any of its tracks any playlists.
    This can occur because when a release is renamed, we remove all tracks from the database and
    then reinsert them.
    """
    shutil.copytree(TEST_PLAYLIST_1, config.music_source_dir / "!playlists")
    shutil.copytree(TEST_RELEASE_2, config.music_source_dir / TEST_RELEASE_2.name)
    update_cache(config)

    (config.music_source_dir / TEST_RELEASE_2.name).rename(config.music_source_dir / "lalala")
    update_cache(config)

    with connect(config) as conn:
        cursor = conn.execute("SELECT playlist_name, track_id, position FROM playlists_tracks")
        rows = [dict(r) for r in cursor]
        assert rows == [
            {"playlist_name": "Lala Lisa", "track_id": "iloveloona", "position": 1},
            {"playlist_name": "Lala Lisa", "track_id": "ilovetwice", "position": 2},
        ]

    # Assert that source file was not updated to remove the track.
    with (config.music_source_dir / "!playlists" / "Lala Lisa.toml").open("rb") as fp:
        data = tomllib.load(fp)
    assert not [t for t in data["tracks"] if "missing" in t]
    assert len(data["tracks"]) == 2


@pytest.mark.usefixtures("seeded_cache")
def test_list_releases(config: Config) -> None:
    expected = [
        Release(
            datafile_mtime="999",
            id="r1",
            source_path=Path(config.music_source_dir / "r1"),
            cover_image_path=None,
            added_at="0000-01-01T00:00:00+00:00",
            releasetitle="Release 1",
            releasetype="album",
            compositiondate=None,
            recordingdate=None,
            catalognumber=None,
            media=None,
            releasedate=MusicDate(2023),
            disctotal=1,
            new=False,
            favorite=True,
            rating=None,
            genres=["Techno", "Deep House"],
            parent_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
            ],
            originaldate=None,
            edition=None,
            secondary_genres=["Rominimal", "Ambient"],
            parent_secondary_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
                "Tech House",
            ],
            descriptors=["Warm", "Hot"],
            labels=["Silk Music"],
            releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
        ),
        Release(
            datafile_mtime="999",
            id="r2",
            source_path=Path(config.music_source_dir / "r2"),
            cover_image_path=Path(config.music_source_dir / "r2" / "cover.jpg"),
            added_at="0000-01-01T00:00:00+00:00",
            releasetitle="Release 2",
            releasetype="album",
            releasedate=MusicDate(2021),
            compositiondate=None,
            recordingdate=None,
            catalognumber="DG-001",
            media="CD",
            disctotal=1,
            new=True,
            favorite=False,
            rating=None,
            genres=["Modern Classical"],
            parent_genres=["Classical Music", "Western Classical Music"],
            labels=["Native State"],
            originaldate=MusicDate(2019),
            edition="Deluxe",
            secondary_genres=["Orchestral Music"],
            parent_secondary_genres=[
                "Classical Music",
                "Western Classical Music",
            ],
            descriptors=["Wet"],
            releaseartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
            metahash="2",
        ),
        Release(
            datafile_mtime="999",
            id="r3",
            source_path=Path(config.music_source_dir / "r3"),
            cover_image_path=None,
            added_at="0000-01-01T00:00:00+00:00",
            releasetitle="Release 3",
            releasetype="album",
            releasedate=MusicDate(2021, 4, 20),
            compositiondate=MusicDate(1780),
            recordingdate=MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16)),
            catalognumber="DG-002",
            media=None,
            disctotal=1,
            new=False,
            favorite=False,
            rating=None,
            genres=[],
            parent_genres=[],
            labels=[],
            originaldate=None,
            edition=None,
            secondary_genres=[],
            parent_secondary_genres=[],
            descriptors=[],
            releaseartists=ArtistMapping(),
            metahash="3",
        ),
        Release(
            datafile_mtime="999",
            id="r4",
            source_path=Path(config.music_source_dir / "r4"),
            cover_image_path=None,
            added_at="0000-01-01T00:00:00+00:00",
            releasetitle="Release 4",
            releasetype="loosetrack",
            releasedate=MusicDate(2021, 4, 20),
            compositiondate=MusicDate(1780),
            recordingdate=None,
            catalognumber="DG-002",
            media=None,
            disctotal=1,
            new=False,
            favorite=False,
            rating=None,
            genres=[],
            parent_genres=[],
            labels=[],
            originaldate=None,
            edition=None,
            secondary_genres=[],
            parent_secondary_genres=[],
            descriptors=[],
            releaseartists=ArtistMapping(),
            metahash="4",
        ),
    ]

    assert list_releases(config) == expected
    assert list_releases(config, ["r1"]) == expected[:1]


@pytest.mark.usefixtures("seeded_cache")
def test_get_release_and_associated_tracks(config: Config) -> None:
    release = get_release(config, "r1")
    assert release is not None
    assert release == Release(
        datafile_mtime="999",
        id="r1",
        source_path=Path(config.music_source_dir / "r1"),
        cover_image_path=None,
        added_at="0000-01-01T00:00:00+00:00",
        releasetitle="Release 1",
        releasetype="album",
        releasedate=MusicDate(2023),
        compositiondate=None,
        recordingdate=None,
        catalognumber=None,
        media=None,
        disctotal=1,
        new=False,
        favorite=True,
        rating=None,
        genres=["Techno", "Deep House"],
        parent_genres=[
            "Dance",
            "Electronic",
            "Electronic Dance Music",
            "House",
        ],
        labels=["Silk Music"],
        originaldate=None,
        edition=None,
        secondary_genres=["Rominimal", "Ambient"],
        parent_secondary_genres=[
            "Dance",
            "Electronic",
            "Electronic Dance Music",
            "House",
            "Tech House",
        ],
        descriptors=["Warm", "Hot"],
        releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
        metahash="1",
    )

    expected_tracks = [
        Track(
            id="t1",
            source_path=config.music_source_dir / "r1" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=2,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
            release=release,
        ),
        Track(
            id="t2",
            source_path=config.music_source_dir / "r1" / "02.m4a",
            source_mtime="999",
            tracktitle="Track 2",
            tracknumber="02",
            tracktotal=2,
            discnumber="01",
            duration_seconds=240,
            trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="2",
            release=release,
        ),
    ]

    assert get_tracks_of_release(config, release) == expected_tracks
    assert get_tracks_of_releases(config, [release]) == [(release, expected_tracks)]


@pytest.mark.usefixtures("seeded_cache")
def test_get_release_applies_artist_aliases(config: Config) -> None:
    config = dataclasses.replace(
        config,
        artist_aliases_map={"Hype Boy": ["Bass Man"], "Bubble Gum": ["Hype Boy"]},
        artist_aliases_parents_map={"Bass Man": ["Hype Boy"], "Hype Boy": ["Bubble Gum"]},
    )
    release = get_release(config, "r1")
    assert release is not None
    assert release.releaseartists == ArtistMapping(
        main=[
            Artist("Techno Man"),
            Artist("Bass Man"),
            Artist("Hype Boy", True),
            Artist("Bubble Gum", True),
        ],
    )
    tracks = get_tracks_of_release(config, release)
    for t in tracks:
        assert t.trackartists == ArtistMapping(
            main=[
                Artist("Techno Man"),
                Artist("Bass Man"),
                Artist("Hype Boy", True),
                Artist("Bubble Gum", True),
            ],
        )


@pytest.mark.usefixtures("seeded_cache")
def test_get_release_logtext(config: Config) -> None:
    assert get_release_logtext(config, "r1") == "Techno Man & Bass Man - 2023. Release 1"


@pytest.mark.usefixtures("seeded_cache")
def test_list_tracks(config: Config) -> None:
    expected = [
        Track(
            id="t1",
            source_path=config.music_source_dir / "r1" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=2,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
            release=Release(
                datafile_mtime="999",
                id="r1",
                source_path=Path(config.music_source_dir / "r1"),
                cover_image_path=None,
                added_at="0000-01-01T00:00:00+00:00",
                releasetitle="Release 1",
                releasetype="album",
                releasedate=MusicDate(2023),
                compositiondate=None,
                recordingdate=None,
                catalognumber=None,
                media=None,
                disctotal=1,
                new=False,
                favorite=True,
                rating=None,
                genres=["Techno", "Deep House"],
                parent_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                ],
                labels=["Silk Music"],
                originaldate=None,
                edition=None,
                secondary_genres=["Rominimal", "Ambient"],
                parent_secondary_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                    "Tech House",
                ],
                descriptors=["Warm", "Hot"],
                releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
                metahash="1",
            ),
        ),
        Track(
            id="t2",
            source_path=config.music_source_dir / "r1" / "02.m4a",
            source_mtime="999",
            tracktitle="Track 2",
            tracknumber="02",
            tracktotal=2,
            discnumber="01",
            duration_seconds=240,
            trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="2",
            release=Release(
                datafile_mtime="999",
                id="r1",
                source_path=Path(config.music_source_dir / "r1"),
                cover_image_path=None,
                added_at="0000-01-01T00:00:00+00:00",
                releasetitle="Release 1",
                releasetype="album",
                releasedate=MusicDate(2023),
                compositiondate=None,
                recordingdate=None,
                catalognumber=None,
                media=None,
                disctotal=1,
                new=False,
                favorite=True,
                rating=None,
                genres=["Techno", "Deep House"],
                parent_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                ],
                labels=["Silk Music"],
                originaldate=None,
                edition=None,
                secondary_genres=["Rominimal", "Ambient"],
                parent_secondary_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                    "Tech House",
                ],
                descriptors=["Warm", "Hot"],
                releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
                metahash="1",
            ),
        ),
        Track(
            id="t3",
            source_path=config.music_source_dir / "r2" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=1,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
            metahash="3",
            release=Release(
                id="r2",
                source_path=config.music_source_dir / "r2",
                cover_image_path=config.music_source_dir / "r2" / "cover.jpg",
                added_at="0000-01-01T00:00:00+00:00",
                datafile_mtime="999",
                releasetitle="Release 2",
                releasetype="album",
                releasedate=MusicDate(2021),
                compositiondate=None,
                recordingdate=None,
                catalognumber="DG-001",
                media="CD",
                new=True,
                favorite=False,
                rating=None,
                disctotal=1,
                genres=["Modern Classical"],
                parent_genres=["Classical Music", "Western Classical Music"],
                labels=["Native State"],
                originaldate=MusicDate(2019),
                edition="Deluxe",
                secondary_genres=["Orchestral Music"],
                parent_secondary_genres=[
                    "Classical Music",
                    "Western Classical Music",
                ],
                descriptors=["Wet"],
                releaseartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
                metahash="2",
            ),
        ),
        Track(
            id="t4",
            source_path=config.music_source_dir / "r3" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=1,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(),
            metahash="4",
            release=Release(
                id="r3",
                source_path=config.music_source_dir / "r3",
                cover_image_path=None,
                added_at="0000-01-01T00:00:00+00:00",
                datafile_mtime="999",
                releasetitle="Release 3",
                releasetype="album",
                releasedate=MusicDate(2021, 4, 20),
                compositiondate=MusicDate(1780),
                recordingdate=MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16)),
                catalognumber="DG-002",
                media=None,
                new=False,
                favorite=False,
                rating=None,
                disctotal=1,
                genres=[],
                parent_genres=[],
                labels=[],
                originaldate=None,
                edition=None,
                secondary_genres=[],
                parent_secondary_genres=[],
                descriptors=[],
                releaseartists=ArtistMapping(),
                metahash="3",
            ),
        ),
        Track(
            id="t5",
            source_path=config.music_source_dir / "r4" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=1,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(),
            metahash="5",
            release=Release(
                id="r4",
                source_path=config.music_source_dir / "r4",
                cover_image_path=None,
                added_at="0000-01-01T00:00:00+00:00",
                datafile_mtime="999",
                releasetitle="Release 4",
                releasetype="loosetrack",
                releasedate=MusicDate(2021, 4, 20),
                compositiondate=MusicDate(1780),
                recordingdate=None,
                catalognumber="DG-002",
                media=None,
                new=False,
                favorite=False,
                rating=None,
                disctotal=1,
                genres=[],
                parent_genres=[],
                labels=[],
                originaldate=None,
                edition=None,
                secondary_genres=[],
                parent_secondary_genres=[],
                descriptors=[],
                releaseartists=ArtistMapping(),
                metahash="4",
            ),
        ),
    ]

    assert list_tracks(config) == expected
    assert list_tracks(config, ["t1", "t2"]) == expected[:2]


@pytest.mark.usefixtures("seeded_cache")
def test_get_track(config: Config) -> None:
    assert get_track(config, "t1") == Track(
        id="t1",
        source_path=config.music_source_dir / "r1" / "01.m4a",
        source_mtime="999",
        tracktitle="Track 1",
        tracknumber="01",
        tracktotal=2,
        discnumber="01",
        duration_seconds=120,
        trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
        metahash="1",
        release=Release(
            datafile_mtime="999",
            id="r1",
            source_path=Path(config.music_source_dir / "r1"),
            cover_image_path=None,
            added_at="0000-01-01T00:00:00+00:00",
            releasetitle="Release 1",
            releasetype="album",
            releasedate=MusicDate(2023),
            compositiondate=None,
            recordingdate=None,
            catalognumber=None,
            media=None,
            disctotal=1,
            new=False,
            favorite=True,
            rating=None,
            genres=["Techno", "Deep House"],
            parent_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
            ],
            labels=["Silk Music"],
            originaldate=None,
            edition=None,
            secondary_genres=["Rominimal", "Ambient"],
            parent_secondary_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
                "Tech House",
            ],
            descriptors=["Warm", "Hot"],
            releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
        ),
    )


@pytest.mark.usefixtures("seeded_cache")
def test_track_within_release(config: Config) -> None:
    assert track_within_release(config, "t1", "r1")
    assert not track_within_release(config, "t3", "r1")
    assert not track_within_release(config, "lalala", "r1")
    assert not track_within_release(config, "t1", "lalala")


@pytest.mark.usefixtures("seeded_cache")
def test_track_within_playlist(config: Config) -> None:
    assert track_within_playlist(config, "t1", "Lala Lisa")
    assert not track_within_playlist(config, "t2", "Lala Lisa")
    assert not track_within_playlist(config, "lalala", "Lala Lisa")
    assert not track_within_playlist(config, "t1", "lalala")


@pytest.mark.usefixtures("seeded_cache")
def test_release_within_collage(config: Config) -> None:
    assert release_within_collage(config, "r1", "Rose Gold")
    assert not release_within_collage(config, "r1", "Ruby Red")
    assert not release_within_collage(config, "lalala", "Rose Gold")
    assert not release_within_collage(config, "r1", "lalala")


@pytest.mark.usefixtures("seeded_cache")
def test_get_track_logtext(config: Config) -> None:
    assert get_track_logtext(config, "t1") == "Techno Man & Bass Man - Track 1 [2023].m4a"


@pytest.mark.usefixtures("seeded_cache")
def test_list_artists(config: Config) -> None:
    artists = list_artists(config)
    assert set(artists) == {
        "Techno Man",
        "Bass Man",
        "Violin Woman",
        "Conductor Woman",
    }


@pytest.mark.usefixtures("seeded_cache")
def test_list_genres(config: Config) -> None:
    # Test the accumulator too.
    with connect(config) as conn:
        conn.execute("INSERT INTO releases_genres (release_id, genre, position) VALUES ('r3', 'Classical Music', 1)")
    genres = list_genres(config)
    assert set(genres) == {
        GenreEntry("Techno", False),
        GenreEntry("Deep House", False),
        GenreEntry("Dance", False),
        GenreEntry("Electronic", False),
        GenreEntry("Electronic Dance Music", False),
        GenreEntry("House", False),
        GenreEntry("Modern Classical", True),
        GenreEntry("Western Classical Music", True),
        GenreEntry("Classical Music", False),  # Final parent genre has not-new r3.
    }


@pytest.mark.usefixtures("seeded_cache")
def test_list_descriptors(config: Config) -> None:
    descriptors = list_descriptors(config)
    assert set(descriptors) == {
        DescriptorEntry("Warm", False),
        DescriptorEntry("Hot", False),
        DescriptorEntry("Wet", True),
    }


@pytest.mark.usefixtures("seeded_cache")
def test_list_labels(config: Config) -> None:
    labels = list_labels(config)
    assert set(labels) == {
        LabelEntry("Silk Music", False),
        LabelEntry("Native State", True),
    }


@pytest.mark.usefixtures("seeded_cache")
def test_list_collages(config: Config) -> None:
    collages = list_collages(config)
    assert set(collages) == {"Rose Gold", "Ruby Red"}


@pytest.mark.usefixtures("seeded_cache")
def test_get_collage(config: Config) -> None:
    assert get_collage(config, "Rose Gold") == Collage(
        name="Rose Gold",
        source_mtime="999",
    )
    assert get_collage_releases(config, "Rose Gold") == [
        Release(
            id="r1",
            source_path=config.music_source_dir / "r1",
            cover_image_path=None,
            added_at="0000-01-01T00:00:00+00:00",
            datafile_mtime="999",
            releasetitle="Release 1",
            releasetype="album",
            releasedate=MusicDate(2023),
            compositiondate=None,
            recordingdate=None,
            catalognumber=None,
            media=None,
            new=False,
            favorite=True,
            rating=None,
            disctotal=1,
            genres=["Techno", "Deep House"],
            parent_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
            ],
            labels=["Silk Music"],
            originaldate=None,
            edition=None,
            secondary_genres=["Rominimal", "Ambient"],
            parent_secondary_genres=[
                "Dance",
                "Electronic",
                "Electronic Dance Music",
                "House",
                "Tech House",
            ],
            descriptors=["Warm", "Hot"],
            releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
        ),
        Release(
            id="r2",
            source_path=config.music_source_dir / "r2",
            cover_image_path=config.music_source_dir / "r2" / "cover.jpg",
            added_at="0000-01-01T00:00:00+00:00",
            datafile_mtime="999",
            releasetitle="Release 2",
            releasetype="album",
            releasedate=MusicDate(2021),
            compositiondate=None,
            recordingdate=None,
            catalognumber="DG-001",
            media="CD",
            new=True,
            favorite=False,
            rating=None,
            disctotal=1,
            genres=["Modern Classical"],
            parent_genres=["Classical Music", "Western Classical Music"],
            labels=["Native State"],
            originaldate=MusicDate(2019),
            edition="Deluxe",
            secondary_genres=["Orchestral Music"],
            parent_secondary_genres=[
                "Classical Music",
                "Western Classical Music",
            ],
            descriptors=["Wet"],
            releaseartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
            metahash="2",
        ),
    ]

    assert get_collage(config, "Ruby Red") == Collage(
        name="Ruby Red",
        source_mtime="999",
    )
    assert get_collage_releases(config, "Ruby Red") == []


@pytest.mark.usefixtures("seeded_cache")
def test_list_playlists(config: Config) -> None:
    playlists = list_playlists(config)
    assert set(playlists) == {"Lala Lisa", "Turtle Rabbit"}


@pytest.mark.usefixtures("seeded_cache")
def test_get_playlist(config: Config) -> None:
    assert get_playlist(config, "Lala Lisa") == Playlist(
        name="Lala Lisa",
        source_mtime="999",
        cover_path=config.music_source_dir / "!playlists" / "Lala Lisa.jpg",
    )
    assert get_playlist_tracks(config, "Lala Lisa") == [
        Track(
            id="t1",
            source_path=config.music_source_dir / "r1" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=2,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
            metahash="1",
            release=Release(
                datafile_mtime="999",
                id="r1",
                source_path=Path(config.music_source_dir / "r1"),
                cover_image_path=None,
                added_at="0000-01-01T00:00:00+00:00",
                releasetitle="Release 1",
                releasetype="album",
                releasedate=MusicDate(2023),
                compositiondate=None,
                recordingdate=None,
                catalognumber=None,
                media=None,
                disctotal=1,
                new=False,
                favorite=True,
                rating=None,
                genres=["Techno", "Deep House"],
                parent_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                ],
                labels=["Silk Music"],
                originaldate=None,
                edition=None,
                secondary_genres=["Rominimal", "Ambient"],
                parent_secondary_genres=[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                    "Tech House",
                ],
                descriptors=["Warm", "Hot"],
                releaseartists=ArtistMapping(main=[Artist("Techno Man"), Artist("Bass Man")]),
                metahash="1",
            ),
        ),
        Track(
            id="t3",
            source_path=config.music_source_dir / "r2" / "01.m4a",
            source_mtime="999",
            tracktitle="Track 1",
            tracknumber="01",
            tracktotal=1,
            discnumber="01",
            duration_seconds=120,
            trackartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
            metahash="3",
            release=Release(
                id="r2",
                source_path=config.music_source_dir / "r2",
                cover_image_path=config.music_source_dir / "r2" / "cover.jpg",
                added_at="0000-01-01T00:00:00+00:00",
                datafile_mtime="999",
                releasetitle="Release 2",
                releasetype="album",
                releasedate=MusicDate(2021),
                compositiondate=None,
                recordingdate=None,
                catalognumber="DG-001",
                media="CD",
                new=True,
                favorite=False,
                rating=None,
                disctotal=1,
                genres=["Modern Classical"],
                parent_genres=["Classical Music", "Western Classical Music"],
                labels=["Native State"],
                originaldate=MusicDate(2019),
                edition="Deluxe",
                secondary_genres=["Orchestral Music"],
                parent_secondary_genres=[
                    "Classical Music",
                    "Western Classical Music",
                ],
                descriptors=["Wet"],
                releaseartists=ArtistMapping(main=[Artist("Violin Woman")], guest=[Artist("Conductor Woman")]),
                metahash="2",
            ),
        ),
    ]


@pytest.mark.usefixtures("seeded_cache")
def test_artist_exists(config: Config) -> None:
    assert artist_exists(config, "Bass Man")
    assert not artist_exists(config, "lalala")


@pytest.mark.usefixtures("seeded_cache")
def test_artist_exists_with_alias(config: Config) -> None:
    config = dataclasses.replace(
        config,
        artist_aliases_map={"Hype Boy": ["Bass Man"]},
        artist_aliases_parents_map={"Bass Man": ["Hype Boy"]},
    )
    assert artist_exists(config, "Hype Boy")


@pytest.mark.usefixtures("seeded_cache")
def test_artist_exists_with_alias_transient(config: Config) -> None:
    config = dataclasses.replace(
        config,
        artist_aliases_map={"Hype Boy": ["Bass Man"], "Bubble Gum": ["Hype Boy"]},
        artist_aliases_parents_map={"Bass Man": ["Hype Boy"], "Hype Boy": ["Bubble Gum"]},
    )
    assert artist_exists(config, "Bubble Gum")


@pytest.mark.usefixtures("seeded_cache")
def test_genre_exists(config: Config) -> None:
    assert genre_exists(config, "Deep House")
    assert not genre_exists(config, "lalala")
    # Parent genre
    assert genre_exists(config, "Electronic")
    # Child genre
    assert not genre_exists(config, "Lo-Fi House")


@pytest.mark.usefixtures("seeded_cache")
def test_descriptor_exists(config: Config) -> None:
    assert descriptor_exists(config, "Warm")
    assert not descriptor_exists(config, "Icy")


@pytest.mark.usefixtures("seeded_cache")
def test_label_exists(config: Config) -> None:
    assert label_exists(config, "Silk Music")
    assert not label_exists(config, "Cotton Music")


@pytest.mark.usefixtures("seeded_cache")
def test_label_exists_with_alias(config: Config) -> None:
    config = dataclasses.replace(
        config,
        label_aliases_map={"Modern Silk": ["Silk Music"]},
        label_aliases_parents_map={"Silk Music": ["Modern Silk"]},
    )
    assert label_exists(config, "Modern Silk")


@pytest.mark.usefixtures("seeded_cache")
def test_label_exists_with_alias_transient(config: Config) -> None:
    config = dataclasses.replace(
        config,
        label_aliases_map={"Modern Silk": ["Silk Music"], "Silk Group": ["Modern Silk"]},
        label_aliases_parents_map={"Silk Music": ["Modern Silk"], "Modern Silk": ["Silk Group"]},
    )
    assert label_exists(config, "Silk Group")


@pytest.mark.usefixtures("seeded_cache")
def test_filter_releases_applies_label_aliases(config: Config) -> None:
    # Without aliases, only the release tagged "Silk Music" matches.
    assert {r.id for r in filter_releases(config, label_filter="Silk Music")} == {"r1"}
    # A parent label alias transitively expands to its sublabels when filtering.
    config = dataclasses.replace(
        config,
        label_aliases_map={"Modern Silk": ["Silk Music"], "Silk Group": ["Modern Silk"]},
        label_aliases_parents_map={"Silk Music": ["Modern Silk"], "Modern Silk": ["Silk Group"]},
    )
    assert {r.id for r in filter_releases(config, label_filter="Silk Group")} == {"r1"}


def test_update_cache_releases_compositiondate_range(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.compositiondate = MusicDateRange(MusicDate(1804), MusicDate(1808))
        af.flush(config)
    update_cache_for_releases(config, [release_dir])

    # The range is stored in its string format, and is searchable as such.
    with connect(config) as conn:
        cursor = conn.execute("SELECT id, compositiondate FROM releases")
        rows = [dict(r) for r in cursor]
        assert len(rows) == 1
        release_id = rows[0]["id"]
        assert rows[0]["compositiondate"] == "1804-1808"
        cursor = conn.execute(
            """
            SELECT t.release_id
            FROM rules_engine_fts s JOIN tracks t ON t.rowid = s.rowid
            WHERE s.compositiondate MATCH 'NEAR("8¬0¬4¬-¬1¬8¬0", 5)'
            """
        )
        assert {r["release_id"] for r in cursor} == {release_id}
    release = get_release(config, release_id)
    assert release is not None
    assert release.compositiondate == MusicDateRange(MusicDate(1804), MusicDate(1808))
    assert [t.release.compositiondate for t in get_tracks_of_release(config, release)] == [
        MusicDateRange(MusicDate(1804), MusicDate(1808)),
        MusicDateRange(MusicDate(1804), MusicDate(1808)),
    ]

    # A change of the range, a change to a single date, and the removal of the date are all picked
    # up by the next cache update.
    changes: list[MusicDate | MusicDateRange | None] = [
        MusicDateRange(MusicDate(1804, 3, 1), MusicDate(1808)),
        MusicDate(1808),
        None,
    ]
    for new in changes:
        for f in ["01.m4a", "02.m4a"]:
            af = AudioTags.from_file(release_dir / f)
            af.compositiondate = new
            af.flush(config)
        update_cache_for_releases(config, [release_dir])
        release = get_release(config, release_id)
        assert release is not None
        assert release.compositiondate == new


def test_update_cache_releases_recordingdate(config: Config) -> None:
    release_dir = config.music_source_dir / TEST_RELEASE_1.name
    shutil.copytree(TEST_RELEASE_1, release_dir)
    for f in ["01.m4a", "02.m4a"]:
        af = AudioTags.from_file(release_dir / f)
        af.recordingdate = MusicDateRange(MusicDate(1955), MusicDate(1959))
        af.flush(config)
    update_cache_for_releases(config, [release_dir])

    # The range is stored in its string format, and is searchable as such.
    with connect(config) as conn:
        cursor = conn.execute("SELECT id, recordingdate FROM releases")
        rows = [dict(r) for r in cursor]
        assert len(rows) == 1
        release_id = rows[0]["id"]
        assert rows[0]["recordingdate"] == "1955-1959"
        cursor = conn.execute(
            """
            SELECT t.release_id
            FROM rules_engine_fts s JOIN tracks t ON t.rowid = s.rowid
            WHERE s.recordingdate MATCH 'NEAR("9¬5¬5¬-¬1¬9¬5", 5)'
            """
        )
        assert {r["release_id"] for r in cursor} == {release_id}
    release = get_release(config, release_id)
    assert release is not None
    assert release.recordingdate == MusicDateRange(MusicDate(1955), MusicDate(1959))
    assert [t.release.recordingdate for t in get_tracks_of_release(config, release)] == [
        MusicDateRange(MusicDate(1955), MusicDate(1959)),
        MusicDateRange(MusicDate(1955), MusicDate(1959)),
    ]

    # The recording date is separate from the composition date.
    assert release.compositiondate is None

    # A change of the range, a change to a single date, and the removal of the date are all picked
    # up by the next cache update.
    changes: list[MusicDate | MusicDateRange | None] = [
        MusicDateRange(MusicDate(1955, 3, 1), MusicDate(1959)),
        MusicDate(1959),
        None,
    ]
    for new in changes:
        for f in ["01.m4a", "02.m4a"]:
            af = AudioTags.from_file(release_dir / f)
            af.recordingdate = new
            af.flush(config)
        update_cache_for_releases(config, [release_dir])
        release = get_release(config, release_id)
        assert release is not None
        assert release.recordingdate == new
