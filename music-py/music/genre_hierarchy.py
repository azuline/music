"""
The genre_hierarchy module holds the genre hierarchy of RateYourMusic: the parents and the children
of every genre. The tables are generated into the Rust library by scripts/rym-genres/generate.py.
"""

from music._rust import (
    IMMEDIATE_CHILD_GENRES as IMMEDIATE_CHILD_GENRES,
    TRANSITIVE_CHILD_GENRES as TRANSITIVE_CHILD_GENRES,
    TRANSITIVE_PARENT_GENRES as TRANSITIVE_PARENT_GENRES,
)
