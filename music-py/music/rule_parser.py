"""
The rule_parser module provides a parser for the rules engine's DSL.

This is split out from the rules engine in order to avoid a dependency cycle between the config
module and the rules module.
"""

from __future__ import annotations

import dataclasses
import re
from collections.abc import Sequence
from typing import Literal

from music import _rust
from music._rust import (
    InvalidRuleError as InvalidRuleError,
    list_matchers as list_matchers,
)
from music.common import uniq


class RuleSyntaxError(InvalidRuleError):
    def __init__(self, *, rule_name: str, rule: str, index: int, feedback: str) -> None:
        self.rule_name = rule_name
        self.rule = rule
        self.index = index
        self.feedback = feedback
        super().__init__(str(self))

    def __str__(self) -> str:
        return self._format(caret="^", feedback=self.feedback)

    @property
    def str_click(self) -> str:
        """The same error message as `str(self)`, but styled for display in a terminal."""
        return self._format(
            caret="\x1b[31m^\x1b[0m",
            feedback=f"\x1b[1m{self.feedback}\x1b[0m",
        )

    def _format(self, *, caret: str, feedback: str) -> str:
        return f"""\
Failed to parse {self.rule_name}, invalid syntax:

    {self.rule}
    {" " * self.index}{caret}
    {" " * self.index}{feedback}
"""


Tag = Literal[
    "tracktitle",
    "trackartist[main]",
    "trackartist[guest]",
    "trackartist[remixer]",
    "trackartist[producer]",
    "trackartist[composer]",
    "trackartist[conductor]",
    "trackartist[djmixer]",
    "tracknumber",
    "tracktotal",
    "discnumber",
    "disctotal",
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "catalognumber",
    "media",
    "edition",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "new",
    "favorite",
    "rating",
    "collage",
    "playlist",
]

ExpandableTag = Tag | Literal["artist", "trackartist", "releaseartist"]

# Map of a tag to its "resolved" tags. Most tags simply resolve to themselves; however, we let
# certain tags be aliases for multiple other tags, purely for convenience.
ALL_TAGS: dict[ExpandableTag, list[Tag]] = {
    "tracktitle": ["tracktitle"],
    "trackartist": [
        "trackartist[main]",
        "trackartist[guest]",
        "trackartist[remixer]",
        "trackartist[producer]",
        "trackartist[composer]",
        "trackartist[conductor]",
        "trackartist[djmixer]",
    ],
    "trackartist[main]": ["trackartist[main]"],
    "trackartist[guest]": ["trackartist[guest]"],
    "trackartist[remixer]": ["trackartist[remixer]"],
    "trackartist[producer]": ["trackartist[producer]"],
    "trackartist[composer]": ["trackartist[composer]"],
    "trackartist[conductor]": ["trackartist[conductor]"],
    "trackartist[djmixer]": ["trackartist[djmixer]"],
    "tracknumber": ["tracknumber"],
    "tracktotal": ["tracktotal"],
    "discnumber": ["discnumber"],
    "disctotal": ["disctotal"],
    "releasetitle": ["releasetitle"],
    "releaseartist": [
        "releaseartist[main]",
        "releaseartist[guest]",
        "releaseartist[remixer]",
        "releaseartist[producer]",
        "releaseartist[composer]",
        "releaseartist[conductor]",
        "releaseartist[djmixer]",
    ],
    "releaseartist[main]": ["releaseartist[main]"],
    "releaseartist[guest]": ["releaseartist[guest]"],
    "releaseartist[remixer]": ["releaseartist[remixer]"],
    "releaseartist[producer]": ["releaseartist[producer]"],
    "releaseartist[composer]": ["releaseartist[composer]"],
    "releaseartist[conductor]": ["releaseartist[conductor]"],
    "releaseartist[djmixer]": ["releaseartist[djmixer]"],
    "releasetype": ["releasetype"],
    "releasedate": ["releasedate"],
    "originaldate": ["originaldate"],
    "compositiondate": ["compositiondate"],
    "recordingdate": ["recordingdate"],
    "edition": ["edition"],
    "catalognumber": ["catalognumber"],
    "media": ["media"],
    "genre": ["genre"],
    "secondarygenre": ["secondarygenre"],
    "descriptor": ["descriptor"],
    "label": ["label"],
    "new": ["new"],
    "favorite": ["favorite"],
    "rating": ["rating"],
    "collage": ["collage"],
    "playlist": ["playlist"],
    "artist": [
        "trackartist[main]",
        "trackartist[guest]",
        "trackartist[remixer]",
        "trackartist[producer]",
        "trackartist[composer]",
        "trackartist[conductor]",
        "trackartist[djmixer]",
        "releaseartist[main]",
        "releaseartist[guest]",
        "releaseartist[remixer]",
        "releaseartist[producer]",
        "releaseartist[composer]",
        "releaseartist[conductor]",
        "releaseartist[djmixer]",
    ],
}

MODIFIABLE_TAGS: list[Tag] = [
    "tracktitle",
    "trackartist[main]",
    "trackartist[guest]",
    "trackartist[remixer]",
    "trackartist[producer]",
    "trackartist[composer]",
    "trackartist[conductor]",
    "trackartist[djmixer]",
    "tracknumber",
    "discnumber",
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "new",
    "favorite",
    "rating",
]

SINGLE_VALUE_TAGS: list[Tag] = [
    "tracktitle",
    "tracknumber",
    "tracktotal",
    "discnumber",
    "disctotal",
    "releasetitle",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "new",
    "favorite",
    "rating",
]

RELEASE_TAGS: list[Tag] = [
    "releasetitle",
    "releaseartist[main]",
    "releaseartist[guest]",
    "releaseartist[remixer]",
    "releaseartist[producer]",
    "releaseartist[composer]",
    "releaseartist[conductor]",
    "releaseartist[djmixer]",
    "releasetype",
    "releasetype",
    "releasedate",
    "originaldate",
    "compositiondate",
    "recordingdate",
    "edition",
    "catalognumber",
    "media",
    "genre",
    "secondarygenre",
    "descriptor",
    "label",
    "disctotal",
    "new",
    "favorite",
    "rating",
    "collage",
]

# The collages that a release is in and the playlists that a track is in. They are stored in the
# collages and playlists rather than on the release or track, so they can only be matched on.
COLLECTION_TAGS: list[Tag] = ["collage", "playlist"]


@dataclasses.dataclass
class ReplaceAction:
    """
    Replaces the matched tag with `replacement`. For multi-valued tags, `;` is treated as a
    delimiter between multiple replacement values.
    """

    replacement: str


@dataclasses.dataclass
class SedAction:
    """
    Executes a regex substitution on a tag value.
    """

    src: re.Pattern[str]
    dst: str


@dataclasses.dataclass
class SplitAction:
    """
    Splits a tag into multiple tags on the provided delimiter. This action is only allowed on
    multi-value tags.
    """

    delimiter: str


@dataclasses.dataclass
class AddAction:
    """
    Adds a value to the tag. This action is only allowed on multi-value tags. If the value already
    exists, this action No-Ops.
    """

    value: str


@dataclasses.dataclass
class DeleteAction:
    """
    Deletes the tag value.
    """


@dataclasses.dataclass
class CopyAction:
    """
    Copies the value of the `source` tag into the tag(s) being acted upon. Optionally applies a sed
    substitution to the copied value before writing it to the destination tag(s).

    Unlike other actions, the copy action overwrites the destination tag(s) wholesale with the
    source tag's value. When a pattern is set on the action, it filters the source values (the
    values being copied), since the destination is fully overwritten.
    """

    source: Tag
    sed: SedAction | None = None


# All concrete (non-alias) tags. These are the tags that may be used as a copy action's source. We
# allow all of the tags that are stored on the release or track, including non-modifiable tags such
# as `tracktotal`, since we only read from the source tag.
COPYABLE_TAGS: list[Tag] = uniq([rt for resolved in ALL_TAGS.values() for rt in resolved if rt not in COLLECTION_TAGS])


@dataclasses.dataclass(slots=True)
class Pattern:
    # Substring match with support for `^$` strict start / strict end matching.
    needle: str
    strict_start: bool = False
    strict_end: bool = False
    case_insensitive: bool = False

    def __init__(
        self,
        # The starting `^` and the trailing `$` are parsed to set strict_start/strict_end if they
        # are not passed explicitly. If they are passed explicitly, the needle is untouched. They
        # can be escaped with backslashes.
        needle: str,
        # Sets both strict_start and strict_end to true.
        strict: bool = False,
        strict_start: bool = False,
        strict_end: bool = False,
        case_insensitive: bool = False,
    ):
        self.needle = needle
        self.strict_start = strict_start or strict
        self.strict_end = strict_end or strict
        if not self.strict_start:
            if self.needle.startswith("^"):
                self.strict_start = True
                self.needle = self.needle[1:]
            elif self.needle.startswith(r"\^"):
                self.needle = self.needle[1:]
        if not self.strict_end:
            if self.needle.endswith(r"\$"):
                self.needle = self.needle[:-2] + "$"
            elif self.needle.endswith("$"):
                self.strict_end = True
                self.needle = self.needle[:-1]
        self.case_insensitive = case_insensitive

    def __str__(self) -> str:
        return _rust.pattern_str(self)


@dataclasses.dataclass(slots=True)
class Matcher:
    # Tags to test against the pattern. If any tags match the pattern, the action will be ran
    # against the track.
    tags: list[Tag]
    # The pattern to test the tag against.
    pattern: Pattern

    def __init__(self, tags: Sequence[ExpandableTag], pattern: Pattern) -> None:
        _tags: list[Tag] = []
        for t in tags:
            _tags.extend(ALL_TAGS[t])
        self.tags = uniq(_tags)
        self.pattern = pattern

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)

    @classmethod
    def parse(cls, raw: str, *, rule_name: str = "matcher") -> MatcherExpression:
        """
        Parse a matcher expression: one or more `tags:pattern` matchers, combined with the `and`,
        `or`, and `not` operators and grouped with parentheses. See `_MatcherExpressionParser`.
        """
        return _rust.matcher_parse(cls, raw, rule_name=rule_name)


@dataclasses.dataclass(slots=True)
class MatcherAnd:
    """Matches if every operand matches."""

    operands: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


@dataclasses.dataclass(slots=True)
class MatcherOr:
    """Matches if any operand matches."""

    operands: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


@dataclasses.dataclass(slots=True)
class MatcherNot:
    """Matches if the operand does not match."""

    operand: MatcherExpression

    def __str__(self) -> str:
        return _rust.matcher_expression_str(self)


# A boolean expression of matchers. A lone `Matcher` is the simplest expression.
MatcherExpression = Matcher | MatcherAnd | MatcherOr | MatcherNot


@dataclasses.dataclass(slots=True)
class Action:
    # The tags to apply the action on. Defaults to the tag that the pattern matched.
    tags: list[Tag]
    # The behavior of the action, along with behavior-specific parameters.
    behavior: ReplaceAction | SedAction | SplitAction | AddAction | DeleteAction | CopyAction
    # Only apply the action on values that match this pattern. None means that all values are acted
    # upon.
    pattern: Pattern | None = None

    def __init__(
        self,
        tags: Sequence[ExpandableTag],
        behavior: ReplaceAction | SedAction | SplitAction | AddAction | DeleteAction | CopyAction,
        pattern: Pattern | None = None,
    ) -> None:
        _tags: list[Tag] = []
        for t in tags:
            _tags.extend(ALL_TAGS[t])
        self.tags = uniq(_tags)
        self.behavior = behavior
        self.pattern = pattern

    def __str__(self) -> str:
        return _rust.action_str(self)

    @classmethod
    def parse(
        cls,
        raw: str,
        action_number: int | None = None,
        # If there is a matcher for the action, pass it here to set the defaults. Only a single
        # matcher has tags and a pattern to default to: an action of a rule whose matcher combines
        # several matchers must specify its own tags.
        matcher: MatcherExpression | None = None,
    ) -> Action:
        return _rust.action_parse(cls, raw, action_number, matcher)


@dataclasses.dataclass
class Rule:
    matcher: MatcherExpression
    actions: list[Action]
    ignore: list[MatcherExpression]

    def __str__(self) -> str:
        return _rust.rule_str(self)

    @classmethod
    def parse(
        cls,
        matcher: str,
        actions: list[str],
        ignore: list[str] | None = None,
    ) -> Rule:
        return _rust.rule_parse(cls, matcher, actions, ignore)
