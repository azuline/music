#!/usr/bin/env python

import json
import logging
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

logger = logging.getLogger()
# logger.setLevel(logging.INFO)
logger.setLevel(logging.DEBUG)
formatter = logging.Formatter(
    "[%(asctime)s] %(levelname)s: %(message)s",
    datefmt="%H:%M:%S",
)
stream_handler = logging.StreamHandler(sys.stderr)
stream_handler.setFormatter(formatter)
logger.addHandler(stream_handler)


GENRES_FILE = Path(__file__).parent / "rym.txt"


@dataclass
class Genre:
    # Abuse Python's everything-is-a-reference.
    name: str
    parents: list["Genre"]
    children: list["Genre"]

    def __repr__(self) -> str:
        return f"Genre(name='{self.name}', parents=[{len(self.parents)}], children=[{len(self.children)}])"


# The upstream file has three top-level sections: Descriptors, Genres, and Scenes & Movements. The
# genre hierarchy is built from Genres and Scenes & Movements: RYM tags releases with scenes the same
# way as genres, and scenes were part of the genre tree before RYM split them out. The section
# headers themselves are not genres.
GENRE_SECTIONS = {"Genres", "Scenes & Movements"}

raw_text: list[str] = []
in_genre_section = False
with GENRES_FILE.open("r") as fp:
    for line in fp.read().splitlines():
        if not line.startswith(" "):
            in_genre_section = line in GENRE_SECTIONS
        elif in_genre_section:
            raw_text.append(line.removeprefix("    "))
assert raw_text, f"No genre sections found in {GENRES_FILE}"

# A DAG of genres. Genres can have multiple parents; thus, this is not a tree.
genres: dict[str, Genre] = {}
# State as we iterate. Stores the immediate parental lineage of the previous node.
current_parents: list[Genre] = []

for line in raw_text:
    logger.debug(f"Handling {line=}")
    logger.debug(f"    {current_parents=}")
    indent = (len(line) - len(line.lstrip(" "))) // 4
    logger.debug(f"    {indent=}")
    genre_name = line.removesuffix("::genre").lstrip(" ")
    logger.debug(f"    {genre_name=}")
    # Get the parent of the current node.
    parent = current_parents[indent - 1] if indent else None
    logger.debug(f"    {parent=}")
    # Get or create the Genre object.
    try:
        genre = genres[genre_name]
        logger.debug(f"    Found existing {genre=}")
    except KeyError:
        genre = Genre(
            name=genre_name,
            parents=[],
            children=[],
        )
        genres[genre_name] = genre
        logger.debug(f"    Created new {genre=}")
    # Update the parent's children.
    if parent:
        # The RYM doc has parents being labels and childrens being `::genre`s. We just treat
        # everything as genres; consequentally, all parents have themselves as children. Remedy that
        # here.
        if genre == parent:
            continue
        genre.parents.append(parent)
        logger.debug("    Updated child's parent list")
        parent.children.append(genre)
        logger.debug("    Updated parent's child list")
    # Update the parents and index of the current node.
    current_parents = current_parents[:indent]
    current_parents.append(genre)
    logger.debug(f"    Finished, updating {current_parents=}")

# Sort genres.
genres = dict(sorted(genres.items()))

# Genres is now assembled. Let's assemble write our outputs.
#
# 1. A mapping from child to all transitive parent genres. This is for populating the `parent_genres`
#    field and including all sub-genres in the top-level parent.
# 2. A mapping from parent to all transitive child genres. This is for existence checking of parent
#    genres.
# 3. A mapping from parent to immediate child genres. This is for populating the virtual
#    filesystem's genre sub-directories.

logger.debug("=== BUILDING LISTS ===")

BLACKLISTED = {"Uncategorised", "Descriptor"}

TRANSITIVE_PARENTS: dict[str, list[str]] = {}
for g in genres.values():
    if g.name in BLACKLISTED:
        continue
    # Do a graph traversal to get all the transitive parents.
    parents: set[str] = set()
    unvisited: list[str] = [g.name]
    logger.debug(f"Processing {g=}")
    while unvisited:
        cur = unvisited.pop()
        if cur in BLACKLISTED:
            continue
        cur_parents = {x.name for x in genres[cur].parents} - parents
        logger.debug(f"    Found new transitive parents {cur_parents=}")
        parents.update(cur_parents)
        unvisited.extend(cur_parents)
    TRANSITIVE_PARENTS[g.name] = sorted(parents - BLACKLISTED)

TRANSITIVE_CHILDREN: dict[str, list[str]] = {}
for g in genres.values():
    if g.name in BLACKLISTED:
        continue
    # Do a graph traversal to get all the transitive children.
    children: set[str] = set()
    unvisited = [g.name]
    logger.debug(f"Processing {g=}")
    while unvisited:
        cur = unvisited.pop()
        if cur in BLACKLISTED:
            continue
        cur_children = {x.name for x in genres[cur].children} - children
        logger.debug(f"    Found new transitive children {cur_children=}")
        children.update(cur_children)
        unvisited.extend(cur_children)
    TRANSITIVE_CHILDREN[g.name] = sorted(children - BLACKLISTED)

IMMEDIATE_CHILDREN: dict[str, list[str]] = {}
for g in genres.values():
    if g.name in BLACKLISTED:
        continue
    IMMEDIATE_CHILDREN[g.name] = sorted({x.name for x in g.children} - BLACKLISTED)

OUT_PATH_PYTHON = Path(os.environ["MUSIC_ROOT"]) / "music-py" / "music" / "genre_hierarchy.py"
with OUT_PATH_PYTHON.open("w") as fp:
    fp.write(f"""\
# THIS FILE WAS GENERATED BY scripts/rym-genres/generate.py. DO NOT EDIT.

from music.common import IMPLEMENTATION

TRANSITIVE_PARENT_GENRES: dict[str, list[str]] = {repr(TRANSITIVE_PARENTS)}

TRANSITIVE_CHILD_GENRES: dict[str, list[str]] = {repr(TRANSITIVE_CHILDREN)}

IMMEDIATE_CHILD_GENRES: dict[str, list[str]] = {repr(IMMEDIATE_CHILDREN)}

# The same hierarchy is generated into the Rust library, which is the one that is used unless the
# Python implementation is selected. See `ported` in music/common.py.
if IMPLEMENTATION == "rust":
    from music import _rust

    TRANSITIVE_PARENT_GENRES = _rust.TRANSITIVE_PARENT_GENRES
    TRANSITIVE_CHILD_GENRES = _rust.TRANSITIVE_CHILD_GENRES
    IMMEDIATE_CHILD_GENRES = _rust.IMMEDIATE_CHILD_GENRES
""")
subprocess.run(["ruff", "format", str(OUT_PATH_PYTHON)], check=True)


def rust_table(name: str, doc: str, table: dict[str, list[str]]) -> str:
    # JSON string literals are valid Rust string literals for the characters that genres are made of.
    def literal(x: str) -> str:
        return json.dumps(x, ensure_ascii=False)

    # Sorted by code point, which is the order that Rust compares strings in.
    rows = "".join(f"    ({literal(k)}, &[{', '.join(literal(v) for v in vs)}]),\n" for k, vs in sorted(table.items()))
    return f"/// {doc}\n#[rustfmt::skip]\npub static {name}: &[(&str, &[&str])] = &[\n{rows}];\n"


OUT_PATH_RUST = Path(os.environ["MUSIC_ROOT"]) / "music-core" / "src" / "genre_hierarchy.rs"
with OUT_PATH_RUST.open("w") as fp:
    fp.write(f"""\
//! The genre hierarchy of RateYourMusic: the parents and the children of every genre.
//!
//! Each table is sorted by genre, and is looked up with the function of the same name.
// THIS FILE WAS GENERATED BY scripts/rym-genres/generate.py. DO NOT EDIT.

/// All the transitive parents of a genre, sorted. None if the genre is not in the hierarchy.
pub fn transitive_parent_genres(genre: &str) -> Option<&'static [&'static str]> {{
    lookup(TRANSITIVE_PARENT_GENRES, genre)
}}

/// All the transitive children of a genre, sorted. None if the genre is not in the hierarchy.
pub fn transitive_child_genres(genre: &str) -> Option<&'static [&'static str]> {{
    lookup(TRANSITIVE_CHILD_GENRES, genre)
}}

/// The immediate children of a genre, sorted. None if the genre is not in the hierarchy.
pub fn immediate_child_genres(genre: &str) -> Option<&'static [&'static str]> {{
    lookup(IMMEDIATE_CHILD_GENRES, genre)
}}

type Table = [(&'static str, &'static [&'static str])];

fn lookup(table: &'static Table, genre: &str) -> Option<&'static [&'static str]> {{
    table.binary_search_by_key(&genre, |(genre, _)| genre).ok().map(|i| table[i].1)
}}

{
        rust_table(
            "TRANSITIVE_PARENT_GENRES",
            "A mapping from child to all transitive parent genres. This is for populating the parent "
            "genres of a release\n/// and including all sub-genres in the top-level parent.",
            TRANSITIVE_PARENTS,
        )
    }
{
        rust_table(
            "TRANSITIVE_CHILD_GENRES",
            "A mapping from parent to all transitive child genres. This is for existence checking of parent genres.",
            TRANSITIVE_CHILDREN,
        )
    }
{
        rust_table(
            "IMMEDIATE_CHILD_GENRES",
            "A mapping from parent to immediate child genres. This is for populating the virtual "
            "filesystem's genre\n/// sub-directories.",
            IMMEDIATE_CHILDREN,
        )
    }
#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn test_tables_are_sorted_for_lookup() {{
        for table in [TRANSITIVE_PARENT_GENRES, TRANSITIVE_CHILD_GENRES, IMMEDIATE_CHILD_GENRES] {{
            assert!(table.is_sorted_by(|a, b| a.0 < b.0));
            // Every genre is in every table and can be found.
            assert_eq!(table.len(), TRANSITIVE_PARENT_GENRES.len());
            for (genre, related) in table {{
                assert_eq!(lookup(table, genre), Some(*related));
            }}
        }}
    }}

    #[test]
    fn test_lookup() {{
        assert_eq!(transitive_parent_genres("Dance-Pop"), Some(&["Dance", "Pop"][..]));
        assert_eq!(transitive_parent_genres("Pop"), Some(&[][..]));
        assert_eq!(immediate_child_genres("Dance-Punk"), Some(&["Dance-Punk Revival"][..]));
        assert!(transitive_child_genres("Dance").unwrap().contains(&"Bubblegum Dance"));
        assert!(!immediate_child_genres("Dance").unwrap().contains(&"Bubblegum Dance"));
        // Lookups are exact.
        assert_eq!(transitive_parent_genres("dance-pop"), None);
        assert_eq!(transitive_child_genres("Not a Genre"), None);
        assert_eq!(immediate_child_genres(""), None);
    }}

    #[test]
    fn test_parents_and_children_are_inverses() {{
        for (genre, parents) in TRANSITIVE_PARENT_GENRES {{
            for parent in *parents {{
                assert!(transitive_child_genres(parent).unwrap().contains(genre), "{{genre}} is a child of {{parent}}");
            }}
        }}
        for (genre, children) in TRANSITIVE_CHILD_GENRES {{
            for child in *children {{
                assert!(transitive_parent_genres(child).unwrap().contains(genre), "{{genre}} is a parent of {{child}}");
            }}
        }}
        for (genre, children) in IMMEDIATE_CHILD_GENRES {{
            for child in *children {{
                assert!(transitive_child_genres(genre).unwrap().contains(child), "{{child}} is a child of {{genre}}");
            }}
        }}
    }}
}}
""")
subprocess.run(["rustfmt", "--edition", "2024", str(OUT_PATH_RUST)], check=True)
