import re

import click
import pytest

from music.rule_parser import (
    Action,
    AddAction,
    CopyAction,
    DeleteAction,
    InvalidRuleError,
    Matcher,
    MatcherAnd,
    MatcherNot,
    MatcherOr,
    Pattern,
    ReplaceAction,
    Rule,
    RuleSyntaxError,
    SedAction,
    SplitAction,
    take,
)


def test_rule_str() -> None:
    rule = Rule.parse("tracktitle:Track", ["releaseartist,genre/replace:lalala"])
    assert str(rule) == "matcher=tracktitle:Track action=releaseartist,genre/replace:lalala"

    # Test that rules are quoted properly.
    rule = Rule.parse(r"'tracktitle,releaseartist,genre::: '", [r"sed::::; "])
    assert (
        str(rule)
        == r"""matcher='"tracktitle,releaseartist,genre::: "' action='tracktitle,releaseartist,genre::: /sed::::; '"""
    )

    # Test that custom action matcher is printed properly.
    rule = Rule.parse("tracktitle:Track", ["genre:lala/replace:lalala"])
    assert str(rule) == "matcher=tracktitle:Track action=genre:lala/replace:lalala"

    # Test that we print `matched` when action pattern is not null.
    rule = Rule.parse("genre:b", ["genre:h/replace:hi"])
    assert str(rule) == r"matcher=genre:b action=genre:h/replace:hi"


def test_rule_parse_matcher() -> None:
    assert Matcher.parse("tracktitle:Track") == Matcher(["tracktitle"], Pattern("Track"))
    assert Matcher.parse("tracktitle,tracknumber:Track") == Matcher(["tracktitle", "tracknumber"], Pattern("Track"))
    assert Matcher.parse(r"tracktitle,tracknumber:Tr::ck") == Matcher(["tracktitle", "tracknumber"], Pattern("Tr:ck"))
    assert Matcher.parse("tracktitle,tracknumber:Track:i") == Matcher(
        ["tracktitle", "tracknumber"], Pattern("Track", case_insensitive=True)
    )
    assert Matcher.parse(r"tracktitle:") == Matcher(["tracktitle"], Pattern(""))

    assert Matcher.parse("tracktitle:^Track") == Matcher(["tracktitle"], Pattern("Track", strict_start=True))
    assert Matcher.parse("tracktitle:Track$") == Matcher(["tracktitle"], Pattern("Track", strict_end=True))
    assert Matcher.parse(r"tracktitle:\^Track") == Matcher(["tracktitle"], Pattern(r"\^Track"))
    assert Matcher.parse(r"tracktitle:Track\$") == Matcher(["tracktitle"], Pattern(r"Track\$"))
    assert Matcher.parse(r"tracktitle:\^Track\$") == Matcher(["tracktitle"], Pattern(r"\^Track\$"))

    def test_err(rule: str, err: str) -> None:
        with pytest.raises(RuleSyntaxError) as exc:
            Matcher.parse(rule)
        # The plain `str` form has no styling; the `str_click` form styles the same message.
        assert str(exc.value) == err
        assert click.unstyle(exc.value.str_click) == err

    test_err(
        "tracknumber^Track$",
        """\
Failed to parse matcher, invalid syntax:

    tracknumber^Track$
    ^
    Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, tracktotal, discnumber, disctotal, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, collage, playlist, artist}. The next character after a tag must be ':' or ','.
""",
    )

    test_err(
        "tracknumber",
        """\
Failed to parse matcher, invalid syntax:

    tracknumber
               ^
               Expected to find ',' or ':', found end of string.
""",
    )

    test_err(
        "tracktitle:Tr:ck",
        """\
Failed to parse matcher, invalid syntax:

    tracktitle:Tr:ck
                  ^
                  Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).
""",
    )

    test_err(
        "tracktitle:hi:i:hihi",
        """\
Failed to parse matcher, invalid syntax:

    tracktitle:hi:i:hihi
                    ^
                    Extra input found after end of matcher. Perhaps you meant to escape this colon?
""",
    )


def test_rule_parse_matcher_expression() -> None:
    a = Matcher(["genre"], Pattern("a"))
    b = Matcher(["genre"], Pattern("b"))
    c = Matcher(["label"], Pattern("c"))

    assert Matcher.parse("genre:a and genre:b") == MatcherAnd([a, b])
    assert Matcher.parse("genre:a or genre:b") == MatcherOr([a, b])
    assert Matcher.parse("not genre:a") == MatcherNot(a)
    assert Matcher.parse("not not genre:a") == MatcherNot(MatcherNot(a))
    assert Matcher.parse("genre:a and genre:b and label:c") == MatcherAnd([a, b, c])
    # `not` binds tighter than `and`, which binds tighter than `or`.
    assert Matcher.parse("genre:a or genre:b and not label:c") == MatcherOr([a, MatcherAnd([b, MatcherNot(c)])])
    assert Matcher.parse("not genre:a and genre:b or label:c") == MatcherOr([MatcherAnd([MatcherNot(a), b]), c])
    # Parentheses group, and do not need spaces around them.
    assert Matcher.parse("(genre:a or genre:b) and label:c") == MatcherAnd([MatcherOr([a, b]), c])
    assert Matcher.parse("not(genre:a or genre:b)and label:c") == MatcherAnd([MatcherNot(MatcherOr([a, b])), c])
    assert Matcher.parse("((genre:a))") == a
    assert Matcher.parse("  genre:a \t and\ngenre:b\n") == MatcherAnd([a, b])
    assert Matcher.parse('genre:a and "genre:b"  ') == MatcherAnd([a, b])
    assert Matcher.parse('genre:a and\n"genre:b"\n') == MatcherAnd([a, b])

    # Quotes can open and close anywhere inside of a matcher, and both kinds of quotes work.
    dream_pop = Matcher(["genre"], Pattern("Dream Pop"))
    assert Matcher.parse('"genre:Dream Pop"') == dream_pop
    assert Matcher.parse('genre:"Dream Pop"') == dream_pop
    assert Matcher.parse('genre:Dream" Pop"') == dream_pop
    assert Matcher.parse("genre:Dream' 'Pop") == dream_pop
    assert Matcher.parse('gen"re:Dream "Pop and not "label:c"') == MatcherAnd([dream_pop, MatcherNot(c)])
    assert Matcher.parse('"genre:^Dream Pop$:i"') == Matcher(
        ["genre"], Pattern("Dream Pop", strict_start=True, strict_end=True, case_insensitive=True)
    )
    # Parentheses and operators inside of quotes are literal.
    assert Matcher.parse('tracktitle:"Track (Live)"') == Matcher(["tracktitle"], Pattern("Track (Live)"))
    assert Matcher.parse('tracktitle:"and"') == Matcher(["tracktitle"], Pattern("and"))
    assert Matcher.parse("tracktitle:and and tracktitle:not") == MatcherAnd([
        Matcher(["tracktitle"], Pattern("and")),
        Matcher(["tracktitle"], Pattern("not")),
    ])
    # A doubled quote is a literal quote inside quotes of the same kind. The other kind is literal.
    assert Matcher.parse('tracktitle:"say ""hi"""') == Matcher(["tracktitle"], Pattern('say "hi"'))
    assert Matcher.parse("tracktitle:'it''s'") == Matcher(["tracktitle"], Pattern("it's"))
    assert Matcher.parse('tracktitle:"it\'s"') == Matcher(["tracktitle"], Pattern("it's"))
    assert Matcher.parse("tracktitle:'say \"hi\"'") == Matcher(["tracktitle"], Pattern('say "hi"'))
    assert Matcher.parse('tracktitle:""') == Matcher(["tracktitle"], Pattern(""))
    # The other escapes still apply inside of quotes.
    assert Matcher.parse('"tracktitle:a :: b"') == Matcher(["tracktitle"], Pattern("a : b"))

    # Expressions print back as an equivalent expression.
    for raw, printed in [
        ("genre:a and (genre:b or label:c)", "genre:a and (genre:b or label:c)"),
        ("(genre:a and genre:b) or label:c", "genre:a and genre:b or label:c"),
        ("not (genre:a and genre:b)", "not (genre:a and genre:b)"),
        ("genre:Dream' Pop' or not label:c", '"genre:Dream Pop" or not label:c'),
        ("tracktitle:'say \"hi\"'", '"tracktitle:say ""hi"""'),
        ("tracktitle:'(a)'", '"tracktitle:(a)"'),
    ]:
        assert str(Matcher.parse(raw)) == printed
        assert Matcher.parse(printed) == Matcher.parse(raw)

    def test_err(rule: str, err: str) -> None:
        with pytest.raises(RuleSyntaxError) as exc:
            Matcher.parse(rule)
        assert str(exc.value) == err

    test_err(
        "genre:Dream Pop",
        """\
Failed to parse matcher, invalid syntax:

    genre:Dream Pop
                ^
                Expected `and` or `or` between matchers. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.
""",
    )
    test_err(
        "genre:a and",
        """\
Failed to parse matcher, invalid syntax:

    genre:a and
               ^
               Expected a matcher, found end of string.
""",
    )
    test_err(
        "genre:a or and genre:b",
        """\
Failed to parse matcher, invalid syntax:

    genre:a or and genre:b
               ^
               Expected a matcher, found the `and` operator. To match on this word, wrap the matcher in quotes.
""",
    )
    test_err(
        "genre:a and (genre:b or label:c",
        """\
Failed to parse matcher, invalid syntax:

    genre:a and (genre:b or label:c
                ^
                Unclosed parenthesis: no closing parenthesis found.
""",
    )
    test_err(
        "genre:a or genre:b)",
        """\
Failed to parse matcher, invalid syntax:

    genre:a or genre:b)
                      ^
                      Unmatched closing parenthesis: no opening parenthesis found.
""",
    )
    test_err(
        "genre:a and ()",
        """\
Failed to parse matcher, invalid syntax:

    genre:a and ()
                 ^
                 Expected a matcher, found a closing parenthesis.
""",
    )
    test_err(
        "genre:a and tracktitle:Don't",
        """\
Failed to parse matcher, invalid syntax:

    genre:a and tracktitle:Don't
                              ^
                              Unterminated quote: no closing ' found. To match a literal ', double it inside of a quoted section, like 'tracktitle:a''b'.
""",
    )
    # Whitespace was part of the pattern before matchers were quoted, so it is not silently dropped.
    test_err(
        "tracktitle:^Intro ",
        """\
Failed to parse matcher, invalid syntax:

    tracktitle:^Intro 
                     ^
                     Trailing whitespace found. If it is part of the pattern, wrap the matcher in quotes. Otherwise, remove it.
""",
    )
    # The caret points at the right character of the input even when quotes shift the matcher.
    test_err(
        'genre:a and "genre":"Dream Pop":z',
        """\
Failed to parse matcher, invalid syntax:

    genre:a and "genre":"Dream Pop":z
                                    ^
                                    Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).
""",
    )
    test_err(
        'genre:a and "Dream Pop"',
        """\
Failed to parse matcher, invalid syntax:

    genre:a and "Dream Pop"
                 ^
                 Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, tracktotal, discnumber, disctotal, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, collage, playlist, artist}. The next character after a tag must be ':' or ','. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.
""",
    )


def test_rule_parse_matcher_expression_action_defaults() -> None:
    # A lone matcher is still the default of the actions, even in parentheses.
    assert str(Rule.parse("(genre:a)", ["replace:b"])) == "matcher=genre:a action=genre:a/replace:b"
    # An expression has no single matcher to default to, so its actions name their tags.
    rule = Rule.parse("genre:a or label:b", ["genre/replace:c"], ["not genre:d"])
    assert str(rule) == "matcher='genre:a or label:b' action=genre/replace:c"
    assert rule.ignore == [MatcherNot(Matcher(["genre"], Pattern("d")))]
    with pytest.raises(RuleSyntaxError) as exc:
        Rule.parse("genre:a or label:b", ["replace:c"])
    assert (
        str(exc.value)
        == """\
Failed to parse action 1, invalid syntax:

    replace:c
    ^
    Tags/pattern section not found. Must specify tags to modify, since the matcher combines multiple matchers and has no single set of tags to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where `:{pattern}` is optional)
"""
    )
    with pytest.raises(RuleSyntaxError, match="Cannot use `matched` in this context"):
        Rule.parse("genre:a or label:b", ["matched:^x/replace:c"])


def test_rule_parse_action() -> None:
    assert Action.parse(
        "replace:lalala",
        matcher=Matcher(tags=["tracktitle"], pattern=Pattern("haha")),
    ) == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["tracktitle"],
        pattern=Pattern("haha"),
    )
    assert Action.parse("genre/replace:lalala") == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["genre"],
        pattern=None,
    )
    assert Action.parse("tracknumber,genre/replace:lalala") == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["tracknumber", "genre"],
        pattern=None,
    )
    assert Action.parse("genre:lala/replace:lalala") == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["genre"],
        pattern=Pattern("lala"),
    )
    assert Action.parse("genre:lala:i/replace:lalala") == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["genre"],
        pattern=Pattern("lala", case_insensitive=True),
    )
    assert Action.parse(
        "matched:^x/replace:lalala",
        matcher=Matcher(tags=["tracktitle"], pattern=Pattern("haha")),
    ) == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["tracktitle"],
        pattern=Pattern("^x"),
    )

    # Test that case insensitivity is inherited from the matcher.
    assert Action.parse(
        "replace:lalala",
        matcher=Matcher(tags=["tracktitle"], pattern=Pattern("haha", case_insensitive=True)),
    ) == Action(
        behavior=ReplaceAction(replacement="lalala"),
        tags=["tracktitle"],
        pattern=Pattern("haha", case_insensitive=True),
    )

    # Test that the action excludes the immutable *total tags.
    assert Action.parse(
        "replace:5",
        matcher=Matcher(
            tags=["tracknumber", "tracktotal", "discnumber", "disctotal"],
            pattern=Pattern("1"),
        ),
    ) == Action(
        behavior=ReplaceAction(replacement="5"),
        tags=["tracknumber", "discnumber"],
        pattern=Pattern("1"),
    )

    assert Action.parse(
        "sed:lalala:hahaha",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=SedAction(src=re.compile("lalala"), dst="hahaha"),
        tags=["genre"],
        pattern=Pattern("haha"),
    )
    assert Action.parse(
        r"split:::",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=SplitAction(delimiter=":"),
        tags=["genre"],
        pattern=Pattern("haha"),
    )
    assert Action.parse(
        r"split:::",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=SplitAction(delimiter=":"),
        tags=["genre"],
        pattern=Pattern("haha"),
    )
    assert Action.parse(
        r"add:cute",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=AddAction(value="cute"),
        tags=["genre"],
        pattern=Pattern("haha"),
    )
    assert Action.parse(
        r"delete:",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=DeleteAction(),
        tags=["genre"],
        pattern=Pattern("haha"),
    )
    assert Action.parse(
        r"delete:",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    ) == Action(
        behavior=DeleteAction(),
        tags=["genre"],
        pattern=Pattern("haha"),
    )

    # Copy action: source only.
    assert Action.parse("edition/copy:releasetitle") == Action(
        behavior=CopyAction(source="releasetitle"),
        tags=["edition"],
        pattern=None,
    )
    # Copy action: source with sed transform.
    assert Action.parse("genre/copy:label:sed:lala:haha") == Action(
        behavior=CopyAction(source="label", sed=SedAction(src=re.compile("lala"), dst="haha")),
        tags=["genre"],
        pattern=None,
    )
    # Copy action: inherits the matched tags and pattern.
    assert Action.parse(
        "copy:releasetitle",
        matcher=Matcher(tags=["edition"], pattern=Pattern("haha")),
    ) == Action(
        behavior=CopyAction(source="releasetitle"),
        tags=["edition"],
        pattern=Pattern("haha"),
    )
    # Copy action: source may be a non-modifiable tag, since we only read it.
    assert Action.parse("edition/copy:tracktotal") == Action(
        behavior=CopyAction(source="tracktotal"),
        tags=["edition"],
        pattern=None,
    )

    def test_err(rule: str, err: str, matcher: Matcher | None = None) -> None:
        with pytest.raises(RuleSyntaxError) as exc:
            Action.parse(rule, 1, matcher)
        # The plain `str` form has no styling; the `str_click` form styles the same message.
        assert str(exc.value) == err
        assert click.unstyle(exc.value.str_click) == err

    test_err(
        "tracktitle:hello/:delete",
        """\
Failed to parse action 1, invalid syntax:

    tracktitle:hello/:delete
                     ^
                     Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.
""",
    )

    test_err(
        "haha/delete",
        """\
Failed to parse action 1, invalid syntax:

    haha/delete
    ^
    Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, discnumber, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, artist}. The next character after a tag must be ':' or ','.
""",
    )

    test_err(
        "tracktitler/delete",
        """\
Failed to parse action 1, invalid syntax:

    tracktitler/delete
    ^
    Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, discnumber, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, artist}. The next character after a tag must be ':' or ','.
""",
    )

    test_err(
        "tracktitle:haha:delete",
        """\
Failed to parse action 1, invalid syntax:

    tracktitle:haha:delete
    ^
    Invalid action kind: must be one of {replace, sed, split, add, delete, copy}. If this is pointing at your pattern, you forgot to put a `/` between the matcher section and the action section.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "tracktitle:haha:sed/hi:bye",
        """\
Failed to parse action 1, invalid syntax:

    tracktitle:haha:sed/hi:bye
                    ^
                    Unrecognized flag: Either you forgot a colon here (to end the matcher), or this is an invalid matcher flag. The only supported flag is `i` (case insensitive).
""",
    )

    test_err(
        "hahaha",
        """\
Failed to parse action 1, invalid syntax:

    hahaha
    ^
    Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "replace",
        """\
Failed to parse action 1, invalid syntax:

    replace
           ^
           Replacement not found: must specify a non-empty replacement. Use the delete action to remove a value.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )
    test_err(
        "replace:haha:",
        """\
Failed to parse action 1, invalid syntax:

    replace:haha:
                ^
                Found another section after the replacement, but the replacement must be the last section. Perhaps you meant to escape this colon?
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "sed",
        """\
Failed to parse action 1, invalid syntax:

    sed
       ^
       Empty sed pattern found: must specify a non-empty pattern. Example: sed:pattern:replacement
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "sed:hihi",
        """\
Failed to parse action 1, invalid syntax:

    sed:hihi
            ^
            Sed replacement not found: must specify a sed replacement section. Example: sed:hihi:replacement.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "sed:invalid[",
        """\
Failed to parse action 1, invalid syntax:

    sed:invalid[
        ^
        Failed to compile the sed pattern regex: invalid pattern: unterminated character set at position 7
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "sed:hihi:byebye:",
        """\
Failed to parse action 1, invalid syntax:

    sed:hihi:byebye:
                   ^
                   Found another section after the sed replacement, but the sed replacement must be the last section. Perhaps you meant to escape this colon?
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "split",
        """\
Failed to parse action 1, invalid syntax:

    split
         ^
         Delimiter not found: must specify a non-empty delimiter to split on.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "split:hi:",
        """\
Failed to parse action 1, invalid syntax:

    split:hi:
            ^
            Found another section after the delimiter, but the delimiter must be the last section. Perhaps you meant to escape this colon?
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "split:",
        """\
Failed to parse action 1, invalid syntax:

    split:
          ^
          Delimiter not found: must specify a non-empty delimiter to split on.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "add",
        """\
Failed to parse action 1, invalid syntax:

    add
       ^
       Value not found: must specify a non-empty value to add.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "add:hi:",
        """\
Failed to parse action 1, invalid syntax:

    add:hi:
          ^
          Found another section after the value, but the value must be the last section. Perhaps you meant to escape this colon?
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "add:",
        """\
Failed to parse action 1, invalid syntax:

    add:
        ^
        Value not found: must specify a non-empty value to add.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "delete:h",
        """\
Failed to parse action 1, invalid syntax:

    delete:h
           ^
           Found another section after the action kind, but the delete action has no parameters. Please remove this section.
""",
        matcher=Matcher(tags=["genre"], pattern=Pattern("haha")),
    )

    test_err(
        "delete",
        """\
Failed to parse action 1, invalid syntax:

    delete
    ^
    Tags/pattern section not found. Must specify tags to modify, since there is no matcher to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where `:{pattern}` is optional)
""",
    )

    test_err(
        "genre/copy",
        """\
Failed to parse action 1, invalid syntax:

    genre/copy
              ^
              Source tag not found: must specify a tag to copy from. Example: copy:tracktitle
""",
    )

    test_err(
        "genre/copy:bogus",
        """\
Failed to parse action 1, invalid syntax:

    genre/copy:bogus
                    ^
                    Invalid source tag: must be one of {tracktitle, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, tracktotal, discnumber, disctotal, releasetitle, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating}.
""",
    )

    test_err(
        "genre/copy:label:foo",
        """\
Failed to parse action 1, invalid syntax:

    genre/copy:label:foo
                     ^
                     Unsupported transform: the only transform supported after the source tag is `sed`. Example: copy:tracktitle:sed:pattern:replacement
""",
    )

    test_err(
        "genre/copy:label:sed:foo",
        """\
Failed to parse action 1, invalid syntax:

    genre/copy:label:sed:foo
                            ^
                            Sed replacement not found: must specify a sed replacement section. Example: genre/copy:label:sed:foo:replacement.
""",
    )

    test_err(
        "tracktotal/replace:1",
        """\
Failed to parse action 1, invalid syntax:

    tracktotal/replace:1
    ^
    Invalid tag: tracktotal is not modifiable.
""",
    )

    test_err(
        "disctotal/replace:1",
        """\
Failed to parse action 1, invalid syntax:

    disctotal/replace:1
    ^
    Invalid tag: disctotal is not modifiable.
""",
    )


@pytest.mark.parametrize(
    ("matcher", "action"),
    [("tracktitle:Track", "delete")],
)
def test_rule_parsing_end_to_end_1(matcher: str, action: str) -> None:
    assert str(Rule.parse(matcher, [action])) == f"matcher={matcher} action={matcher}/{action}"


@pytest.mark.parametrize(
    ("matcher", "action"),
    [
        (r"tracktitle:\^Track", "delete"),
        (r"tracktitle:Track\$", "delete"),
        (r"tracktitle:\^Track\$", "delete"),
    ],
)
def test_rule_parsing_end_to_end_2(matcher: str, action: str) -> None:
    assert str(Rule.parse(matcher, [action])) == f"matcher='{matcher}' action='{matcher}/{action}'"


@pytest.mark.parametrize(
    ("matcher", "action"),
    [
        ("tracktitle:Track", "genre:lala/replace:lalala"),
        ("tracktitle,genre,trackartist:Track", "tracktitle,genre,artist/delete"),
        ("tracktitle:Track", "edition/copy:releasetitle"),
        ("tracktitle:Track", "genre/copy:label:sed:lala:haha"),
        ("tracktitle:Track", "genre/copy:label:sed:l//a:h::a"),
    ],
)
def test_rule_parsing_end_to_end_3(matcher: str, action: str) -> None:
    assert str(Rule.parse(matcher, [action])) == f"matcher={matcher} action={action}"


def test_rule_parsing_multi_value_validation() -> None:
    with pytest.raises(InvalidRuleError) as e:
        Rule.parse("tracktitle:h", ["split:x"])
    assert str(e.value) == "Single valued tags tracktitle cannot be modified by multi-value action split"
    with pytest.raises(InvalidRuleError):
        Rule.parse("tracktitle:h", ["split:x"])
    assert str(e.value) == "Single valued tags tracktitle cannot be modified by multi-value action split"
    with pytest.raises(InvalidRuleError):
        Rule.parse("genre:h", ["tracktitle/split:x"])
    assert str(e.value) == "Single valued tags tracktitle cannot be modified by multi-value action split"
    with pytest.raises(InvalidRuleError):
        Rule.parse("genre:h", ["split:y", "tracktitle/split:x"])
    assert str(e.value) == "Single valued tags tracktitle cannot be modified by multi-value action split"


def test_rule_parsing_copy_source_validation() -> None:
    # A multi-valued source cannot be copied into a single-valued destination.
    with pytest.raises(InvalidRuleError) as e:
        Rule.parse("edition:h", ["copy:genre"])
    assert str(e.value) == "Cannot copy multi-valued source tag genre into single-valued tag(s) edition"
    with pytest.raises(InvalidRuleError):
        Rule.parse("genre:h", ["edition/copy:label"])
    # A single-valued source may be copied into a multi-valued destination.
    Rule.parse("genre:h", ["copy:releasetitle"])


def test_rule_parsing_collection_tags_are_match_only() -> None:
    assert Matcher.parse("collage,playlist:x") == Matcher(["collage", "playlist"], Pattern("x"))
    with pytest.raises(InvalidRuleError, match="Invalid tag: collage is not modifiable"):
        Rule.parse("genre:x", ["collage/replace:y"])
    with pytest.raises(InvalidRuleError, match="Invalid source tag"):
        Rule.parse("genre:x", ["genre/copy:playlist"])
    for action in ["replace:y", "matched:/replace:y"]:
        with pytest.raises(InvalidRuleError, match="No tags to modify: collage, playlist can only be matched on"):
            Rule.parse("collage,playlist:x", [action])


def test_rule_parsing_defaults() -> None:
    rule = Rule.parse("tracktitle:Track", ["replace:hi"])
    assert rule.actions[0].pattern is not None
    assert rule.actions[0].pattern.needle == "Track"
    rule = Rule.parse("tracktitle:Track", ["tracktitle/replace:hi"])
    assert rule.actions[0].pattern is not None
    assert rule.actions[0].pattern.needle == "Track"
    rule = Rule.parse("tracktitle:Track", ["tracktitle:Lack/replace:hi"])
    assert rule.actions[0].pattern is not None
    assert rule.actions[0].pattern.needle == "Lack"


def test_parser_take() -> None:
    assert take("hello", ":") == ("hello", 5)
    assert take("hello:hi", ":") == ("hello", 6)
    assert take(r"h::lo:hi", ":") == ("h:lo", 6)
    assert take(r"h:://lo:hi", ":") == ("h:/lo", 8)
    assert take(r"h::lo/hi", "/") == ("h:lo", 6)
    assert take(r"h:://lo/hi", "/") == ("h:/lo", 8)
