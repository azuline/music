import os
import subprocess
import sys

import pytest

from music.common import IMPLEMENTATION, VERSION, normalize_unicode, sanitize_dirname, sanitize_filename
from music.config import Config


def test_sanitize_diacritics(config: Config) -> None:
    assert sanitize_dirname(config, "Préludes", False, sanitize_diacritics=True) == "Preludes"
    assert sanitize_filename(config, "Préludes", False, sanitize_diacritics=True) == "Preludes"


def test_normalize_unicode() -> None:
    # Latin: e + combining acute.
    assert normalize_unicode("Pre\u0301ludes") == "Préludes"
    # Several combining marks on one base are reordered canonically and then composed.
    assert normalize_unicode("a\u0323\u0302") == "\u1ead"
    assert normalize_unicode("a\u0302\u0323") == "\u1ead"
    # Hangul: conjoining jamo compose into a syllable.
    assert normalize_unicode("\u1112\u1161\u11ab") == "한"
    # Kana: base + combining voiced sound mark.
    assert normalize_unicode("\u30ab\u3099") == "ガ"
    # Singletons decompose and do not recompose: the Angstrom sign becomes A with ring.
    assert normalize_unicode("\u212b") == "\u00c5"
    # Composition exclusions stay decomposed.
    assert normalize_unicode("\u0958") == "\u0915\u093c"
    # A combining mark with no base stays as it is.
    assert normalize_unicode("\u0301") == "\u0301"
    # Compatibility characters are not folded: this is NFC, not NFKC.
    assert normalize_unicode("ﬁ ① Ｆｕｌｌｗｉｄｔｈ ™ x²") == "ﬁ ① Ｆｕｌｌｗｉｄｔｈ ™ x²"
    # Normalized text is unchanged, including the empty string, astral characters, and NUL.
    for x in ["", "ascii", "Préludes", "한국어", "🎵", "a\0b"]:
        assert normalize_unicode(x) == x
    # Normalizing twice changes nothing.
    assert normalize_unicode(normalize_unicode("a\u0302\u0323 e\u0301")) == "\u1ead é"


def test_normalize_unicode_undecodable_filename() -> None:
    """
    Python decodes the undecodable bytes of a filename into lone surrogates. Such names reach
    normalize_unicode from directory listings, and must be normalized around the surrogates.
    """
    assert os.fsdecode(b"Pre\xcc\x81ludes \xff.mp3") == "Pre\u0301ludes \udcff.mp3"
    assert normalize_unicode("Pre\u0301ludes \udcff.mp3") == "Préludes \udcff.mp3"
    # A surrogate separates a base from a combining mark, so they do not compose across it.
    assert normalize_unicode("e\udcff\u0301") == "e\udcff\u0301"
    # Only surrogates, at the start, at the end, and adjacent to each other.
    assert normalize_unicode("\udcff") == "\udcff"
    assert normalize_unicode("\udc80\udcffe\u0301\ud800") == "\udc80\udcffé\ud800"
    # A high and a low surrogate stay two code points rather than joining into an astral one.
    assert normalize_unicode("e\u0301\ud83c\udfb5") == "é\ud83c\udfb5"
    assert len(normalize_unicode("\ud83c\udfb5")) == 2


def test_normalize_unicode_rejects_non_strings() -> None:
    for x in [b"bytes", None, 1]:
        with pytest.raises(TypeError):
            normalize_unicode(x)  # type: ignore[arg-type]


def test_implementation_selection() -> None:
    """MUSIC_IMPL selects whether the ported functions run in Rust or in Python."""
    # Print the implementation and whether a ported function is a Python function.
    script = (
        "import types, music, music.common; "
        "print(music.common.IMPLEMENTATION, isinstance(music.normalize_unicode, types.FunctionType), "
        "music.normalize_unicode('e\\u0301') == '\\u00e9')"
    )

    def run(music_impl: str | None) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in os.environ.items() if k != "MUSIC_IMPL"}
        if music_impl is not None:
            env["MUSIC_IMPL"] = music_impl
        return subprocess.run([sys.executable, "-c", script], env=env, capture_output=True, text=True)

    # Rust is the default.
    assert run(None).stdout == "rust False True\n"
    assert run("rust").stdout == "rust False True\n"
    assert run("python").stdout == "python True True\n"
    # Any other value is an error, rather than a silent fallback to either implementation.
    for invalid in ["", "Rust", "zig"]:
        proc = run(invalid)
        assert proc.returncode != 0
        assert f"Invalid MUSIC_IMPL environment variable {invalid!r}" in proc.stderr


def test_rust_extension_version() -> None:
    """The Cargo workspace version is the version of the Python package."""
    if IMPLEMENTATION == "python":
        pytest.skip("The Rust extension module is not required to be built")
    from music import _rust

    assert _rust.VERSION == VERSION


# Prints everything that is observable of the leaf types that are ported to Rust. Run under each
# implementation by test_implementations_agree.
DIFFERENTIAL_SCRIPT = r"""
import copy, hashlib, json, pickle
import music
from music import audiotags, collages, common, config, genre_hierarchy, playlists, releases, rule_parser, rules
from music import templates, tracks
from music.audiotags import MusicDate, MusicDateRange

print("# Errors")
for module in [audiotags, collages, common, config, playlists, releases, rule_parser, rules, templates, tracks]:
    for name, cls in sorted(vars(module).items()):
        if not (isinstance(cls, type) and issubclass(cls, common.MusicError) and cls.__module__ == module.__name__):
            continue
        if name == "RuleSyntaxError":
            # Constructed by the rule parser, which is not ported.
            print(cls.__module__, cls.__qualname__, [f"{b.__module__}.{b.__qualname__}" for b in cls.__mro__])
            continue
        args = ("message", "key") if name == "InvalidPathTemplateError" else ("message",)
        e = cls(*args)
        unpickled = pickle.loads(pickle.dumps(e))
        print(
            cls.__module__, cls.__qualname__, [f"{b.__module__}.{b.__qualname__}" for b in cls.__mro__],
            str(e), type(unpickled) is cls, str(unpickled), getattr(music, name, None) is cls,
        )
        try:
            raise e
        except common.MusicError as caught:
            assert caught is e

print("# MusicDate.parse")
for x in [
    "2021", " 2021\n", "+2021", "2_021", "90", "-5", "２０２１", "2021-07-08", "2021-07-08T12:34:56Z",
    "2021-00-00", "2021-13-99", "", " ", "hello", "2021-07", "2021-7-8", " 2021-07-08", "2021.5", None,
    "0", "0000", "12345", "2021-07-08 ", "2021-07-0a", "٢٠٢١",
]:
    d = MusicDate.parse(x)
    print(repr(x), repr(d), str(d))

print("# MusicDateRange.parse")
for x in [
    "1907", "1907-05-06", "1905-1912", "1905–1912", " 1905 - 1912 ", "1905/1912", "1905-10-01/1912-03-04",
    "1905-10-01 / 1912", "1905/1905-03-04", "1905-1905", "1905-10-01/1905-10-01", "1912-1905", "1905-03-04/1905",
    "1905-", "-1912", "1905/", "/1912", "1905/hello", "1905/1908/1912", "190-1912", "1905-10-01-1912-03-04", "",
    None,
]:
    d = MusicDateRange.parse(x)
    print(repr(x), repr(d), str(d))

print("# Date values")
dates = [
    MusicDate(2021), MusicDate(2021, 7), MusicDate(2021, None, 8), MusicDate(2021, 7, 8), MusicDate(2021, 0, 0),
    MusicDate(90), MusicDate(12345), MusicDate(year=1, month=2, day=3),
    MusicDateRange(MusicDate(1905), MusicDate(1912)),
    MusicDateRange(start=MusicDate(1905, 10, 1), end=MusicDate(1912, 3, 4)),
]
for d in dates:
    print(
        repr(d), str(d), d.year, d.month, d.day,
        pickle.loads(pickle.dumps(d)) == d, copy.copy(d) == d, copy.deepcopy(d) == d, hash(d) == hash(copy.copy(d)),
        [d == other for other in dates],
    )
print(len(set(dates + dates)), {MusicDate(2021): 1}[MusicDate(2021)])
print(MusicDate(2021) == 2021, MusicDate(2021) != MusicDate(2021, 1), MusicDate(2021) == "2021")
r = MusicDateRange(MusicDate(1905, 10, 1), MusicDate(1912))
print(r.start, r.end, r.start == MusicDate(1905, 10, 1), r == r.start)

print("# Genres")
for name in ["TRANSITIVE_PARENT_GENRES", "TRANSITIVE_CHILD_GENRES", "IMMEDIATE_CHILD_GENRES"]:
    table = getattr(genre_hierarchy, name)
    print(name, len(table), hashlib.sha256(json.dumps(table, sort_keys=True).encode()).hexdigest())
print(genre_hierarchy.TRANSITIVE_PARENT_GENRES["K-Pop"], genre_hierarchy.IMMEDIATE_CHILD_GENRES["Dance-Pop"])
"""


def test_implementations_agree() -> None:
    """The errors, dates, and genres of the Rust library are indistinguishable from those of Python."""

    def run(music_impl: str) -> str:
        env = {**os.environ, "MUSIC_IMPL": music_impl, "PYTHONHASHSEED": "0"}
        proc = subprocess.run([sys.executable, "-c", DIFFERENTIAL_SCRIPT], env=env, capture_output=True, text=True)
        assert proc.returncode == 0, proc.stderr
        return proc.stdout

    rust = run("rust").splitlines()
    assert len(rust) > 80
    assert rust == run("python").splitlines()
