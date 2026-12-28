"""
Differential tests of the Rust CLI against the Python CLI that it is the port of.

Each test runs the same command lines in the two programs, over two copies of one library, and
compares what a user observes: the standard output byte for byte, the exit code, the logs, and the
state that the library is left in. The usage errors of a command line that does not parse are the
exception: they are worded by clap and by click, so only their exit codes are compared.
"""

import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import pytest
from music.common import IMPLEMENTATION

from conftest import TEST_COLLAGE_1, TEST_PLAYLIST_1, TEST_RELEASE_1, TEST_RELEASE_2, TEST_RELEASE_3, music_command

# The two programs are the same whichever implementation the library under test is.
pytestmark = pytest.mark.skipif(IMPLEMENTATION == "python", reason="runs once, with the Rust implementation")

IMPLEMENTATIONS = ["python", "rust"]


@dataclass
class Outcome:
    exit_code: int
    stdout: str
    stderr: str


Run = Callable[..., dict[str, Outcome]]


def _config(root: Path) -> str:
    return f"""\
music_source_dir = "{root / "source"}"
cache_dir = "{root / "cache"}"
vfs.mount_dir = "{root / "mount"}"

[[artist_aliases]]
artist = "Abstract"
aliases = ["BLACKPINK"]
"""


@pytest.fixture
def run(isolated_dir: Path) -> Run:
    """
    Run a command line in the two programs, each on its own copy of the library, and return the
    outcome of each. The paths of the two copies have the same length and are replaced with `<root>`
    in the output, and the time of the logs with `<time>`.
    """
    roots = {implementation: isolated_dir / implementation for implementation in IMPLEMENTATIONS}

    def invoke(*args: str, stdin: str = "", env: dict[str, str] | None = None) -> dict[str, Outcome]:
        outcomes = {}
        for implementation, root in roots.items():
            res = subprocess.run(
                [*music_command(implementation), "--config", str(root / "config.toml"), *args],
                input=stdin,
                capture_output=True,
                text=True,
                cwd=root,
                env={**os.environ, "MUSIC_IMPL": implementation, **(env or {})},
            )
            stderr = re.sub(r"^\[\d\d:\d\d:\d\d\]", "[<time>]", res.stderr, flags=re.MULTILINE)
            outcomes[implementation] = Outcome(
                exit_code=res.returncode,
                stdout=res.stdout.replace(str(root), "<root>"),
                stderr=stderr.replace(str(root), "<root>"),
            )
        return outcomes

    # Build the library once, so that the releases and tracks have the same IDs in the two copies.
    python = roots["python"]
    (python / "mount").mkdir(parents=True)
    for release in [TEST_RELEASE_1, TEST_RELEASE_2, TEST_RELEASE_3]:
        shutil.copytree(release, python / "source" / release.name)
    shutil.copytree(TEST_COLLAGE_1, python / "source" / "!collages")
    shutil.copytree(TEST_PLAYLIST_1, python / "source" / "!playlists")
    (python / "config.toml").write_text(_config(python))
    subprocess.run(
        [*music_command("python"), "--config", str(python / "config.toml"), "cache", "update"],
        check=True,
        capture_output=True,
        env={**os.environ, "MUSIC_IMPL": "python"},
    )
    shutil.copytree(python / "source", roots["rust"] / "source")
    (roots["rust"] / "mount").mkdir()
    (roots["rust"] / "config.toml").write_text(_config(roots["rust"]))
    same(invoke("cache", "update"), logs=False)
    return invoke


def same(outcomes: dict[str, Outcome], *, logs: bool = True) -> Outcome:
    """Assert that the two programs had the same outcome, and return it."""
    python, rust = outcomes["python"], outcomes["rust"]
    assert rust.stdout == python.stdout
    assert rust.exit_code == python.exit_code
    if logs:
        assert rust.stderr == python.stderr
    return rust


READ_COMMANDS = [
    ["version"],
    ["releases", "print-all"],
    ["releases", "print-all", ""],
    ["releases", "print-all", "releasetitle:NewJeans"],
    ["releases", "print-all", "not (releasetitle:NewJeans or releaseartist:BLACKPINK)"],
    ["releases", "print-all", "genre:^K-Pop$ and new:true"],
    ["releases", "print-all", "releasetitle:lalala"],
    ["releases", "print", "source/Test Release 1"],
    ["releases", "print", "source/Test Release 2/"],
    ["releases", "print", "./source/../source/Test Release 3"],
    ["releases", "print", "ilovecarly"],
    ["releases", "print", "00000000-0000-0000-0000-000000000000"],
    ["releases", "print", "source"],
    ["releases", "print", ""],
    ["releases", "print", "source/Test Release 1/01.m4a"],
    ["releases", "edit", "--print", "source/Test Release 1"],
    ["releases", "edit", "-p", "source/Test Release 3"],
    ["releases", "edit", "--print", "lalala"],
    ["releases", "run-rule", "--dry-run", "source/Test Release 1"],
    [
        "releases",
        "run-rule",
        "-d",
        "source/Test Release 1",
        "genre/add:New",
        "label/delete",
        "tracktitle/sed:Track:Song",
    ],
    [
        "releases",
        "run-rule",
        "--dry-run",
        "source/Test Release 2",
        "releasedate/replace:2020-01-02",
        "new/replace:false",
        "releaseartist[main]/replace:A;B",
        "tracknumber/replace:9",
        "disctotal/replace:3",
    ],
    ["releases", "run-rule", "-d", "source/Test Release 1", "compositiondate/replace:1800/1810", "releasetitle/delete"],
    ["releases", "run-rule", "-d", "source/Test Release 1", "releasetitle/replace:I Love Blackpink"],
    ["releases", "run-rule", "-d", "source/Test Release 1", "lalala"],
    ["releases", "run-rule", "-d", "lalala", "genre/add:x"],
    ["tracks", "print-all"],
    ["tracks", "print-all", "tracktitle:'^Track 1$' and not releasetitle:'I Love Blackpink'"],
    ["tracks", "print-all", "trackartist:Abstract"],
    ["tracks", "print-all", "(tracktitle:Track"],
    ["tracks", "print-all", "tracktitle:Track and"],
    ["tracks", "print-all", "lalala:x"],
    ["tracks", "print-all", "tracktitle:Ｔｒａｃｋ é("],
    ["tracks", "print", "source/Test Release 1/01.m4a"],
    ["tracks", "print", "source/Test Release 2/02.m4a"],
    ["tracks", "print", "source/Test Release 1"],
    ["tracks", "print", "config.toml"],
    ["tracks", "print", "lalala"],
    ["tracks", "print", "00000000-0000-0000-0000-000000000000"],
    ["tracks", "run-rule", "--dry-run", "source/Test Release 1/01.m4a", "tracktitle/replace:x", "trackartist/add:y"],
    ["tracks", "run-rule", "--dry-run", "source/Test Release 1/01.m4a", "releasetitle/replace:x"],
    ["collages", "print-all"],
    ["collages", "print", "Rose Gold"],
    ["collages", "print", "source/!collages/Rose Gold.toml"],
    ["collages", "print", "lalala"],
    ["collages", "print", "source/Test Release 1"],
    ["collages", "edit", "--print", "Rose Gold"],
    ["collages", "edit", "--print", "lalala"],
    ["playlists", "print-all"],
    ["playlists", "print", "Lala Lisa"],
    ["playlists", "print", "source/!playlists/Lala Lisa.toml"],
    ["playlists", "print", "lalala"],
    ["playlists", "edit", "-p", "Lala Lisa"],
    ["artists", "print-all"],
    ["artists", "print", "BLACKPINK"],
    ["artists", "print", "Abstract"],
    ["artists", "print", "blackpink"],
    ["genres", "print-all"],
    ["genres", "print", "K-Pop"],
    ["genres", "print", "Pop"],
    ["genres", "print", "lalala"],
    ["labels", "print-all"],
    ["labels", "print", "A Cool Label"],
    ["labels", "print", "lalala"],
    ["descriptors", "print-all"],
    ["descriptors", "print", "lalala"],
    ["config", "preview-templates"],
    ["rules", "run", "releasetitle:Love"],
    ["rules", "run", "--dry-run", "releasetitle:lalala", "genre/add:x"],
    ["rules", "run", "--dry-run", "releasetitle:Love", "genre/add:x", "--ignore", "releasetitle:Carly"],
    [
        "rules",
        "run",
        "-d",
        "not releasetitle:NewJeans",
        "tracktitle/replace:x",
        "-i",
        "tracknumber:^1$",
        "-i",
        "genre:^Pop$",
    ],
    ["rules", "run", "--dry-run", "releasetitle:Love", "releasetitle/sed:Love:Like", "tracktitle/split: "],
    ["rules", "run", "--dry-run", "tracktitle:Track", "releasetitle/replace:x"],
    ["rules", "run", "--dry-run", "releasetitle:Love", "tracktitle::x/replace:y"],
    ["rules", "run", "--dry-run", "releasetitle:Love or tracktitle:1", "replace:x"],
    ["rules", "run", "--dry-run", "releasetitle:Love", "genre/add:x", "--ignore", "lalala"],
    ["rules", "run-stored", "--dry-run"],
    ["reflush", "lalala"],
    ["reflush", "--rename", ""],
]


def test_read_commands(run: Run) -> None:
    """Commands that leave the library as it is. They are all run on one library, to build it once."""
    for args in READ_COMMANDS:
        try:
            same(run(*args))
        except AssertionError as e:
            raise AssertionError(f"music {' '.join(args)}") from e
    # Nothing was written.
    assert same(run("cache", "update")).stderr == ""


def test_unicode(run: Run, isolated_dir: Path) -> None:
    # Names outside of ASCII, in the composed and in the decomposed form.
    same(run("releases", "run-rule", "--yes", "source/Test Release 1", "releasetitle/replace:Rosé 花樣年華 🎵"))
    same(
        run(
            "releases",
            "run-rule",
            "--yes",
            "source/Test Release 1",
            "label/replace:Cafe\u0301",
            "genre/add:Ye\u0301-Ye\u0301",
        )
    )
    for args in [
        ["releases", "print", "source/Test Release 1"],
        ["releases", "print-all", "releasetitle:Rosé"],
        ["releases", "print-all", "releasetitle:Rose\u0301"],
        ["releases", "print-all", "releasetitle:花 and label:é"],
        ["releases", "edit", "--print", "source/Test Release 1"],
        ["tracks", "print-all", "releasetitle:🎵"],
        ["labels", "print", "Café"],
        ["labels", "print", "Cafe\u0301"],
        ["genres", "print", "Yé-Yé"],
        ["genres", "print-all"],
        ["releases", "run-rule", "-d", "source/Test Release 1", "releasetitle/sed:é:e\u0301", "genre/add:é"],
        ["rules", "run", "-d", "releasetitle:花樣", "releasetitle/replace:é"],
        ["tracks", "print-all", "releasetitle:花樣 and (tracktitle:é"],
    ]:
        try:
            same(run(*args))
        except AssertionError as e:
            raise AssertionError(f"music {' '.join(args)}") from e
    assert (
        "Ros\\u00e9 \\u82b1\\u6a23\\u5e74\\u83ef \\ud83c\\udfb5"
        in run("releases", "print", "source/Test Release 1")["rust"].stdout
    )

    # Collages and playlists with such names, addressed by name and by path.
    for form in ["Rosé", "Rose\u0301"]:
        same(run("collages", "create", form))
        same(run("collages", "add-release", form, "source/Test Release 1"))
        same(run("collages", "print", form))
        same(run("collages", "edit", "--print", form))
        same(run("playlists", "create", form))
        # The Python library logs the track that is already in the playlist as a Python object.
        same(run("playlists", "add-track", form, "source/Test Release 1/01.m4a"), logs=False)
        same(run("playlists", "print", form))
    same(run("collages", "print", "source/!collages/Rosé.toml"))
    same(run("collages", "print-all"))
    same(run("playlists", "print-all"))
    for implementation in IMPLEMENTATIONS:
        assert sorted(p.name for p in (isolated_dir / implementation / "source" / "!collages").iterdir()) == [
            "Rose Gold.toml",
            "Rosé.toml",
        ]


def _state(run: Run) -> None:
    """Assert that the two libraries are in the same state."""
    same(run("releases", "print-all"))
    same(run("collages", "print-all"))
    same(run("playlists", "print-all"))
    # And that the caches were in sync with them.
    same(run("cache", "update"))
    same(run("releases", "print-all"))


def test_mutations(run: Run, isolated_dir: Path) -> None:
    """A walk through the commands that write, comparing the outcome and the library after each step."""
    blackpink = "source/Test Release 1"
    newjeans = "source/Test Release 3"

    # Releases.
    same(run("releases", "toggle-new", blackpink))
    same(run("releases", "toggle-favorite", blackpink))
    same(run("releases", "set-rating", blackpink, "80"))
    same(run("releases", "set-rating", newjeans, "101"))
    same(run("releases", "set-rating", newjeans, "0"))
    same(run("releases", "set-rating", newjeans, "--clear"))
    same(run("releases", "set-rating", newjeans, "50", "--clear"))
    _state(run)
    for implementation in IMPLEMENTATIONS:
        (isolated_dir / implementation / "art.jpg").write_bytes(b"jpg")
        (isolated_dir / implementation / "art.txt").write_bytes(b"txt")
    same(run("releases", "set-cover", blackpink, "art.jpg"))
    same(run("releases", "set-cover", blackpink, "art.txt"))
    # An unexpected error is a traceback in Python.
    same(run("releases", "set-cover", blackpink, "nonexistent.jpg"), logs=False)
    same(run("releases", "set-cover", "lalala", "art.jpg"))
    _state(run)
    same(run("releases", "delete-cover", blackpink))
    same(run("releases", "delete-cover", blackpink))
    _state(run)

    # The rules engine, with each way of answering the confirmation prompt.
    same(run("releases", "run-rule", blackpink, "genre/add:Declined", stdin="n\n"))
    same(run("releases", "run-rule", blackpink, "genre/add:Aborted"))
    same(run("releases", "run-rule", blackpink, "genre/add:Asked Twice", stdin="maybe\n\n"))
    same(run("releases", "run-rule", "-y", blackpink, "releasetitle/replace:I Love Rosé", "label/add:YG"))
    same(
        run(
            "tracks",
            "run-rule",
            f"{blackpink}/01.m4a",
            "tracktitle/replace:Whistle",
            "trackartist/add:Rosé",
            stdin="y\n",
        )
    )
    same(run("tracks", "run-rule", "--yes", f"{blackpink}/02.m4a", "tracktitle/replace:"))
    _state(run)
    same(run("rules", "run", "releasetitle:NewJeans", "genre/add:Stored", "releasedate/replace:2022", stdin="YES\n"))
    same(
        run("rules", "run", "--yes", "not releasetitle:NewJeans", "tracktitle/sed:^Track:Song", "-i", "tracknumber:^1$")
    )
    same(run("rules", "run", "--yes", "releasetitle:NewJeans", "genre/add:Stored"))
    _state(run)
    for implementation in IMPLEMENTATIONS:
        with (isolated_dir / implementation / "config.toml").open("a") as fp:
            fp.write(
                '\n[[stored_metadata_rules]]\nmatcher = "releasetitle:Carly"\nactions = ["descriptor/add:Stored"]\n'
                '\n[[stored_metadata_rules]]\nmatcher = "genre:^Stored$"\nactions = ["genre/delete"]\nignore = ["tracknumber:^9$"]\n'
            )
    # The configuration changed, so the first command rebuilds the cache.
    same(run("releases", "print-all"), logs=False)
    same(run("rules", "run-stored", "--dry-run"))
    same(run("rules", "run-stored", stdin="y\nn\n"))
    same(run("rules", "run-stored", "--yes"))
    _state(run)

    # Edits.
    toml = same(run("releases", "edit", "--print", newjeans)).stdout
    same(run("releases", "edit", "--apply", "-", newjeans, stdin=toml))
    same(run("releases", "edit", "--apply", "-", newjeans, stdin=toml.replace("I Love NewJeans", "I Like NewJeans")))
    same(run("releases", "edit", "-p", "-a", "-", newjeans, stdin=toml))
    _state(run)
    editor = isolated_dir / "editor"
    editor.write_text("#!/bin/sh\nsed -i.bak 's/I Like NewJeans/I Adore NewJeans/' \"$1\"\n")
    editor.chmod(0o755)
    same(run("releases", "edit", newjeans, env={"EDITOR": str(editor), "VISUAL": ""}))
    same(run("releases", "edit", newjeans, env={"EDITOR": "true", "VISUAL": ""}))
    _state(run)

    # Collages.
    same(run("collages", "create", "Black Pink"))
    same(run("collages", "create", "Black Pink"))
    same(run("collages", "add-release", "Black Pink", blackpink))
    same(run("collages", "add-release", "Black Pink", blackpink))
    same(run("collages", "add-release", "Black Pink", newjeans))
    same(run("collages", "add-release", "lalala", newjeans))
    same(run("collages", "add-release", "Black Pink", "lalala"))
    lines = same(run("collages", "edit", "--print", "Black Pink")).stdout.splitlines()
    same(run("collages", "edit", "--apply", "-", "Black Pink", stdin="\n".join(lines[::-1])))
    same(run("collages", "edit", "--apply", "-", "Black Pink", stdin="lalala\n"))
    same(run("collages", "print", "Black Pink"))
    same(run("collages", "rename", "Black Pink", "Rose Gold"))
    same(run("collages", "rename", "source/!collages/Black Pink.toml", "Pink Venom"))
    same(run("collages", "remove-release", "Pink Venom", newjeans))
    same(run("collages", "remove-release", "Pink Venom", newjeans))
    _state(run)
    same(run("collages", "delete", "Pink Venom"))
    same(run("collages", "delete", "Pink Venom"))
    _state(run)

    # Playlists.
    same(run("playlists", "create", "Turtle Rabbit"))
    same(run("playlists", "create", "Turtle Rabbit"))
    same(run("playlists", "add-track", "Turtle Rabbit", f"{blackpink}/01.m4a"))
    # The Python library logs the track that is already in the playlist as a Python object.
    same(run("playlists", "add-track", "Turtle Rabbit", f"{blackpink}/01.m4a"), logs=False)
    same(run("playlists", "add-track", "Turtle Rabbit", f"{newjeans}/02.m4a"))
    same(run("playlists", "add-track", "Turtle Rabbit", "lalala"))
    lines = same(run("playlists", "edit", "--print", "Turtle Rabbit")).stdout.splitlines()
    same(run("playlists", "edit", "--apply", "-", "Turtle Rabbit", stdin="\n".join(lines[::-1])))
    same(run("playlists", "set-cover", "Turtle Rabbit", "art.jpg"))
    same(run("playlists", "set-cover", "Turtle Rabbit", "art.txt"))
    same(run("playlists", "print", "Turtle Rabbit"))
    same(run("playlists", "delete-cover", "Turtle Rabbit"))
    # The Python library logs a rename before it finds that it cannot be done.
    same(run("playlists", "rename", "Turtle Rabbit", "Lala Lisa"), logs=False)
    same(run("playlists", "rename", "Turtle Rabbit", "Money"))
    same(run("playlists", "remove-track", "Money", f"{newjeans}/02.m4a"))
    _state(run)
    same(run("playlists", "delete", "source/!playlists/Money.toml"))
    _state(run)

    # Reflushes.
    same(run("reflush", newjeans))
    same(run("reflush", "--rename", "--no-rename", newjeans))
    same(run("reflush", "--extract-covers", blackpink))
    _state(run)
    same(run("reflush", "--rename", "--no-extract-covers"))
    for implementation in IMPLEMENTATIONS:
        names = sorted(p.name for p in (isolated_dir / implementation / "source").iterdir() if p.name[0] != "!")
        assert names == [
            "BLACKPINK - 1990. I Love Rose [FAVORITE]",
            "Carly Rae Jepsen - 1990. I Love Carly",
            "NewJeans - 2022. I Adore NewJeans",
        ]
    _state(run)

    same(run("releases", "delete", "source/NewJeans - 2022. I Adore NewJeans"))
    same(run("releases", "delete", newjeans))
    _state(run)
    same(run("cache", "update", "--force"), logs=False)
    _state(run)


USAGE_ERRORS: list[list[str]] = [
    [],
    ["lalala"],
    ["--lalala"],
    ["--config"],
    ["version", "extra"],
    ["version", "--verbose"],
    ["config"],
    ["config", "generate-completion"],
    ["config", "generate-completion", "powershell"],
    ["cache", "update", "extra"],
    ["cache", "update", "--foreground"],
    ["reflush", "a", "b"],
    ["reflush", "--lalala"],
    ["releases"],
    ["releases", "print"],
    ["releases", "print", "a", "b"],
    ["releases", "print-all", "a", "b"],
    ["releases", "edit"],
    ["releases", "edit", "a", "--apply"],
    ["releases", "edit", "a", "--apply", "nonexistent.toml"],
    ["releases", "edit", "a", "--resume"],
    ["releases", "set-rating"],
    ["releases", "set-rating", "a", "five"],
    ["releases", "set-rating", "a", "1", "2"],
    ["releases", "set-cover", "a"],
    ["releases", "run-rule"],
    ["releases", "run-rule", "--lalala", "a"],
    ["releases", "create-single"],
    ["tracks", "print"],
    ["tracks", "run-rule"],
    ["collages", "create"],
    ["collages", "rename", "a"],
    ["collages", "add-release", "a"],
    ["collages", "edit"],
    ["playlists", "add-track", "a"],
    ["playlists", "set-cover", "a"],
    ["artists", "print"],
    ["genres", "print", "a", "b"],
    ["rules", "run"],
    ["rules", "run", "m", "a", "--ignore"],
    ["rules", "run-stored", "extra"],
]


def test_usage_errors(run: Run) -> None:
    for args in USAGE_ERRORS:
        outcomes = run(*args)
        for implementation in IMPLEMENTATIONS:
            assert (outcomes[implementation].exit_code, outcomes[implementation].stdout) == (2, ""), (
                f"{implementation}: music {' '.join(args)}"
            )


COMPLETIONS = [
    "music ",
    "music re",
    "music lalala ",
    "music -",
    "music --",
    "music --c",
    "music --verbose ",
    "music --verbose -",
    "music --config ",
    "music --config conf",
    "music -c config.toml cache ",
    "music config ",
    "music config generate-completion ",
    "music config generate-completion z",
    "music cache update -",
    "music cache update --force -",
    "music fs ",
    "music fs mount --",
    "music reflush ",
    "music reflush --",
    "music reflush --rename --",
    "music releases ",
    "music releases set-",
    "music releases print ",
    "music releases print Test",
    "music releases print x ",
    "music releases edit -",
    "music releases edit --resume ",
    "music releases edit --apply fi",
    "music releases set-rating x ",
    "music releases set-rating x --",
    "music releases set-cover x cov",
    "music releases run-rule ",
    "music releases run-rule x ",
    "music releases run-rule x a ",
    "music releases run-rule x a -",
    "music releases create-single ",
    "music releases create-single -",
    "music tracks print-all ",
    "music tracks run-rule ",
    "music collages ",
    "music collages print ",
    "music collages add-release x ",
    "music collages edit x --",
    "music playlists set-cover x ",
    "music playlists edit x -",
    "music artists print ",
    "music rules ",
    "music rules run",
    "music rules run -",
    "music rules run --ignore ",
    "music rules run m a --ignore x --",
    "music rules run-stored --",
    "music 'releases' \"pri",
    "music --config=conf",
    "music collages edit x --apply=fi",
]


@pytest.mark.parametrize("line", COMPLETIONS)
def test_completion_requests(line: str) -> None:
    """
    The completion scripts that the Python CLI generated call the program back for the candidates.
    The Rust CLI answers them as the Python CLI did. The options that only one of the two has are
    left out: the short `-h` of clap, and the negated flags, which click completes in a second step.
    """
    words = line.split(" ")
    env = {
        **os.environ,
        "_MUSIC_COMPLETE": "bash_complete",
        "COMP_WORDS": line,
        "COMP_CWORD": str(len(words) - 1),
    }
    python = subprocess.run(
        [sys.executable, "-c", "from music_cli.cli import cli; cli(prog_name='music')"],
        env={**env, "MUSIC_IMPL": "python"},
        capture_output=True,
        text=True,
    )
    rust = subprocess.run(music_command("rust"), env=env, capture_output=True, text=True)
    assert (rust.returncode, rust.stderr) == (python.returncode, "") == (0, "")

    def candidates(stdout: str) -> list[str]:
        ignored = {"plain,-h", "plain,--no-rename", "plain,--no-extract-covers"}
        return sorted({line for line in stdout.splitlines() if line} - ignored)

    assert candidates(rust.stdout) == candidates(python.stdout)
