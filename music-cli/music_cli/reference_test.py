"""
The command line interface, held to what the Python command line interface did, which it is the
port of.

`testdata/reference` holds what the Python program did with each command line of these tests, on
the same library: its standard output, its exit code, and its logs. The tests run the command lines
in order, and compare what a user observes byte for byte. The state that the library is left in is
compared through the commands that print it. The usage errors of a command line that does not
parse are the exception: they were worded by click, and are worded by clap, so only their exit
codes are checked.

The library is the one that the Python program built from the test data, with the IDs that it gave
to the releases and the tracks. It is kept in `testdata/reference/cli-library.tar.xz`.
"""

import os
import re
import subprocess
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest

from conftest import RECORD_REFERENCE, extract_reference, music_command, read_reference, update_reference


@dataclass
class Outcome:
    exit_code: int
    stdout: str
    stderr: str


Run = Callable[..., Outcome]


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
def run(isolated_dir: Path, request: pytest.FixtureRequest) -> Iterator[Run]:
    """
    Run a command line on the library, assert that its outcome is the one that the Python program
    had, and return it. The path of the library is replaced with `<root>` in the output, and the
    time of the logs with `<time>`. The logs are not compared if `logs` is false, and nothing is if
    `reference` is false.
    """
    root = isolated_dir / "library"
    recorded: list[Any] = []
    expected = [] if RECORD_REFERENCE else read_reference("cli")[request.node.name]

    def invoke(
        *args: str, stdin: str = "", env: dict[str, str] | None = None, logs: bool = True, reference: bool = True
    ) -> Outcome:
        res = subprocess.run(
            [*music_command(), "--config", str(root / "config.toml"), *args],
            input=stdin,
            capture_output=True,
            text=True,
            cwd=root,
            env={**os.environ, **(env or {})},
        )
        stderr = re.sub(r"^\[\d\d:\d\d:\d\d\]", "[<time>]", res.stderr, flags=re.MULTILINE)
        outcome = Outcome(
            exit_code=res.returncode,
            stdout=res.stdout.replace(str(root), "<root>"),
            stderr=stderr.replace(str(root), "<root>"),
        )
        if not reference:
            return outcome
        recorded.append([list(args), outcome.exit_code, outcome.stdout, outcome.stderr])
        if RECORD_REFERENCE:
            return outcome
        expected_args, exit_code, stdout, stderr = expected[len(recorded) - 1]
        assert list(args) == expected_args
        assert outcome.stdout == stdout
        assert outcome.exit_code == exit_code
        if logs:
            assert outcome.stderr == stderr
        return outcome

    (root / "mount").mkdir(parents=True)
    extract_reference("cli-library", root / "source")
    (root / "config.toml").write_text(_config(root))
    invoke("cache", "update", logs=False)
    yield invoke
    if RECORD_REFERENCE:
        update_reference("cli", request.node.name, recorded)
    else:
        assert len(recorded) == len(expected)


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
            run(*args)
        except AssertionError as e:
            raise AssertionError(f"music {' '.join(args)}") from e
    # Nothing was written.
    assert run("cache", "update").stderr == ""


def test_unicode(run: Run, isolated_dir: Path) -> None:
    # Names outside of ASCII, in the composed and in the decomposed form.
    run("releases", "run-rule", "--yes", "source/Test Release 1", "releasetitle/replace:Rosé 花樣年華 🎵")
    run(
        "releases",
        "run-rule",
        "--yes",
        "source/Test Release 1",
        "label/replace:Cafe\u0301",
        "genre/add:Ye\u0301-Ye\u0301",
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
            run(*args)
        except AssertionError as e:
            raise AssertionError(f"music {' '.join(args)}") from e
    assert (
        "Ros\\u00e9 \\u82b1\\u6a23\\u5e74\\u83ef \\ud83c\\udfb5"
        in run("releases", "print", "source/Test Release 1").stdout
    )

    # Collages and playlists with such names, addressed by name and by path.
    for form in ["Rosé", "Rose\u0301"]:
        run("collages", "create", form)
        run("collages", "add-release", form, "source/Test Release 1")
        run("collages", "print", form)
        run("collages", "edit", "--print", form)
        run("playlists", "create", form)
        # The Python library logs the track that is already in the playlist as a Python object.
        run("playlists", "add-track", form, "source/Test Release 1/01.m4a", logs=False)
        run("playlists", "print", form)
    run("collages", "print", "source/!collages/Rosé.toml")
    run("collages", "print-all")
    run("playlists", "print-all")
    assert sorted(p.name for p in (isolated_dir / "library" / "source" / "!collages").iterdir()) == [
        "Rose Gold.toml",
        "Rosé.toml",
    ]


def _state(run: Run) -> None:
    """Assert that the two libraries are in the same state."""
    run("releases", "print-all")
    run("collages", "print-all")
    run("playlists", "print-all")
    # And that the caches were in sync with them.
    run("cache", "update")
    run("releases", "print-all")


def test_mutations(run: Run, isolated_dir: Path) -> None:
    """A walk through the commands that write, comparing the outcome and the library after each step."""
    blackpink = "source/Test Release 1"
    newjeans = "source/Test Release 3"

    # Releases.
    run("releases", "toggle-new", blackpink)
    run("releases", "toggle-favorite", blackpink)
    run("releases", "set-rating", blackpink, "80")
    run("releases", "set-rating", newjeans, "101")
    run("releases", "set-rating", newjeans, "0")
    run("releases", "set-rating", newjeans, "--clear")
    run("releases", "set-rating", newjeans, "50", "--clear")
    _state(run)
    (isolated_dir / "library" / "art.jpg").write_bytes(b"jpg")
    (isolated_dir / "library" / "art.txt").write_bytes(b"txt")
    run("releases", "set-cover", blackpink, "art.jpg")
    run("releases", "set-cover", blackpink, "art.txt")
    # An unexpected error is a traceback in Python.
    run("releases", "set-cover", blackpink, "nonexistent.jpg", logs=False)
    run("releases", "set-cover", "lalala", "art.jpg")
    _state(run)
    run("releases", "delete-cover", blackpink)
    run("releases", "delete-cover", blackpink)
    _state(run)

    # The rules engine, with each way of answering the confirmation prompt.
    run("releases", "run-rule", blackpink, "genre/add:Declined", stdin="n\n")
    run("releases", "run-rule", blackpink, "genre/add:Aborted")
    run("releases", "run-rule", blackpink, "genre/add:Asked Twice", stdin="maybe\n\n")
    run("releases", "run-rule", "-y", blackpink, "releasetitle/replace:I Love Rosé", "label/add:YG")
    run(
        "tracks",
        "run-rule",
        f"{blackpink}/01.m4a",
        "tracktitle/replace:Whistle",
        "trackartist/add:Rosé",
        stdin="y\n",
    )
    run("tracks", "run-rule", "--yes", f"{blackpink}/02.m4a", "tracktitle/replace:")
    _state(run)
    run("rules", "run", "releasetitle:NewJeans", "genre/add:Stored", "releasedate/replace:2022", stdin="YES\n")
    run("rules", "run", "--yes", "not releasetitle:NewJeans", "tracktitle/sed:^Track:Song", "-i", "tracknumber:^1$")
    run("rules", "run", "--yes", "releasetitle:NewJeans", "genre/add:Stored")
    _state(run)
    with (isolated_dir / "library" / "config.toml").open("a") as fp:
        fp.write(
            '\n[[stored_metadata_rules]]\nmatcher = "releasetitle:Carly"\nactions = ["descriptor/add:Stored"]\n'
            '\n[[stored_metadata_rules]]\nmatcher = "genre:^Stored$"\nactions = ["genre/delete"]\nignore = ["tracknumber:^9$"]\n'
        )
    # The configuration changed, so the first command rebuilds the cache.
    run("releases", "print-all", logs=False)
    run("rules", "run-stored", "--dry-run")
    run("rules", "run-stored", stdin="y\nn\n")
    run("rules", "run-stored", "--yes")
    _state(run)

    # Edits.
    toml = run("releases", "edit", "--print", newjeans).stdout
    run("releases", "edit", "--apply", "-", newjeans, stdin=toml)
    run("releases", "edit", "--apply", "-", newjeans, stdin=toml.replace("I Love NewJeans", "I Like NewJeans"))
    run("releases", "edit", "-p", "-a", "-", newjeans, stdin=toml)
    _state(run)
    editor = isolated_dir / "editor"
    editor.write_text("#!/bin/sh\nsed -i.bak 's/I Like NewJeans/I Adore NewJeans/' \"$1\"\n")
    editor.chmod(0o755)
    run("releases", "edit", newjeans, env={"EDITOR": str(editor), "VISUAL": ""})
    run("releases", "edit", newjeans, env={"EDITOR": "true", "VISUAL": ""})
    _state(run)

    # Collages.
    run("collages", "create", "Black Pink")
    run("collages", "create", "Black Pink")
    run("collages", "add-release", "Black Pink", blackpink)
    run("collages", "add-release", "Black Pink", blackpink)
    run("collages", "add-release", "Black Pink", newjeans)
    run("collages", "add-release", "lalala", newjeans)
    run("collages", "add-release", "Black Pink", "lalala")
    lines = run("collages", "edit", "--print", "Black Pink").stdout.splitlines()
    run("collages", "edit", "--apply", "-", "Black Pink", stdin="\n".join(lines[::-1]))
    run("collages", "edit", "--apply", "-", "Black Pink", stdin="lalala\n")
    run("collages", "print", "Black Pink")
    run("collages", "rename", "Black Pink", "Rose Gold")
    run("collages", "rename", "source/!collages/Black Pink.toml", "Pink Venom")
    run("collages", "remove-release", "Pink Venom", newjeans)
    run("collages", "remove-release", "Pink Venom", newjeans)
    _state(run)
    run("collages", "delete", "Pink Venom")
    run("collages", "delete", "Pink Venom")
    _state(run)

    # Playlists.
    run("playlists", "create", "Turtle Rabbit")
    run("playlists", "create", "Turtle Rabbit")
    run("playlists", "add-track", "Turtle Rabbit", f"{blackpink}/01.m4a")
    # The Python library logs the track that is already in the playlist as a Python object.
    run("playlists", "add-track", "Turtle Rabbit", f"{blackpink}/01.m4a", logs=False)
    run("playlists", "add-track", "Turtle Rabbit", f"{newjeans}/02.m4a")
    run("playlists", "add-track", "Turtle Rabbit", "lalala")
    lines = run("playlists", "edit", "--print", "Turtle Rabbit").stdout.splitlines()
    run("playlists", "edit", "--apply", "-", "Turtle Rabbit", stdin="\n".join(lines[::-1]))
    run("playlists", "set-cover", "Turtle Rabbit", "art.jpg")
    run("playlists", "set-cover", "Turtle Rabbit", "art.txt")
    run("playlists", "print", "Turtle Rabbit")
    run("playlists", "delete-cover", "Turtle Rabbit")
    # The Python library logs a rename before it finds that it cannot be done.
    run("playlists", "rename", "Turtle Rabbit", "Lala Lisa", logs=False)
    run("playlists", "rename", "Turtle Rabbit", "Money")
    run("playlists", "remove-track", "Money", f"{newjeans}/02.m4a")
    _state(run)
    run("playlists", "delete", "source/!playlists/Money.toml")
    _state(run)

    # Reflushes.
    run("reflush", newjeans)
    run("reflush", "--rename", "--no-rename", newjeans)
    run("reflush", "--extract-covers", blackpink)
    _state(run)
    run("reflush", "--rename", "--no-extract-covers")
    names = sorted(p.name for p in (isolated_dir / "library" / "source").iterdir() if p.name[0] != "!")
    assert names == [
        "BLACKPINK - 1990. I Love Rose [FAVORITE]",
        "Carly Rae Jepsen - 1990. I Love Carly",
        "NewJeans - 2022. I Adore NewJeans",
    ]
    _state(run)

    run("releases", "delete", "source/NewJeans - 2022. I Adore NewJeans")
    run("releases", "delete", newjeans)
    _state(run)
    run("cache", "update", "--force", logs=False)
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
        outcome = run(*args, reference=False)
        assert (outcome.exit_code, outcome.stdout) == (2, ""), f"music {' '.join(args)}"


RECORDING_COMMAND: list[str] | None = None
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
    left out: the short `-h` of clap, and the negated flags, which click completed in a second step.
    """
    words = line.split(" ")
    env = {
        **os.environ,
        "_MUSIC_COMPLETE": "bash_complete",
        "COMP_WORDS": line,
        "COMP_CWORD": str(len(words) - 1),
    }
    res = subprocess.run(RECORDING_COMMAND or music_command(), env=env, capture_output=True, text=True)
    assert (res.returncode, res.stderr) == (0, "")
    ignored = {"plain,-h", "plain,--no-rename", "plain,--no-extract-covers"}
    candidates = sorted({line for line in res.stdout.splitlines() if line} - ignored)
    if RECORD_REFERENCE:
        update_reference("cli-completions", line, candidates)
        return
    assert candidates == read_reference("cli-completions")[line]
