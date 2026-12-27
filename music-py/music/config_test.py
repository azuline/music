import os
import re
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path

import click
import pytest

from music.config import (
    Config,
    ConfigNotFoundError,
    InvalidConfigValueError,
    MissingConfigKeyError,
    VirtualFSConfig,
    VirtualViewConfig,
)
from music.rule_parser import (
    Action,
    Matcher,
    MatcherAnd,
    MatcherNot,
    MatcherOr,
    Pattern,
    ReplaceAction,
    Rule,
    SplitAction,
)
from music.templates import PathTemplate, PathTemplateConfig, PathTemplateTriad


def test_config_minimal() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        with path.open("w") as fp:
            fp.write(
                """
                music_source_dir = "~/.music-src"
                vfs.mount_dir = "~/music"
                """
            )

        c = Config.parse(config_path_override=path)
        assert c.music_source_dir == Path.home() / ".music-src"
        assert c.vfs.mount_dir == Path.home() / "music"


def test_config_full() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        cache_dir = Path(tmpdir) / "cache"
        with path.open("w") as fp:
            fp.write(
                f"""
                music_source_dir = "~/.music-src"
                cache_dir = "{cache_dir}"
                max_proc = 8
                artist_aliases = [
                  {{ artist = "Abakus", aliases = ["Cinnamon Chasers"] }},
                  {{ artist = "tripleS", aliases = ["EVOLution", "LOVElution", "+(KR)ystal Eyes", "Acid Angel From Asia", "Acid Eyes"] }},
                ]
                label_aliases = [
                  {{ label = "Anjunabeats", aliases = ["Anjunadeep"] }},
                  {{ label = "Warp", aliases = ["Warp Records", "Arbeit"] }},
                ]

                cover_art_stems = [ "aa", "bb" ]
                valid_art_exts = [ "tiff" ]
                write_parent_genres = true
                max_filename_bytes = 255
                ignore_release_directories = [ "dummy boy" ]
                rename_source_files = true
                extract_embedded_cover_arts = true

                [[stored_metadata_rules]]
                matcher = "tracktitle:lala"
                actions = ["replace:hihi"]

                [[stored_metadata_rules]]
                matcher = "trackartist[main]:haha"
                actions = ["replace:bibi", "split: "]
                ignore = ["releasetitle:blabla"]

                [path_templates]
                default.release = "{{{{ title }}}}"
                default.track = "{{{{ title }}}}"
                default.all_tracks = "{{{{ title }}}}"
                source.release = "{{{{ title }}}}"
                source.track = "{{{{ title }}}}"
                source.all_tracks = "{{{{ title }}}}"
                releases.release = "{{{{ title }}}}"
                releases.track = "{{{{ title }}}}"
                releases.all_tracks = "{{{{ title }}}}"
                releases_new.release = "{{{{ title }}}}"
                releases_new.track = "{{{{ title }}}}"
                releases_new.all_tracks = "{{{{ title }}}}"
                releases_added_on.release = "{{{{ title }}}}"
                releases_added_on.track = "{{{{ title }}}}"
                releases_added_on.all_tracks = "{{{{ title }}}}"
                releases_released_on.release = "{{{{ title }}}}"
                releases_released_on.track = "{{{{ title }}}}"
                releases_released_on.all_tracks = "{{{{ title }}}}"
                artists.release = "{{{{ title }}}}"
                artists.track = "{{{{ title }}}}"
                artists.all_tracks = "{{{{ title }}}}"
                labels.release = "{{{{ title }}}}"
                labels.track = "{{{{ title }}}}"
                labels.all_tracks = "{{{{ title }}}}"
                loose_tracks.release = "{{{{ title }}}}"
                loose_tracks.track = "{{{{ title }}}}"
                loose_tracks.all_tracks = "{{{{ title }}}}"
                collages.release = "{{{{ title }}}}"
                collages.track = "{{{{ title }}}}"
                collages.all_tracks = "{{{{ title }}}}"
                # Genres and descriptors omitted to test the defaults.
                playlists = "{{{{ title }}}}"

                [vfs]
                mount_dir = "~/music"
                artists_blacklist = [ "www" ]
                genres_blacklist = [ "xxx" ]
                descriptors_blacklist = [ "yyy" ]
                labels_blacklist = [ "zzz" ]
                artists_pinned = [ "aaa" ]
                genres_pinned = [ "bbb" ]
                descriptors_pinned = [ "ccc" ]
                labels_pinned = [ "ddd" ]
                pinned_prefix = "+"
                hide_genres_with_only_new_releases = true
                hide_descriptors_with_only_new_releases = true
                hide_labels_with_only_new_releases = true

                [[vfs.views]]
                name = "Artists - K-Pop"
                entity = "artist"
                matcher = "genre:^K-Pop$"
                path_templates.release = "{{{{ hello }}}}"

                [[vfs.views]]
                name = "Playlists"
                entity = "playlist"
                """
            )

        c = Config.parse(config_path_override=path)
        assert c == Config(
            music_source_dir=Path.home() / ".music-src",
            cache_dir=cache_dir,
            max_proc=8,
            artist_aliases_map={
                "Abakus": ["Cinnamon Chasers"],
                "tripleS": [
                    "EVOLution",
                    "LOVElution",
                    "+(KR)ystal Eyes",
                    "Acid Angel From Asia",
                    "Acid Eyes",
                ],
            },
            artist_aliases_parents_map={
                "Cinnamon Chasers": ["Abakus"],
                "EVOLution": ["tripleS"],
                "LOVElution": ["tripleS"],
                "+(KR)ystal Eyes": ["tripleS"],
                "Acid Angel From Asia": ["tripleS"],
                "Acid Eyes": ["tripleS"],
            },
            label_aliases_map={
                "Anjunabeats": ["Anjunadeep"],
                "Warp": ["Warp Records", "Arbeit"],
            },
            label_aliases_parents_map={
                "Anjunadeep": ["Anjunabeats"],
                "Warp Records": ["Warp"],
                "Arbeit": ["Warp"],
            },
            cover_art_stems=["aa", "bb"],
            valid_art_exts=["tiff"],
            write_parent_genres=True,
            max_filename_bytes=255,
            rename_source_files=True,
            extract_embedded_cover_arts=True,
            path_templates=PathTemplateConfig(
                source=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                releases=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                releases_favorite=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                releases_new=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                releases_added_on=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                releases_released_on=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                artists=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                genres=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                descriptors=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                labels=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                loose_tracks=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                collages=PathTemplateTriad(
                    release=PathTemplate("{{ title }}"),
                    track=PathTemplate("{{ title }}"),
                    all_tracks=PathTemplate("{{ title }}"),
                ),
                playlists=PathTemplate("{{ title }}"),
            ),
            ignore_release_directories=["dummy boy"],
            stored_metadata_rules=[
                Rule(
                    matcher=Matcher(["tracktitle"], Pattern("lala")),
                    actions=[
                        Action(
                            behavior=ReplaceAction(replacement="hihi"),
                            tags=["tracktitle"],
                            pattern=Pattern("lala"),
                        )
                    ],
                    ignore=[],
                ),
                Rule(
                    matcher=Matcher(["trackartist[main]"], Pattern("haha")),
                    actions=[
                        Action(
                            behavior=ReplaceAction(replacement="bibi"),
                            tags=["trackartist[main]"],
                            pattern=Pattern("haha"),
                        ),
                        Action(
                            behavior=SplitAction(delimiter=" "),
                            tags=["trackartist[main]"],
                            pattern=Pattern("haha"),
                        ),
                    ],
                    ignore=[Matcher(["releasetitle"], Pattern("blabla"))],
                ),
            ],
            vfs=VirtualFSConfig(
                mount_dir=Path.home() / "music",
                views=[
                    VirtualViewConfig(
                        name="Artists - K-Pop",
                        entity="artist",
                        matcher=Matcher(["genre"], Pattern("K-Pop", strict=True)),
                        path_templates=PathTemplateTriad(
                            release=PathTemplate("{{ hello }}"),
                            track=PathTemplate("{{ title }}"),
                            all_tracks=PathTemplate("{{ title }}"),
                        ),
                    ),
                    VirtualViewConfig(
                        name="Playlists",
                        entity="playlist",
                        matcher=None,
                        path_templates=PathTemplateTriad(
                            release=PathTemplate("{{ title }}"),
                            track=PathTemplate("{{ title }}"),
                            all_tracks=PathTemplate("{{ title }}"),
                        ),
                    ),
                ],
                artists_whitelist=None,
                genres_whitelist=None,
                descriptors_whitelist=None,
                labels_whitelist=None,
                hide_genres_with_only_new_releases=True,
                hide_descriptors_with_only_new_releases=True,
                hide_labels_with_only_new_releases=True,
                artists_blacklist=["www"],
                genres_blacklist=["xxx"],
                descriptors_blacklist=["yyy"],
                labels_blacklist=["zzz"],
                artists_pinned=["aaa"],
                genres_pinned=["bbb"],
                descriptors_pinned=["ccc"],
                labels_pinned=["ddd"],
                pinned_prefix="+",
            ),
        )


def test_config_stored_metadata_rules_boolean_expression(tmp_path: Path) -> None:
    path = tmp_path / "config.toml"
    config = 'music_source_dir = "~/.music-src"\nvfs.mount_dir = "~/music"\n'
    # Boolean expressions can be split over multiple lines with multi-line strings. Literal strings
    # (single quotes) keep double quotes and backslashes as they are, basic strings (double quotes)
    # need them escaped.
    path.write_text(
        config
        + '''
[[stored_metadata_rules]]
matcher = """
(genre:^K-Pop$ or "genre:^Dream Pop$")
and not label:"^SM Entertainment$"
"""
actions = ["genre/add:Pop"]
ignore = ["""
releasetitle:Live
or not releasetype:^album$
"""]

[[stored_metadata_rules]]
matcher = \'\'\'
not (
    tracktitle:"^Intro$" and
    not 'releaseartist:^Guns N'' Roses$'
) or
    tracktitle:'(Live)$':i
\'\'\'
actions = ["tracktitle/replace:x"]

[[stored_metadata_rules]]
matcher = "not \\"tracktitle:^The \\"\\"Best\\"\\" Song$\\" and genre:'not'"
actions = ["genre/replace:Best"]
'''
    )
    rules = Config.parse(config_path_override=path).stored_metadata_rules
    assert [(r.matcher, r.ignore) for r in rules] == [
        (
            MatcherAnd([
                MatcherOr([
                    Matcher(["genre"], Pattern("K-Pop", strict_start=True, strict_end=True)),
                    Matcher(["genre"], Pattern("Dream Pop", strict_start=True, strict_end=True)),
                ]),
                MatcherNot(Matcher(["label"], Pattern("SM Entertainment", strict_start=True, strict_end=True))),
            ]),
            [
                MatcherOr([
                    Matcher(["releasetitle"], Pattern("Live")),
                    MatcherNot(Matcher(["releasetype"], Pattern("album", strict_start=True, strict_end=True))),
                ])
            ],
        ),
        (
            MatcherOr([
                MatcherNot(
                    MatcherAnd([
                        Matcher(["tracktitle"], Pattern("Intro", strict_start=True, strict_end=True)),
                        MatcherNot(
                            Matcher(
                                ["releaseartist"],
                                Pattern("Guns N' Roses", strict_start=True, strict_end=True),
                            )
                        ),
                    ])
                ),
                Matcher(["tracktitle"], Pattern("(Live)", strict_end=True, case_insensitive=True)),
            ]),
            [],
        ),
        (
            MatcherAnd([
                MatcherNot(Matcher(["tracktitle"], Pattern('The "Best" Song', strict_start=True, strict_end=True))),
                Matcher(["genre"], Pattern("not")),
            ]),
            [],
        ),
    ]
    # Stored rules print on a single line, which parses back into the same rule.
    assert [str(r.matcher) for r in rules] == [
        '(genre:^K-Pop$ or "genre:^Dream Pop$") and not "label:^SM Entertainment$"',
        """not (tracktitle:^Intro$ and not "releaseartist:^Guns N' Roses$") or "tracktitle:(Live)$:i\"""",
        'not "tracktitle:^The ""Best"" Song$" and genre:not',
    ]
    assert [Matcher.parse(str(r.matcher)) for r in rules] == [r.matcher for r in rules]

    # A syntax error in a multi-line matcher points into the line that it is on.
    path.write_text(
        config
        + '''
[[stored_metadata_rules]]
matcher = """
genre:^K-Pop$
and (genre:^Dream Pop$ or label:x)
"""
actions = ["genre/add:Pop"]
'''
    )
    with pytest.raises(InvalidConfigValueError) as excinfo:
        Config.parse(config_path_override=path)
    assert (
        click.unstyle(str(excinfo.value)).split(": ", 1)[1].split("Failed to parse matcher", 1)[1]
        == """\
, invalid syntax:

    and (genre:^Dream Pop$ or label:x)
                      ^
                      Expected `and` or `or` between matchers. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.
"""
    )
    # As does one in an ignore matcher.
    path.write_text(
        config
        + '''
[[stored_metadata_rules]]
matcher = "genre:^K-Pop$"
actions = ["genre/add:Pop"]
ignore = ["""
releasetitle:Live or
not
"""]
'''
    )
    with pytest.raises(InvalidConfigValueError) as excinfo:
        Config.parse(config_path_override=path)
    assert (
        click.unstyle(str(excinfo.value)).split("Failed to parse ignore", 1)[1]
        == """\
, invalid syntax:

    not
       ^
       Expected a matcher, found end of string.
"""
    )


def test_config_normalizes_unicode() -> None:
    """Test that names in the configuration file are normalized the same way as the tags."""
    nfc, nfd = "Hallé", unicodedata.normalize("NFD", "Hallé")
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        path.write_text(
            f"""
            music_source_dir = "~/.music-src"
            artist_aliases = [{{ artist = "{nfd}", aliases = ["{nfd} 2"] }}]
            label_aliases = [{{ label = "{nfd}", aliases = ["{nfd} 2"] }}]
            vfs.mount_dir = "~/music"
            vfs.artists_whitelist = ["{nfd}"]
            vfs.labels_blacklist = ["{nfd}"]
            vfs.artists_pinned = ["{nfd}"]
            vfs.views = [{{ name = "{nfd}", entity = "artist", matcher = "artist:{nfd}" }}]
            """
        )
        c = Config.parse(config_path_override=path)
    assert c.artist_aliases_map == {nfc: [f"{nfc} 2"]}
    assert c.artist_aliases_parents_map == {f"{nfc} 2": [nfc]}
    assert c.label_aliases_map == {nfc: [f"{nfc} 2"]}
    assert c.label_aliases_parents_map == {f"{nfc} 2": [nfc]}
    assert c.vfs.artists_whitelist == [nfc]
    assert c.vfs.labels_blacklist == [nfc]
    assert c.vfs.artists_pinned == [nfc]
    assert [(v.name, v.matcher) for v in c.vfs.views] == [(nfc, Matcher.parse(f"artist:{nfc}"))]


def test_config_whitelist() -> None:
    """Since whitelist and blacklist are mutually exclusive, we can't test them in the same test."""
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        with path.open("w") as fp:
            fp.write(
                """
                music_source_dir = "~/.music-src"
                vfs.mount_dir = "~/music"
                vfs.artists_whitelist = [ "www" ]
                vfs.genres_whitelist = [ "xxx" ]
                vfs.descriptors_whitelist = [ "yyy" ]
                vfs.labels_whitelist = [ "zzz" ]
                """
            )

        c = Config.parse(config_path_override=path)
        assert c.vfs.artists_whitelist == ["www"]
        assert c.vfs.genres_whitelist == ["xxx"]
        assert c.vfs.descriptors_whitelist == ["yyy"]
        assert c.vfs.labels_whitelist == ["zzz"]
        assert c.vfs.artists_blacklist is None
        assert c.vfs.genres_blacklist is None
        assert c.vfs.descriptors_blacklist is None
        assert c.vfs.labels_blacklist is None
        assert c.vfs.artists_pinned == []
        assert c.vfs.genres_pinned == []
        assert c.vfs.descriptors_pinned == []
        assert c.vfs.labels_pinned == []
        assert c.vfs.pinned_prefix == "!"


def test_config_default_views_match_documentation(tmp_path: Path) -> None:
    """The docs define the default views as a config that users can copy and modify. Keep them in sync."""
    docs = (Path(__file__).parents[2] / "docs" / "VIRTUAL_FILESYSTEM.md").read_text()
    m = re.search(r"# The default views\.\n(.+?)```", docs, re.DOTALL)
    assert m is not None

    def views(config: str) -> list[tuple[str, str, str, list[str]]]:
        path = tmp_path / "config.toml"
        path.write_text(f'music_source_dir = "~/.music-src"\nvfs.mount_dir = "~/music"\n{config}')
        c = Config.parse(config_path_override=path)
        c.validate_path_templates_expensive()
        rval: list[tuple[str, str, str, list[str]]] = []
        for v in c.vfs.views:
            t = v.path_templates
            keys = [t.track] if v.entity == "playlist" else [t.release, t.track, t.all_tracks]
            # Whitespace is collapsed when a template is evaluated.
            rval.append((v.name, v.entity, str(v.matcher), [" ".join(x.text.split()) for x in keys]))
        return rval

    assert views(m[1]) == views("")


def test_config_views_validation(tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
    path = tmp_path / "config.toml"

    def parse(views: str) -> Config:
        path.write_text(f'music_source_dir = "~/.music-src"\nvfs.mount_dir = "~/music"\n{views}')
        return Config.parse(config_path_override=path)

    def error(views: str) -> str:
        with pytest.raises(InvalidConfigValueError) as excinfo:
            parse(views)
        return str(excinfo.value).removeprefix(f"Invalid value for vfs.views in configuration file ({path}): ")

    ok = '[[vfs.views]]\nname = "x"\nentity = "release"\n'
    assert error("vfs.views = 1") == "Must be a list of views: got <class 'int'>"
    assert error("vfs.views = [1]") == "view 1: Each view must be a table: got <class 'int'>"
    assert error(ok + '[[vfs.views]]\nname = "y"') == "view 2: Missing key `entity`"
    assert error(ok + ok) == "view 2: `name` must be unique: got multiple views named 'x'"
    assert error('[[vfs.views]]\nname = "x/y"\nentity = "release"') == (
        "view 1: `name` must be a valid directory name: got 'x/y'"
    )
    assert error('[[vfs.views]]\nname = "x"\nentity = "lalala"') == (
        "view 1: `entity` must be one of release, track, artist, genre, descriptor, label, collage, playlist: got 'lalala'"
    )
    assert "view 1: Failed to parse matcher, invalid syntax" in error(ok + 'matcher = "lalala:x"')
    for entity in ["collage", "playlist"]:
        view = f'[[vfs.views]]\nname = "x"\nentity = "{entity}"\nmatcher = "new:^true$"'
        assert error(view) == f"view 1: `matcher` is not supported for {entity} views"
    assert error(ok + "path_templates.track = 1") == "view 1: `path_templates.track` must be a str: got <class 'int'>"

    # Templates are only validated on demand.
    c = parse(ok + 'path_templates.track = "{{ x"')
    with pytest.raises(
        InvalidConfigValueError, match=r"Invalid path template in vfs.views: view 1 \(x\): template track"
    ):
        c.validate_path_templates_expensive()

    # Unrecognized keys warn. A track view has no release directories, so it has no release template.
    caplog.clear()
    parse('[[vfs.views]]\nname = "x"\nentity = "track"\nhello = 1\npath_templates.release = "x"')
    assert "vfs.views[1].hello" in caplog.text
    assert "vfs.views[1].path_templates.release" in caplog.text


def test_config_default_paths(tmp_path: Path) -> None:
    """The config, cache, and log files default to per-user `music` directories."""
    if sys.platform == "darwin":
        config_home = tmp_path / "Library" / "Application Support" / "music"
        cache_home = tmp_path / "Library" / "Caches" / "music"
        log_home = tmp_path / "Library" / "Logs" / "music"
    else:
        config_home = tmp_path / "config" / "music"
        cache_home = tmp_path / "cache" / "music"
        log_home = tmp_path / "state" / "music"
    config_home.mkdir(parents=True)
    (config_home / "config.toml").write_text('music_source_dir = "~/.music-src"\nvfs.mount_dir = "~/music"\n')

    # The defaults are resolved from the environment at import, so observe them from a fresh process.
    script = """
import logging
from music.common import initialize_logging
from music.config import Config
initialize_logging(output="file")
logging.getLogger().warning("hello")
print(Config.parse().cache_dir)
"""
    env = {
        **os.environ,
        "HOME": str(tmp_path),
        "XDG_CONFIG_HOME": str(tmp_path / "config"),
        "XDG_CACHE_HOME": str(tmp_path / "cache"),
        "XDG_STATE_HOME": str(tmp_path / "state"),
        # Coverage loads pytest into the child process, which otherwise turns the log handlers off.
        "LOG_TEST": "1",
    }
    out = subprocess.run([sys.executable, "-c", script], env=env, check=True, capture_output=True, text=True)
    assert out.stdout.strip() == str(cache_home)
    assert cache_home.is_dir()
    assert "hello" in (log_home / "music.log").read_text()


def test_config_not_found() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        with pytest.raises(ConfigNotFoundError):
            Config.parse(config_path_override=path)


def test_config_missing_key_validation() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        path.touch()

        def append(x: str) -> None:
            with path.open("a") as fp:
                fp.write("\n" + x)

        append('music_source_dir = "/"')
        with pytest.raises(MissingConfigKeyError) as excinfo:
            Config.parse(config_path_override=path)
        assert str(excinfo.value) == f"Missing key vfs.mount_dir in configuration file ({path})"


def test_config_value_validation() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        path.touch()

        def write(x: str) -> None:
            with path.open("w") as fp:
                fp.write(x)

        config = ""

        # music_source_dir
        write("music_source_dir = 123")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value) == f"Invalid value for music_source_dir in configuration file ({path}): must be a path"
        )
        config += '\nmusic_source_dir = "~/.music-src"'

        # cache_dir
        write(config + "\ncache_dir = 123")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert str(excinfo.value) == f"Invalid value for cache_dir in configuration file ({path}): must be a path"
        config += '\ncache_dir = "~/.cache/music"'

        # max_proc
        write(config + '\nmax_proc = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for max_proc in configuration file ({path}): must be a positive integer"
        )
        config += "\nmax_proc = 8"

        # artist_aliases
        write(config + '\nartist_aliases = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for artist_aliases in configuration file ({path}): must be a list of {{ artist = str, aliases = list[str] }} records"
        )
        write(config + '\nartist_aliases = ["lalala"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for artist_aliases in configuration file ({path}): must be a list of {{ artist = str, aliases = list[str] }} records"
        )
        write(config + '\nartist_aliases = [["lalala"]]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for artist_aliases in configuration file ({path}): must be a list of {{ artist = str, aliases = list[str] }} records"
        )
        write(config + '\nartist_aliases = [{artist="lalala", aliases="lalala"}]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for artist_aliases in configuration file ({path}): must be a list of {{ artist = str, aliases = list[str] }} records"
        )
        write(config + '\nartist_aliases = [{artist="lalala", aliases=[123]}]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for artist_aliases in configuration file ({path}): must be a list of {{ artist = str, aliases = list[str] }} records"
        )
        config += '\nartist_aliases = [{artist="tripleS", aliases=["EVOLution"]}]'

        # label_aliases
        write(config + '\nlabel_aliases = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for label_aliases in configuration file ({path}): must be a list of {{ label = str, aliases = list[str] }} records"
        )
        write(config + '\nlabel_aliases = ["lalala"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for label_aliases in configuration file ({path}): must be a list of {{ label = str, aliases = list[str] }} records"
        )
        write(config + '\nlabel_aliases = [["lalala"]]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for label_aliases in configuration file ({path}): must be a list of {{ label = str, aliases = list[str] }} records"
        )
        write(config + '\nlabel_aliases = [{label="lalala", aliases="lalala"}]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for label_aliases in configuration file ({path}): must be a list of {{ label = str, aliases = list[str] }} records"
        )
        write(config + '\nlabel_aliases = [{label="lalala", aliases=[123]}]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for label_aliases in configuration file ({path}): must be a list of {{ label = str, aliases = list[str] }} records"
        )
        config += '\nlabel_aliases = [{label="Warp", aliases=["Arbeit"]}]'

        # cover_art_stems
        write(config + '\ncover_art_stems = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for cover_art_stems in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\ncover_art_stems = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for cover_art_stems in configuration file ({path}): Each cover art stem must be of type str: got <class 'int'>"
        )
        config += '\ncover_art_stems = [ "cover" ]'

        # valid_art_exts
        write(config + '\nvalid_art_exts = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for valid_art_exts in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nvalid_art_exts = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for valid_art_exts in configuration file ({path}): Each art extension must be of type str: got <class 'int'>"
        )
        config += '\nvalid_art_exts = [ "jpg" ]'

        # write_parent_genres
        write(config + '\nwrite_parent_genres = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for write_parent_genres in configuration file ({path}): Must be a bool: got <class 'str'>"
        )

        # max_filename_bytes
        write(config + '\nmax_filename_bytes = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for max_filename_bytes in configuration file ({path}): Must be an int: got <class 'str'>"
        )
        config += "\nmax_filename_bytes = 240"

        # ignore_release_directories
        write(config + '\nignore_release_directories = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for ignore_release_directories in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nignore_release_directories = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for ignore_release_directories in configuration file ({path}): Each release directory must be of type str: got <class 'int'>"
        )
        config += '\nignore_release_directories = [ ".stversions" ]'

        # stored_metadata_rules
        write(config + '\nstored_metadata_rules = ["lalala"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value in stored_metadata_rules in configuration file ({path}): list values must be a dict: got <class 'str'>"
        )
        write(config + '\nstored_metadata_rules = [{ matcher = "tracktitle:hi", actions = ["delete:hi"] }]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            click.unstyle(str(excinfo.value))
            == f"""\
Failed to parse stored_metadata_rules in configuration file ({path}): rule {{'matcher': 'tracktitle:hi', 'actions': ['delete:hi']}}: Failed to parse action 1, invalid syntax:

    delete:hi
           ^
           Found another section after the action kind, but the delete action has no parameters. Please remove this section.
"""
        )
        write(
            config
            + '\nstored_metadata_rules = [{ matcher = "tracktitle:hi", actions = ["delete"], ignore = ["tracktitle:bye:"] }]'
        )
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            click.unstyle(str(excinfo.value))
            == f"""\
Failed to parse stored_metadata_rules in configuration file ({path}): rule {{'matcher': 'tracktitle:hi', 'actions': ['delete'], 'ignore': ['tracktitle:bye:']}}: Failed to parse ignore, invalid syntax:

    tracktitle:bye:
                   ^
                   No flags specified: Please remove this section (by deleting the colon) or specify one of the supported flags: `i` (case insensitive).
"""
        )

        # rename_source_files
        write(config + '\nrename_source_files = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for rename_source_files in configuration file ({path}): Must be a bool: got <class 'str'>"
        )

        # extract_embedded_cover_arts
        write(config + '\nextract_embedded_cover_arts = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for extract_embedded_cover_arts in configuration file ({path}): Must be a bool: got <class 'str'>"
        )


def test_vfs_config_value_validation() -> None:
    with tempfile.TemporaryDirectory() as tmpdir:
        path = Path(tmpdir) / "config.toml"
        path.touch()

        def write(x: str) -> None:
            with path.open("w") as fp:
                fp.write(x)

        config = 'music_source_dir = "~/.music-src"\n[vfs]\n'
        write(config)

        # mount_dir
        write(config + "\nmount_dir = 123")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert str(excinfo.value) == f"Invalid value for vfs.mount_dir in configuration file ({path}): must be a path"
        config += '\nmount_dir = "~/music"'

        # artists_whitelist
        write(config + '\nartists_whitelist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.artists_whitelist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nartists_whitelist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.artists_whitelist in configuration file ({path}): Each artist must be of type str: got <class 'int'>"
        )

        # genres_whitelist
        write(config + '\ngenres_whitelist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.genres_whitelist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\ngenres_whitelist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.genres_whitelist in configuration file ({path}): Each genre must be of type str: got <class 'int'>"
        )

        # labels_whitelist
        write(config + '\nlabels_whitelist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_whitelist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nlabels_whitelist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_whitelist in configuration file ({path}): Each label must be of type str: got <class 'int'>"
        )

        # artists_blacklist
        write(config + '\nartists_blacklist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.artists_blacklist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nartists_blacklist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.artists_blacklist in configuration file ({path}): Each artist must be of type str: got <class 'int'>"
        )

        # genres_blacklist
        write(config + '\ngenres_blacklist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.genres_blacklist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\ngenres_blacklist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.genres_blacklist in configuration file ({path}): Each genre must be of type str: got <class 'int'>"
        )

        # descriptors_blacklist
        write(config + '\ndescriptors_blacklist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.descriptors_blacklist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\ndescriptors_blacklist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.descriptors_blacklist in configuration file ({path}): Each descriptor must be of type str: got <class 'int'>"
        )

        # labels_blacklist
        write(config + '\nlabels_blacklist = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_blacklist in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nlabels_blacklist = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_blacklist in configuration file ({path}): Each label must be of type str: got <class 'int'>"
        )

        # labels_pinned
        write(config + '\nlabels_pinned = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_pinned in configuration file ({path}): Must be a list[str]: got <class 'str'>"
        )
        write(config + "\nlabels_pinned = [123]")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.labels_pinned in configuration file ({path}): Each label must be of type str: got <class 'int'>"
        )

        # pinned_prefix
        write(config + "\npinned_prefix = 123")
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.pinned_prefix in configuration file ({path}): Must be a string: got <class 'int'>"
        )
        write(config + '\npinned_prefix = ""')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.pinned_prefix in configuration file ({path}): Must not be empty"
        )
        write(config + '\npinned_prefix = "a/b"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.pinned_prefix in configuration file ({path}): Must not contain characters that are illegal in filenames: got 'a/b'"
        )

        write(config + '\npinned_prefix = "a\\u0000"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.pinned_prefix in configuration file ({path}): Must not contain characters that are illegal in filenames: got 'a\\x00'"
        )

        # artists_whitelist + artists_blacklist
        write(config + '\nartists_whitelist = ["a"]\nartists_blacklist = ["b"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Cannot specify both vfs.artists_whitelist and vfs.artists_blacklist in configuration file ({path}): must specify only one or the other"
        )

        # genres_whitelist + genres_blacklist
        write(config + '\ngenres_whitelist = ["a"]\ngenres_blacklist = ["b"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Cannot specify both vfs.genres_whitelist and vfs.genres_blacklist in configuration file ({path}): must specify only one or the other"
        )

        # labels_whitelist + labels_blacklist
        write(config + '\nlabels_whitelist = ["a"]\nlabels_blacklist = ["b"]')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Cannot specify both vfs.labels_whitelist and vfs.labels_blacklist in configuration file ({path}): must specify only one or the other"
        )

        # hide_genres_with_only_new_releases
        write(config + '\nhide_genres_with_only_new_releases = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.hide_genres_with_only_new_releases in configuration file ({path}): Must be a bool: got <class 'str'>"
        )

        # hide_descriptors_with_only_new_releases
        write(config + '\nhide_descriptors_with_only_new_releases = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.hide_descriptors_with_only_new_releases in configuration file ({path}): Must be a bool: got <class 'str'>"
        )

        # hide_labels_with_only_new_releases
        write(config + '\nhide_labels_with_only_new_releases = "lalala"')
        with pytest.raises(InvalidConfigValueError) as excinfo:
            Config.parse(config_path_override=path)
        assert (
            str(excinfo.value)
            == f"Invalid value for vfs.hide_labels_with_only_new_releases in configuration file ({path}): Must be a bool: got <class 'str'>"
        )
