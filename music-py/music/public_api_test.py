"""Tests that the whole public API of `music` is served by the selected implementation."""

import dataclasses
import inspect
import os
import subprocess
import sys

import music
from music import _rust
from music.common import IMPLEMENTATION

# The exports that are Python under both implementations: the data that the functions exchange, and
# the logging setup of the Python process.
PYTHON_FUNCTIONS = {"initialize_logging"}
PYTHON_CLASSES = {"RuleSyntaxError"}


def test_public_functions_and_errors_are_served_by_the_implementation() -> None:
    functions = {n for n in music.__all__ if inspect.isroutine(getattr(music, n))}
    classes = {n for n in music.__all__ if inspect.isclass(getattr(music, n))}
    dataclass_names = {n for n in classes if dataclasses.is_dataclass(getattr(music, n))}
    # The errors, and under the Rust implementation, the value classes that it defines.
    errors = classes - dataclass_names
    assert len(functions) >= 80
    assert len(errors) > 20

    rust = {n for n in functions | errors if getattr(_rust, n, None) is getattr(music, n)}
    if IMPLEMENTATION == "rust":
        assert (functions | errors) - rust == PYTHON_FUNCTIONS | PYTHON_CLASSES
    else:
        assert rust == set()


def test_implementations_export_the_same_api() -> None:
    # The names, the kinds, and the parameters of the functions.
    script = (
        "import inspect, json, music\n"
        "def kind(o):\n"
        "    return 'class' if inspect.isclass(o) else 'function' if inspect.isroutine(o) else type(o).__name__\n"
        "def params(o):\n"
        "    try:\n"
        "        return [[p.name, p.kind.name, p.default is not p.empty] for p in inspect.signature(o).parameters.values()]\n"
        "    except (TypeError, ValueError):\n"
        "        return None\n"
        "print(json.dumps({n: [kind(getattr(music, n)), inspect.isroutine(getattr(music, n)) and params(getattr(music, n))] for n in sorted(music.__all__)}))\n"
    )
    exports = {
        implementation: subprocess.run(
            [sys.executable, "-c", script],
            env={**os.environ, "MUSIC_IMPL": implementation},
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        for implementation in ["python", "rust"]
    }
    assert exports["rust"] == exports["python"]
