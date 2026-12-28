"""
The common module is our ugly grab bag of common toys. Though a fully generalized common module is
_typically_ a bad idea, we have few enough things in it that it's OK for now.
"""

import dataclasses
import functools
import hashlib
import logging
import logging.handlers
import os
import os.path
import re
import sys
import unicodedata
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, cast

import appdirs

if TYPE_CHECKING:
    from music.config import Config

with (Path(__file__).parent / ".version").open("r") as fp:
    VERSION = fp.read().strip()


def _read_implementation() -> Literal["rust", "python"]:
    implementation = os.environ.get("MUSIC_IMPL", "rust")
    if implementation == "rust":
        return "rust"
    if implementation == "python":
        return "python"
    # Not a MusicError, because the implementation decides which class MusicError is.
    raise ValueError(f'Invalid MUSIC_IMPL environment variable {implementation!r}: must be "rust" or "python"')


# The library is being ported to Rust one function at a time. This is the implementation that the
# ported functions run: the Rust one by default, or the Python one that it replaces if the MUSIC_IMPL
# environment variable is "python". The test suite runs once on each, which holds the two to the same
# behavior. Functions that are not ported yet run in Python regardless.
IMPLEMENTATION: Literal["rust", "python"] = _read_implementation()


def _import_rust() -> Any:
    try:
        from music import _rust
    except ImportError as e:
        raise ImportError(
            "The Rust extension module music._rust is not built: run `make build`, "
            "or set MUSIC_IMPL=python to run the Python implementation"
        ) from e
    return _rust


def ported[F: Callable[..., Any]](fn: F) -> F:
    """
    Mark a function or a class as ported to Rust: replace it with the function or class of the same
    name in the `music._rust` extension module, unless the Python implementation is selected. The
    extension module is built from the music-py crate, whose `music/_rust.pyi` declares its types.
    """
    if IMPLEMENTATION == "python":
        return fn
    return cast(F, getattr(_import_rust(), fn.__name__))


def ported_as[F: Callable[..., Any]](name: str) -> Callable[[F], F]:
    """
    Mark a method as ported to Rust: replace it with a call to the function `name` in the
    `music._rust` extension module, unless the Python implementation is selected. The function takes
    the same arguments as the method, starting with `self` or `cls`.
    """

    def decorator(fn: F) -> F:
        if IMPLEMENTATION == "python":
            return fn
        rust_fn = getattr(_import_rust(), name)

        # A Rust function does not bind to an instance, so wrap it in a Python function, which does.
        @functools.wraps(fn)
        def method(*args: Any, **kwargs: Any) -> Any:
            return rust_fn(*args, **kwargs)

        return cast(F, method)

    return decorator


@ported
class MusicError(Exception):
    pass


@ported
class MusicExpectedError(MusicError):
    """These errors are printed without traceback."""

    pass


@ported
class GenreDoesNotExistError(MusicExpectedError):
    pass


@ported
class LabelDoesNotExistError(MusicExpectedError):
    pass


@ported
class DescriptorDoesNotExistError(MusicExpectedError):
    pass


@ported
class ArtistDoesNotExistError(MusicExpectedError):
    pass


@dataclasses.dataclass
class Artist:
    name: str
    alias: bool = False

    def __hash__(self) -> int:
        return hash((self.name, self.alias))


@dataclasses.dataclass
class ArtistMapping:
    main: list[Artist] = dataclasses.field(default_factory=list)
    guest: list[Artist] = dataclasses.field(default_factory=list)
    remixer: list[Artist] = dataclasses.field(default_factory=list)
    producer: list[Artist] = dataclasses.field(default_factory=list)
    composer: list[Artist] = dataclasses.field(default_factory=list)
    conductor: list[Artist] = dataclasses.field(default_factory=list)
    djmixer: list[Artist] = dataclasses.field(default_factory=list)

    @property
    def all(self) -> list[Artist]:
        return uniq(
            self.main + self.guest + self.remixer + self.producer + self.composer + self.conductor + self.djmixer
        )

    def dump(self) -> dict[str, Any]:
        return dataclasses.asdict(self)

    def items(self) -> Iterator[tuple[str, list[Artist]]]:
        yield "main", self.main
        yield "guest", self.guest
        yield "remixer", self.remixer
        yield "producer", self.producer
        yield "composer", self.composer
        yield "conductor", self.conductor
        yield "djmixer", self.djmixer


def flatten[T](xxs: list[list[T]]) -> list[T]:
    xs: list[T] = []
    for group in xxs:
        xs.extend(group)
    return xs


def uniq[T](xs: list[T]) -> list[T]:
    rv: list[T] = []
    seen: set[T] = set()
    for x in xs:
        if x not in seen:
            rv.append(x)
            seen.add(x)
    return rv


@ported
def normalize_unicode(x: str) -> str:
    """
    Normalize to NFC. Unicode can encode the same text in multiple ways: "é" is one codepoint in NFC
    and an "e" plus a combining accent in NFD. They look identical but compare unequal, so normalize
    all text that is compared against metadata.
    """
    return unicodedata.normalize("NFC", x)


ILLEGAL_FS_CHARS_REGEX = re.compile(r'[:\?<>\\*\|"\/]+')


def find_normalized_path(path: Path) -> Path:
    """
    Find the file whose name equals the passed in path's name after Unicode normalization. If there are
    several, prefer the exact name, and then the normalized name. If there is none, return the path with
    its name normalized.

    Some filesystems (ext4) treat the NFC and NFD forms of a name as two files, and MacOS programs often
    create files with NFD names, so a file is not always stored under its normalized name.
    """
    if path.exists():
        return path
    path = path.with_name(normalize_unicode(path.name))
    if not path.exists() and path.parent.is_dir():
        for f in path.parent.iterdir():
            if normalize_unicode(f.name) == path.name:
                return f
    return path


def is_adjacent_file(f: Path, source_path: Path) -> bool:
    """
    Whether a file (e.g. cover art) belongs to the collage/playlist file at source_path, meaning that
    they have the same stem after Unicode normalization. If another collage/playlist file has the exact
    stem of the file, then the file belongs to that one instead.
    """
    if normalize_unicode(f.stem) != normalize_unicode(source_path.stem):
        return False
    owner = f.with_suffix(source_path.suffix)
    return not owner.exists() or owner.samefile(source_path)


@ported
def sanitize_dirname(
    c: "Config",
    name: str,
    enforce_maxlen: bool,
    *,
    sanitize_diacritics: bool = False,
) -> str:
    """
    Replace illegal characters and truncate. We have 255 bytes in ext4, and we truncate to 240 in
    order to leave room for any collision numbers.

    enforce_maxlen is for host filesystems, which are sometimes subject to length constraints (e.g.
    ext4).
    """
    name = ILLEGAL_FS_CHARS_REGEX.sub("_", name)
    if enforce_maxlen:
        name = name.encode("utf-8")[: c.max_filename_bytes].decode("utf-8", "ignore").strip()
    if sanitize_diacritics:
        # Normalize to non-combined characters to strip the combination characters.
        name = "".join(c for c in unicodedata.normalize("NFD", name) if not unicodedata.combining(c))
    # Normalize to combined characters for remaining special characters. MacOS programs tend to pass
    # decomposed names instead, so the virtual filesystem normalizes the names it receives.
    return normalize_unicode(name)


@ported
def sanitize_filename(
    c: "Config",
    name: str,
    enforce_maxlen: bool,
    sanitize_diacritics: bool = False,
) -> str:
    """Same as sanitize dirname, except we preserve file extension."""
    name = ILLEGAL_FS_CHARS_REGEX.sub("_", name)
    if enforce_maxlen:
        # Preserve the extension.
        stem, ext = os.path.splitext(name)
        # But ignore if the extension is longer than 6 characters; that means it's probably bullshit.
        if len(ext.encode()) > 6:
            stem = name
            ext = ""
        stem = stem.encode("utf-8")[: c.max_filename_bytes].decode("utf-8", "ignore").strip()
        name = stem + ext
    if sanitize_diacritics:
        # Normalize to non-combined characters to strip the combination characters.
        name = "".join(c for c in unicodedata.normalize("NFD", name) if not unicodedata.combining(c))
    # Normalize to combined characters for remaining special characters. MacOS programs tend to pass
    # decomposed names instead, so the virtual filesystem normalizes the names it receives.
    return normalize_unicode(name)


def sha256_dataclass(dc: Any) -> str:
    hasher = hashlib.sha256()
    _rec_sha256_dataclass(hasher, dc)
    return hasher.hexdigest()


def _rec_sha256_dataclass(hasher: Any, value: Any) -> None:
    if dataclasses.is_dataclass(value):
        for field in sorted(value.__dataclass_fields__):  # Sort the fields for consistent order
            _rec_sha256_dataclass(hasher, getattr(value, field))
    elif isinstance(value, list):
        for item in value:
            _rec_sha256_dataclass(hasher, item)
    elif isinstance(value, dict):
        for k, v in sorted(value.items()):  # Sort the keys for consistent order
            hasher.update(str(k).encode())
            _rec_sha256_dataclass(hasher, v)
    else:
        hasher.update(str(value).encode())


__logging_initialized: set[str | None] = set()


def initialize_logging(logger_name: str | None = None, output: Literal["stderr", "file"] = "stderr") -> None:
    if logger_name in __logging_initialized:
        return
    __logging_initialized.add(logger_name)

    logger = logging.getLogger(logger_name)

    # appdirs by default has Unix log to $XDG_CACHE_HOME, but I'd rather write logs to $XDG_STATE_HOME.
    log_home = Path(appdirs.user_state_dir("music"))
    if appdirs.system == "darwin":
        log_home = Path(appdirs.user_log_dir("music"))

    log_home.mkdir(parents=True, exist_ok=True)
    log_file = log_home / "music.log"

    # Useful for debugging problems with the virtual FS, since pytest doesn't capture that debug logging
    # output.
    log_despite_testing = os.environ.get("LOG_TEST", False)

    # Add a logging handler for stdout unless we are testing. Pytest
    # captures logging output on its own, so by default, we do not attach our own.
    if "pytest" not in sys.modules or log_despite_testing:  # pragma: no cover
        simple_formatter = logging.Formatter(
            "[%(asctime)s] %(levelname)s: %(message)s",
            datefmt="%H:%M:%S",
        )
        verbose_formatter = logging.Formatter(
            "[ts=%(asctime)s.%(msecs)03d] [pid=%(process)d] [src=%(name)s:%(lineno)s] %(levelname)s: %(message)s",
            datefmt="%Y-%m-%d %H:%M:%S",
        )

        if output == "stderr":
            stream_handler = logging.StreamHandler(sys.stderr)
            stream_handler.setFormatter(simple_formatter if not log_despite_testing else verbose_formatter)
            logger.addHandler(stream_handler)

        if output == "file":
            file_handler = logging.handlers.RotatingFileHandler(
                log_file,
                maxBytes=20 * 1024 * 1024,
                backupCount=10,
            )
            file_handler.setFormatter(verbose_formatter)
            file_handler.setLevel(logging.INFO)
            logger.addHandler(file_handler)
