"""
A side-by-side comparison of the two implementations of the cache module: the Python one, on the
`sqlite3` module, and the Rust one, on rusqlite.

An implementation is selected when `music` is imported, so the two cannot run in one process. Each
one updates the cache of the same library in a process of its own, and reports every row of the
cache, what the read functions return, and the JSON of the `print-all` commands. The tests compare
the reports.

The library is compared in two stages:

1. A library that has never been cached. The update gives each release and track a new ID, so the
   IDs and the timestamps are replaced with placeholders before the reports are compared.
2. The library that stage one left behind, whose IDs are now on disk. The cache is rebuilt from
   scratch, the library is changed, and the cache is updated and then forcibly rebuilt. The reports
   are compared as they are: the two caches must be the same row for row, metahashes included.

Both implementations work at the same path, one after the other, because the cache stores absolute
paths.
"""

import copy
import dataclasses
import fcntl
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tomllib
import unicodedata
from pathlib import Path
from typing import Any

import mutagen.flac
import mutagen.mp4
import pytest

from conftest import TEST_COLLAGE_1, TEST_PLAYLIST_1, TEST_RELEASE_1, TEST_RELEASE_2, TEST_RELEASE_3, TEST_TAGGER
from music.audiotags import AudioTags, MusicDate, MusicDateRange
from music.cache import (
    get_collage,
    get_collage_releases,
    get_playlist,
    get_playlist_tracks,
    get_release_logtext,
    get_track_logtext,
    get_tracks_of_releases,
    list_artists,
    list_collages,
    list_descriptors,
    list_genres,
    list_labels,
    list_playlists,
    list_reflushable_track_ids,
    list_release_ids_in_collages,
    list_releases,
    list_track_ids_in_playlists,
    list_tracks,
    update_cache,
)
from music.common import IMPLEMENTATION, Artist, ArtistMapping
from music.config import Config

IMPLEMENTATIONS = ["python", "rust"]
# An mtime that survives the round trip through a float without loss.
FIXED_MTIME = 1_700_000_000
COVER = TEST_PLAYLIST_1 / "Lala Lisa.jpg"
# "é" as "e" and a combining accent: the cache stores names in NFC.
NFD_E = "e\u0301"


def _config(c: Config) -> Config:
    return dataclasses.replace(
        c,
        artist_aliases_map={"Parent Artist": ["Alias Artist"]},
        artist_aliases_parents_map={"Alias Artist": ["Parent Artist"]},
        label_aliases_map={"Parent Label": ["Alias Label"]},
        label_aliases_parents_map={"Alias Label": ["Parent Label"]},
        ignore_release_directories=["Ignored"],
    )


def _copy_track(c: Config, src: Path, dst: Path) -> AudioTags:
    """Copy a track of the test data as a track that no cache update has seen yet."""
    shutil.copyfile(src, dst)
    tags = AudioTags.from_file(dst)
    tags.id = None
    tags.release_id = None
    tags.flush(c)
    return tags


def _make_corpus(c: Config, corpus: Path) -> None:
    """Write a library that no cache update has seen yet."""
    for release in [TEST_RELEASE_1, TEST_RELEASE_2, TEST_RELEASE_3]:
        shutil.copytree(release, corpus / release.name)
    shutil.copytree(TEST_COLLAGE_1, corpus / "!collages")
    shutil.copytree(TEST_PLAYLIST_1, corpus / "!playlists")
    # Every supported file format, with the tags that the files came with.
    shutil.copytree(TEST_TAGGER, corpus / "Tagger")

    # Every field, non-ASCII names in decomposed form, several discs, and a cover art whose name
    # differs in case.
    everything = corpus / f"R{NFD_E}lease"
    everything.mkdir()
    for disc, number in [("1", "1"), ("1", "2"), ("2", "1")]:
        p = everything / f"{disc}-{number}.m4a"
        tags = _copy_track(c, TEST_RELEASE_1 / "01.m4a", p)
        tags.tracktitle = f"Caf{NFD_E} {disc}-{number}"
        tags.tracknumber = number
        tags.discnumber = disc
        tags.releasetitle = f"Pok{NFD_E}mon"
        tags.releasetype = "ep"
        tags.releasedate = MusicDate(2001, 2, 3)
        tags.originaldate = MusicDate(1999)
        tags.compositiondate = MusicDateRange(MusicDate(1780), MusicDate(1790, 3))
        tags.genre = ["Deep House", "K-Pop"]
        tags.secondarygenre = ["Ambient", "Minimal Wave"]
        tags.descriptor = ["Warm", "lush"]
        tags.label = ["Alias Label", "Other Label"]
        tags.edition = "Deluxe"
        tags.catalognumber = "CAT-001"
        tags.media = "CD"
        tags.trackartists = ArtistMapping(
            main=[Artist("Alias Artist"), Artist(f"Beyonc{NFD_E}")],
            guest=[Artist("Guest")],
            remixer=[Artist("Remixer")],
            producer=[Artist("Producer")],
            composer=[Artist("Composer")],
            conductor=[Artist("Conductor")],
            djmixer=[Artist("DJ")],
        )
        tags.releaseartists = ArtistMapping(main=[Artist("Alias Artist")], guest=[Artist("Guest")])
        tags.flush(c)
    shutil.copyfile(COVER, everything / "Cover.JPG")

    # A date of composition that is a single date, and a release date that is only a year.
    dated = corpus / "Dated"
    dated.mkdir()
    tags = _copy_track(c, TEST_RELEASE_2 / "01.m4a", dated / "01.m4a")
    tags.releasedate = MusicDate(1990)
    tags.compositiondate = MusicDate(1984, 5)
    tags.flush(c)

    # Tracks in subdirectories.
    for disc in ["CD1", "CD2"]:
        (corpus / "Nested" / disc).mkdir(parents=True)
        _copy_track(c, TEST_RELEASE_3 / "01.m4a", corpus / "Nested" / disc / "01.m4a")

    # No tags at all.
    (corpus / "No Tags").mkdir()
    shutil.copyfile(TEST_RELEASE_1 / "02.m4a", corpus / "No Tags" / "01.m4a")
    mutagen.mp4.MP4(corpus / "No Tags" / "01.m4a").delete()  # type: ignore[no-untyped-call]

    # An image in the tags of a track.
    (corpus / "Embedded Art").mkdir()
    shutil.copyfile(TEST_TAGGER / "track1.flac", corpus / "Embedded Art" / "01.flac")
    flac = mutagen.flac.FLAC(corpus / "Embedded Art" / "01.flac")
    picture = mutagen.flac.Picture()  # type: ignore[no-untyped-call]
    picture.type = 3
    picture.mime = "image/jpeg"
    picture.data = COVER.read_bytes()
    flac.add_picture(picture)  # type: ignore[no-untyped-call]
    flac.save()

    # Directories that are not releases.
    (corpus / "Empty").mkdir()
    (corpus / "Only Text").mkdir()
    (corpus / "Only Text" / "notes.txt").write_text("hello")
    (corpus / "Ignored").mkdir()
    _copy_track(c, TEST_RELEASE_1 / "01.m4a", corpus / "Ignored" / "01.m4a")


def _add_collages_and_playlists(home: Path, source: Path) -> None:
    """Add collages and playlists of the releases and tracks that stage one gave IDs to."""
    with sqlite3.connect(home / "cache" / "cache.sqlite3") as conn:
        releases = {Path(p).name: i for i, p in conn.execute("SELECT id, source_path FROM releases")}
        tracks = {
            str(Path(p).relative_to(home / "source")): i for i, p in conn.execute("SELECT id, source_path FROM tracks")
        }
    conn.close()
    files = {
        # The description of the first release is out of date, and the last release does not exist.
        f"!collages/Caf{NFD_E}.toml": f"""\
[[releases]]
uuid = "{releases["Test Release 2"]}"
description_meta = "stale"

[[releases]]
uuid = "{releases["Dated"]}"
description_meta = ""

[[releases]]
uuid = "{releases["Test Release 1"]}"
description_meta = ""

[[releases]]
uuid = "gone"
description_meta = "[1990-02-05] Gone - Forever"
""",
        "!collages/Empty.toml": "",
        "!playlists/Mixed.toml": f"""\
[[tracks]]
uuid = "{tracks["Test Release 2/02.m4a"]}"
description_meta = "stale"

[[tracks]]
uuid = "{tracks["Nested/CD2/01.m4a"]}"
description_meta = ""

[[tracks]]
uuid = "{tracks["Test Release 1/01.m4a"]}"
description_meta = ""

[[tracks]]
uuid = "gone"
description_meta = "Gone - Forever"
""",
    }
    for name, text in files.items():
        (source / name).write_text(text)
    shutil.copyfile(COVER, source / "!playlists" / "Mixed.PNG")


def _change_library(c: Config) -> None:
    """Change the library of stage two in the ways that a user would between two cache updates."""
    source = c.music_source_dir
    (source / "Test Release 1").rename(source / "Test Release 1 Renamed")
    (source / "Test Release 2" / "02.m4a").unlink()
    shutil.rmtree(source / "Nested")
    shutil.copyfile(COVER, source / "Test Release 3" / "folder.png")
    (source / "!collages" / "Rose Gold.toml").unlink()

    [datafile] = (source / "Test Release 3").glob(".rose.*.toml")
    with datafile.open("rb") as fp:
        added_at = tomllib.load(fp)["added_at"]
    text = f'new = false\nfavorite = true\nrating = 4\nadded_at = "{added_at}"\n'
    datafile.write_text(text)
    os.utime(datafile, (FIXED_MTIME, FIXED_MTIME))

    retagged = source / "Dated" / "01.m4a"
    tags = AudioTags.from_file(retagged)
    tags.tracktitle = "Retagged"
    tags.genre = ["Shoegaze"]
    tags.releaseartists = ArtistMapping(main=[Artist("Someone New")])
    tags.flush(c)
    os.utime(retagged, (FIXED_MTIME, FIXED_MTIME))

    added = source / "!playlists" / "Added.toml"
    added.write_text("")
    os.utime(added, (FIXED_MTIME, FIXED_MTIME))


def _report(c: Config) -> dict[str, Any]:
    """Report everything that is in the cache, and what the library looks like after the update."""
    from music_cli.dump import (
        dump_all_artists,
        dump_all_collages,
        dump_all_descriptors,
        dump_all_genres,
        dump_all_labels,
        dump_all_playlists,
        dump_all_releases,
        dump_all_tracks,
    )

    report: dict[str, Any] = {"tables": {}, "mtimes_are_current": {}}
    with sqlite3.connect(c.cache_database_path) as conn:
        names = [
            name
            for (name,) in conn.execute(
                """
                SELECT name FROM sqlite_master
                WHERE type IN ('table', 'view')
                  AND name NOT LIKE 'sqlite_%'
                  AND name NOT LIKE 'rules_engine_fts_%'
                  AND name != 'locks'
                ORDER BY name
                """
            )
        ]
        for name in names:
            cursor = conn.execute(f"SELECT * FROM {name}")  # noqa: S608
            columns = [d[0] for d in cursor.description]
            rows = [dict(zip(columns, row, strict=True)) for row in cursor]
            # The files that an update rewrites get the mtime of that moment. Report whether the
            # cached mtime is the one of the file, in the format that the cache stores it in.
            for row in rows:
                for column in ["source_mtime", "datafile_mtime"]:
                    if column not in row:
                        continue
                    if name in ["collages", "playlists"]:
                        # The name of the file may not be in NFC, as the cached name is.
                        [p] = [
                            f
                            for f in (c.music_source_dir / f"!{name}").glob("*.toml")
                            if unicodedata.normalize("NFC", f.stem) == row["name"]
                        ]
                    elif column == "datafile_mtime":
                        [p] = Path(row["source_path"]).glob(".rose.*.toml")
                    else:
                        p = Path(row["source_path"])
                    key = f"{name}: {p.relative_to(c.music_source_dir)}"
                    report["mtimes_are_current"][key] = row[column] == str(os.stat(p).st_mtime)
                    if os.stat(p).st_mtime != FIXED_MTIME:
                        del row[column]
            report["tables"][name] = sorted(rows, key=lambda row: json.dumps(row, sort_keys=True))
    conn.close()

    releases = list_releases(c)
    report["reads"] = {
        "list_releases": [repr(r) for r in releases],
        "list_tracks": [repr(t) for t in list_tracks(c)],
        "get_tracks_of_releases": [(r.id, [t.id for t in ts]) for r, ts in get_tracks_of_releases(c, releases)],
        "release_logtexts": [get_release_logtext(c, r.id) for r in releases],
        "track_logtexts": [get_track_logtext(c, t.id) for t in list_tracks(c)],
        "list_reflushable_track_ids": [sorted(ids) for ids in list_reflushable_track_ids(c)],
        "list_artists": sorted(list_artists(c)),
        "list_genres": sorted(repr(e) for e in list_genres(c)),
        "list_descriptors": sorted(repr(e) for e in list_descriptors(c)),
        "list_labels": sorted(repr(e) for e in list_labels(c)),
        "collages": {
            name: [repr(get_collage(c, name)), [repr(r) for r in get_collage_releases(c, name)]]
            for name in sorted(list_collages(c))
        },
        "playlists": {
            name: [repr(get_playlist(c, name)), [repr(t) for t in get_playlist_tracks(c, name)]]
            for name in sorted(list_playlists(c))
        },
        "release_ids_in_collages": sorted(list_release_ids_in_collages(c, list_collages(c))),
        "track_ids_in_playlists": sorted(list_track_ids_in_playlists(c, list_playlists(c))),
    }
    # An update rewrites the collages and the playlists whose descriptions are out of date.
    for kind in ["collages", "playlists"]:
        for name, (entity, _) in report["reads"][kind].items():
            report["reads"][kind][name][0] = re.sub(rf"source_mtime='(?!{FIXED_MTIME}\.0)[0-9.]+'", "", entity)
    # The JSON of the `print-all` commands, as the text that they print.
    report["print_all"] = {
        "releases": dump_all_releases(c),
        "tracks": dump_all_tracks(c),
        "artists": dump_all_artists(c),
        "genres": dump_all_genres(c),
        "labels": dump_all_labels(c),
        "descriptors": dump_all_descriptors(c),
        "collages": dump_all_collages(c),
        "playlists": dump_all_playlists(c),
    }
    # The files that the update writes: the datafiles, and the collages and the playlists.
    report["files"] = {
        str(p.relative_to(c.music_source_dir)): p.read_text() if p.suffix == ".toml" else None
        for p in sorted(c.music_source_dir.rglob("*"))
        if p.is_file()
    }
    return report


def _run_stage(stage: str, home: Path, corpus: Path) -> dict[str, Any]:
    from conftest import _make_config

    c = _config(_make_config(home))
    # The copy preserves the mtimes.
    shutil.copytree(corpus, c.music_source_dir, dirs_exist_ok=True)
    if stage == "new":
        update_cache(c)
        return {"updated": _report(c)}
    reports = {}
    update_cache(c)
    reports["rebuilt"] = _report(c)
    update_cache(c)
    reports["updated again"] = _report(c)
    _change_library(c)
    update_cache(c)
    reports["changed"] = _report(c)
    update_cache(c, force=True, force_multiprocessing=True)
    reports["forced"] = _report(c)
    return reports


def _without_ids_and_times(home: Path, report: dict[str, Any]) -> Any:
    """Replace what differs between two updates of a library that has no IDs yet."""
    report = copy.deepcopy(report)
    placeholders = {}
    for table, prefix in [("releases", "release"), ("tracks", "track")]:
        for row in report["tables"][table]:
            placeholders[row["id"]] = f"<{prefix} {Path(row['source_path']).relative_to(home / 'source')}>"
            del row["metahash"]
    for view in ["releases_view", "tracks_view"]:
        for row in report["tables"][view]:
            del row["metahash"]
    text = json.dumps(report)
    assert len(placeholders) > 10
    for i, placeholder in placeholders.items():
        text = text.replace(i, placeholder)
    # `added_at`, in the tables, in the JSON within the JSON, and in the datafiles.
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d", "<time>", text)
    text = re.sub(r"(source|datafile)_mtime=(\\*')[0-9.]+\\*'", r"\1_mtime=\2<time>\2", text)
    # The metahash is of the IDs.
    text = re.sub(r"metahash=(\\*')[0-9a-f]{64}\\*'", r"metahash=\1<hash>\1", text)
    report = json.loads(text)
    # The rows were sorted by the IDs and the times that they had.
    for name, rows in report["tables"].items():
        if isinstance(rows, list):
            report["tables"][name] = sorted(rows, key=lambda row: json.dumps(row, sort_keys=True))
    return report


@dataclasses.dataclass
class Observations:
    home: Path
    # The reports of each implementation, by stage and then by step.
    reports: dict[str, dict[str, dict[str, Any]]]


@pytest.fixture(scope="session")
def observations(tmp_path_factory: pytest.TempPathFactory, worker_id: str) -> Observations:
    # The test processes of a parallel run share one set of observations, which the first of them
    # to get here makes.
    root = tmp_path_factory.getbasetemp()
    if worker_id != "master":
        root = root.parent
    root /= "cache-differential"
    root.mkdir(exist_ok=True)
    with (root / "lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (root / "reports.json").exists():
            _make_observations(root)
    with (root / "reports.json").open() as fp:
        return Observations(home=root / "home", reports=json.load(fp))


def _make_observations(root: Path) -> None:
    from conftest import _make_config

    # Another test process may have failed partway through.
    for directory in ["corpus", "seeded", "home", "config"]:
        shutil.rmtree(root / directory, ignore_errors=True)
    (root / "config").mkdir()
    _make_corpus(_make_config(root / "config"), root / "corpus")

    reports: dict[str, dict[str, Any]] = {}
    for stage, corpus in [("new", root / "corpus"), ("seeded", root / "seeded")]:
        for implementation in IMPLEMENTATIONS:
            shutil.rmtree(root / "home", ignore_errors=True)
            (root / "home").mkdir()
            result = subprocess.run(
                [sys.executable, __file__, stage, str(root / "home"), str(corpus)],
                env={**os.environ, "MUSIC_IMPL": implementation},
                cwd=Path(__file__).parents[2],
                capture_output=True,
                text=True,
                check=False,
            )
            assert result.returncode == 0, result.stderr
            output = json.loads(result.stdout)
            assert output["implementation"] == implementation
            reports.setdefault(implementation, {})[stage] = output["reports"]
            # Stage two starts from the library that the Python implementation gave IDs to.
            if stage == "new" and implementation == "python":
                shutil.copytree(root / "home" / "source", root / "seeded")
                _add_collages_and_playlists(root / "home", root / "seeded")
    with (root / "reports.json.tmp").open("w") as fp:
        json.dump(reports, fp)
    (root / "reports.json.tmp").rename(root / "reports.json")


SECTIONS = ["tables", "mtimes_are_current", "reads", "print_all", "files"]


@pytest.mark.parametrize("section", SECTIONS)
def test_implementations_agree_on_new_library(observations: Observations, section: str) -> None:
    """A library that has no IDs yet is cached the same, apart from the IDs that are generated."""
    python = _without_ids_and_times(observations.home, observations.reports["python"]["new"]["updated"])
    rust = _without_ids_and_times(observations.home, observations.reports["rust"]["new"]["updated"])
    assert rust[section] == python[section]


@pytest.mark.parametrize("step", ["rebuilt", "updated again", "changed", "forced"])
@pytest.mark.parametrize("section", SECTIONS)
def test_implementations_agree_on_seeded_library(observations: Observations, step: str, section: str) -> None:
    """A library that has IDs is cached the same, row for row, and prints the same JSON."""
    python = observations.reports["python"]["seeded"][step]
    rust = observations.reports["rust"]["seeded"][step]
    assert rust[section] == python[section]


def test_invariants(observations: Observations) -> None:
    """What must hold of the reports, whichever implementation made them."""
    for implementation in IMPLEMENTATIONS:
        new = observations.reports[implementation]["new"]["updated"]
        assert len(new["tables"]["releases"]) == 9
        assert len(new["tables"]["tracks"]) == 19
        seeded = observations.reports[implementation]["seeded"]
        for step in seeded.values():
            assert all(step["mtimes_are_current"].values())
            # Names are stored in NFC.
            names = [
                {k: v for k, v in row.items() if not k.endswith("_path")}
                for rows in step["tables"].values()
                for row in rows
            ]
            assert NFD_E not in json.dumps(names, ensure_ascii=False)
            assert "Pokémon" in json.dumps(names, ensure_ascii=False)
        # An update of a library that did not change is a no-op.
        assert seeded["updated again"] == seeded["rebuilt"]
        assert seeded["changed"] != seeded["rebuilt"]


if __name__ == "__main__":
    reports = _run_stage(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))
    print(json.dumps({"implementation": IMPLEMENTATION, "reports": reports}))
