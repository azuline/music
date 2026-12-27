"""
The types of the Rust extension module, which is built from the music-py crate. `make typecheck`
verifies that this stub matches the built module.
"""

from typing import Final

__all__ = ["VERSION", "normalize_unicode"]

VERSION: Final[str]

def normalize_unicode(x: str) -> str: ...
