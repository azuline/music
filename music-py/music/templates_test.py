import dataclasses
import pickle
from copy import deepcopy
from pathlib import Path

import pytest

from music.audiotags import MusicDate, MusicDateRange
from music.cache import Release, Track
from music.common import Artist, ArtistMapping, MusicExpectedError
from music.config import Config
from music.templates import (
    InvalidPathTemplateError,
    PathContext,
    PathTemplate,
    PathTemplateConfig,
    PathTemplateTriad,
    evaluate_release_template,
    evaluate_track_template,
    get_sample_music,
)

EMPTY_CACHED_RELEASE = Release(
    id="",
    source_path=Path(),
    cover_image_path=None,
    added_at="0000-01-01T00:00:00Z",
    datafile_mtime="999",
    releasetitle="",
    releasetype="unknown",
    releasedate=None,
    originaldate=None,
    compositiondate=None,
    recordingdate=None,
    edition=None,
    catalognumber=None,
    media=None,
    new=False,
    favorite=False,
    rating=None,
    disctotal=1,
    genres=[],
    parent_genres=[],
    secondary_genres=[],
    parent_secondary_genres=[],
    descriptors=[],
    labels=[],
    releaseartists=ArtistMapping(),
    metahash="0",
)

EMPTY_CACHED_TRACK = Track(
    id="",
    source_path=Path("hi.m4a"),
    source_mtime="",
    tracktitle="",
    tracknumber="",
    tracktotal=1,
    discnumber="",
    duration_seconds=0,
    trackartists=ArtistMapping(),
    metahash="0",
    release=EMPTY_CACHED_RELEASE,
)


def test_default_templates() -> None:
    templates = PathTemplateConfig.with_defaults()

    release = deepcopy(EMPTY_CACHED_RELEASE)
    release.releasetitle = "Title"
    release.releasedate = MusicDate(2023)
    release.releaseartists = ArtistMapping(
        main=[Artist("A1"), Artist("A2"), Artist("A3")],
        guest=[Artist("BB")],
        producer=[Artist("PP")],
    )
    release.releasetype = "single"
    assert (
        evaluate_release_template(templates.source.release, release)
        == "A1, A2 & A3 (feat. BB) (prod. PP) - 2023. Title - Single"
    )
    assert (
        evaluate_release_template(templates.collages.release, release, position="4")
        == "4. A1, A2 & A3 (feat. BB) (prod. PP) - 2023. Title - Single"
    )

    release = deepcopy(EMPTY_CACHED_RELEASE)
    release.releasetitle = "Title"
    assert evaluate_release_template(templates.source.release, release) == "Unknown Artists - Title"
    assert evaluate_release_template(templates.collages.release, release, position="4") == "4. Unknown Artists - Title"

    track = deepcopy(EMPTY_CACHED_TRACK)
    track.tracknumber = "2"
    track.tracktitle = "Trick"
    assert evaluate_track_template(templates.source.track, track) == "02. Trick.m4a"
    assert evaluate_track_template(templates.playlists, track, position="4") == "4. Unknown Artists - Trick.m4a"

    track = deepcopy(EMPTY_CACHED_TRACK)
    track.release.disctotal = 2
    track.discnumber = "4"
    track.tracknumber = "2"
    track.tracktitle = "Trick"
    track.trackartists = ArtistMapping(
        main=[Artist("Main")],
        guest=[Artist("Hi"), Artist("High"), Artist("Hye")],
    )
    assert evaluate_track_template(templates.source.track, track) == "04-02. Trick (feat. Hi, High & Hye).m4a"
    assert (
        evaluate_track_template(templates.playlists, track, position="4")
        == "4. Main (feat. Hi, High & Hye) - Trick.m4a"
    )


def test_classical(config: Config) -> None:
    """Test a complicated classical template."""

    template = PathTemplate(
        """
        {% if new %}{{ '{N}' }}{% endif %}
        {{ releaseartists.composer | map(attribute='name') | map('sortorder') | arrayfmt }} -
        {% if compositiondate %}{{ compositiondate }}.{% endif %}
        {{ releasetitle }}
        performed by {{ releaseartists | artistsfmt(omit=["composer"]) }}
        {% if releasedate %}({{ releasedate }}){% endif %}
        """
    )

    _, _, (debussy, _) = get_sample_music(config)

    assert (
        evaluate_release_template(template, debussy)
        == "Debussy, Claude - 1907. Images performed by Cleveland Orchestra under Pierre Boulez (1992)"
    )


def test_compositiondate_range(config: Config) -> None:
    template = PathTemplate(
        """
        {% if compositiondate %}
        [{{ compositiondate }}]
        {{ compositiondate.year }}
        {% if compositiondate.end %}
        {{ compositiondate.start }} to {{ compositiondate.end }}
        ({{ compositiondate.start.year }}-{{ compositiondate.end.year }})
        {% else %}
        (single)
        {% endif %}
        {% else %}
        Unknown
        {% endif %}
        {{ releasetitle }}
        """
    )
    _, _, (debussy, track) = get_sample_music(config)

    # Only a range has a start and an end.
    assert evaluate_release_template(template, debussy) == "[1907] 1907 (single) Images"

    release = deepcopy(debussy)
    release.compositiondate = MusicDateRange(MusicDate(1905), MusicDate(1912))
    assert evaluate_release_template(template, release) == "[1905-1912] 1905 1905 to 1912 (1905-1912) Images"
    track = deepcopy(track)
    track.release = release
    assert evaluate_track_template(template, track) == "[1905-1912] 1905 1905 to 1912 (1905-1912) Images.opus"

    release.compositiondate = MusicDateRange(MusicDate(1905, 10, 1), MusicDate(1912))
    assert (
        evaluate_release_template(template, release) == "[1905-10-01/1912] 1905 1905-10-01 to 1912 (1905-1912) Images"
    )

    release.compositiondate = None
    assert evaluate_release_template(template, release) == "Unknown Images"


def test_recordingdate(config: Config) -> None:
    template = PathTemplate(
        """
        {{ releasetitle }}
        {% if recordingdate %}
        (rec. {{ recordingdate }})
        {{ recordingdate.year }}
        {% if recordingdate.end %}
        {{ recordingdate.start }} to {{ recordingdate.end }}
        ({{ recordingdate.start.year }}-{{ recordingdate.end.year }})
        {% else %}
        (single)
        {% endif %}
        {% else %}
        Unknown
        {% endif %}
        """
    )
    (kimlip, _), _, (debussy, track) = get_sample_music(config)

    # The recording date is available in release and track templates, and can be a range.
    assert evaluate_release_template(template, debussy) == "Images (rec. 1990-1991) 1990 1990 to 1991 (1990-1991)"
    assert evaluate_track_template(template, track) == "Images (rec. 1990-1991) 1990 1990 to 1991 (1990-1991).opus"

    release = deepcopy(debussy)
    release.recordingdate = MusicDateRange(MusicDate(1955, 6, 10), MusicDate(1955, 6, 16))
    assert (
        evaluate_release_template(template, release)
        == "Images (rec. 1955-06-10/1955-06-16) 1955 1955-06-10 to 1955-06-16 (1955-1955)"
    )

    # Only a range has a start and an end.
    release.recordingdate = MusicDate(1981, 4, 22)
    assert evaluate_release_template(template, release) == "Images (rec. 1981-04-22) 1981 (single)"
    # It does not change the composition date.
    assert evaluate_release_template(PathTemplate("{{ compositiondate }} {{ recordingdate }}"), release) == (
        "1907 1981-04-22"
    )

    # Most releases do not have one.
    assert evaluate_release_template(template, kimlip) == "Kim Lip Unknown"


KIMLIP_CONTEXT = PathContext(genre="K-Pop", artist=None, label=None, descriptor=None, collage=None, playlist=None)

# Templates and what they render to for the Kim Lip sample release, with KIMLIP_CONTEXT and at position 3.
RELEASE_TEMPLATE_CASES = [
    # Values are formatted the way that Python formats them.
    ("{{ genres }}", "['K-Pop', 'Dance-Pop', 'Contemporary R&B']"),
    ("{{ descriptors[:2] }}", "['Female Vocalist', 'Mellow']"),
    ("{{ edition }}|{{ rating }}|{{ compositiondate }}", "None|None|None"),
    ("{{ new }}|{{ favorite }}|{{ disctotal > 1 }}", "True|False|False"),
    ("{{ none }}|{{ true }}|{{ false }}", "None|True|False"),
    ("{{ [1, 'a', none, true, 1.5] }}", "[1, 'a', None, True, 1.5]"),
    ("{{ {'a': 1, 'b': [none]} }}", "{'a': 1, 'b': [None]}"),
    ("""{{ ['it\\'s', 'say "hi"', 'both \\' "'] }}""", """["it's", 'say "hi"', 'both \\' "']"""),
    ("{{ 1.0 }}|{{ 1.5 }}|{{ 10 / 4 }}|{{ 10 // 4 }}|{{ 2 ** 3 }}|{{ 7 % 3 }}", "1.0|1.5|2.5|2|8|1"),
    ("{{ releasetitle ~ 1 ~ none }}", "Kim Lip1None"),
    ("{{ disctotal }}|{{ catalognumber }}|{{ releasetype }}", "1|CMCC11088|single"),
    ("{{ added_at }}|{{ added_at[:10] }}", "2023-04-20:23:45Z|2023-04-20"),
    # Dates.
    ("{{ releasedate }}|{{ originaldate }}", "2017-05-23|2017-05-23"),
    ("{{ releasedate.year }}|{{ releasedate.month }}|{{ releasedate.day }}", "2017|5|23"),
    ("{{ releasedate == originaldate }}", "True"),
    ("{{ releasedate or 'x' }}|{{ compositiondate or 'x' }}", "2017-05-23|x"),
    # Only a range has a start and an end.
    ("[{{ releasedate.start }}{{ compositiondate.end }}]", "[]"),
    # The position and the context of the path.
    ("{{ position }}", "3"),
    ("{{ context.genre }}|{{ context.artist }}", "K-Pop|None"),
    (
        "{{ context }}",
        "PathContext(genre='K-Pop', artist=None, label=None, descriptor=None, collage=None, playlist=None)",
    ),
    # Artists.
    ("{{ releaseartists | artistsfmt }}", "Kim Lip"),
    ("{{ releaseartists.main | artistsarrayfmt }}", "Kim Lip"),
    ("{{ releaseartists.main[0].name }}|{{ releaseartists.main[0].alias }}", "Kim Lip|False"),
    ("{{ releaseartists.main | map(attribute='name') | list }}", "['Kim Lip']"),
    ("{{ releaseartists.main }}", "[Artist(name='Kim Lip', alias=False)]"),
    (
        "{{ releaseartists }}",
        "ArtistMapping(main=[Artist(name='Kim Lip', alias=False)], guest=[], remixer=[], producer=[], "
        "composer=[], conductor=[], djmixer=[])",
    ),
    # Our filters.
    (
        "{{ releasetype | releasetypefmt }}|{{ 'djmix' | releasetypefmt }}|{{ 'ep' | releasetypefmt }}",
        "Single|DJ-Mix|EP",
    ),
    # An unknown release type is title-cased, every word of it.
    ("""{{ 'lo-fi hip hop' | releasetypefmt }}|{{ "o'neil it's" | releasetypefmt }}""", "Lo-Fi Hip Hop|O'Neil It'S"),
    ("{{ genres | arrayfmt }}", "K-Pop, Dance-Pop & Contemporary R&B"),
    ("[{{ [] | arrayfmt }}]|{{ ['a'] | arrayfmt }}|{{ ['a', 'b'] | arrayfmt }}", "[]|a|a & b"),
    (
        "{{ 'Claude Debussy' | sortorder }}|{{ 'BTS' | sortorder }}|{{ 'a b c' | sortorder }}",
        "Debussy, Claude|BTS|c, a b",
    ),
    ("{{ 'Claude Debussy' | lastname }}|{{ 'BTS' | lastname }}", "Debussy|BTS"),
    (
        "{{ '5' | rjust(3, '0') }}|{{ '12345' | rjust(3, '0') }}|[{{ 'x' | rjust(3) }}]|{{ 7 | rjust(2, '0') }}",
        "005|12345|[ x]|07",
    ),
    # The parameters of a filter can be passed by name.
    (
        "{{ '5' | rjust(width=3, fillchar='0') }}|{{ '5' | rjust(3, fillchar='0') }}|[{{ '5' | rjust(width=2) }}]",
        "005|005|[ 5]",
    ),
    # A value that is not a number converts to the default, which is zero.
    ("{{ 'A1' | int }}|{{ '' | int }}|{{ '12' | int }}|{{ 'x' | int(7) }}|{{ '3.9' | int }}", "0|0|12|7|3"),
    ("{{ rating | int }}|{{ '1.5' | float }}|{{ 'x' | float }}", "0|1.5|0.0"),
    # The builtins of Jinja.
    ("{{ genres | map('lower') | list }}", "['k-pop', 'dance-pop', 'contemporary r&b']"),
    (
        "{{ genres | length }}|{{ genres | first }}|{{ genres | join('; ') }}",
        "3|K-Pop|K-Pop; Dance-Pop; Contemporary R&B",
    ),
    (
        "{{ releasetitle | upper }}|{{ releasetitle | replace('i', 'y') }}|{{ edition | default('x') }}",
        "KIM LIP|Kym Lyp|None",
    ),
    ("{% for g in genres %}{{ loop.index }}:{{ g }} {% endfor %}", "1:K-Pop 2:Dance-Pop 3:Contemporary R&B"),
    ("{{ 'K-Pop' in genres }}|{{ 'x' not in genres }}", "True|True"),
    # An undefined variable is empty, and so is a variable of tracks in a release template.
    ("[{{ undefinedvar }}{{ tracktitle }}]{% if undefinedvar %}a{% else %}b{% endif %}", "[]b"),
    # Whitespace is collapsed and stripped. A zero-width space is not whitespace.
    ("  a\n\n  b\t\tc\x1cd \x0b e\xa0f\u3000g\u200bh  ", "a b c d e f g\u200bh"),
    ("  {{ releasetitle }}\n", "Kim Lip"),
    ("", ""),
]


@pytest.mark.parametrize(("template", "expected"), RELEASE_TEMPLATE_CASES)
def test_evaluate_release_template(config: Config, template: str, expected: str) -> None:
    (kimlip, _), _, _ = get_sample_music(config)
    assert evaluate_release_template(PathTemplate(template), kimlip, KIMLIP_CONTEXT, "3") == expected


def test_evaluate_track_template(config: Config) -> None:
    _, _, (_, debussy) = get_sample_music(config)
    template = PathTemplate(
        "{{ tracknumber }}|{{ tracktotal }}|{{ discnumber }}|{{ disctotal }}|{{ duration_seconds }}|"
        "{{ trackartists | artistsfmt }}|{{ tracktitle }}|{{ releasetitle }}|{{ compositiondate.year }}|"
        "[{{ context.genre }}]|{{ position }}"
    )
    # Without a context and a position. The extension of the track's file is appended.
    assert (
        evaluate_track_template(template, debussy)
        == "1|6|1|2|444|Claude Debussy performed by Cleveland Orchestra under Pierre Boulez|Gigues: Modéré|Images|1907|"
        "[]|None.opus"
    )
    assert evaluate_track_template(template, debussy, KIMLIP_CONTEXT, "3").endswith("|[K-Pop]|3.opus")

    # A file without an extension, and a file with two.
    track = deepcopy(debussy)
    track.source_path = Path("/dir.with.dots/noextension")
    assert evaluate_track_template(PathTemplate("{{ tracktitle }}"), track) == "Gigues: Modéré"
    track.source_path = Path("/dir/track.tar.FLAC")
    assert evaluate_track_template(PathTemplate("{{ tracktitle }}"), track) == "Gigues: Modéré.FLAC"


def test_artistsfmt(config: Config) -> None:
    (release, _), _, _ = get_sample_music(config)

    def fmt(mapping: ArtistMapping, template: str = "{{ releaseartists | artistsfmt }}") -> str:
        release.releaseartists = mapping
        return evaluate_release_template(PathTemplate(template), release)

    a, b, c, d = Artist("A"), Artist("B"), Artist("C"), Artist("D")
    assert fmt(ArtistMapping()) == "Unknown Artists"
    assert fmt(ArtistMapping(main=[a, b])) == "A & B"
    assert fmt(ArtistMapping(main=[a, b, c])) == "A, B & C"
    assert fmt(ArtistMapping(main=[a, b, c, d])) == "A et al."
    # Aliases are not written.
    assert fmt(ArtistMapping(main=[a, Artist("Alias", alias=True), b])) == "A & B"
    assert fmt(ArtistMapping(main=[Artist("Alias", alias=True)])) == "Unknown Artists"
    assert fmt(ArtistMapping(main=[a], djmixer=[b], composer=[c])) == "B pres. A"
    assert fmt(ArtistMapping(main=[a], composer=[c], conductor=[d])) == "C performed by A under D"
    assert fmt(ArtistMapping(main=[a], guest=[b], producer=[c], remixer=[d])) == "A (feat. B) (prod. C)"
    assert fmt(ArtistMapping(guest=[b])) == " (feat. B)".strip()
    everyone = ArtistMapping(main=[a], djmixer=[b], composer=[c], conductor=[d], guest=[b], producer=[c])
    assert fmt(everyone) == "B pres. A under D (feat. B) (prod. C)"
    # Omitting the DJ mixer reveals the composer.
    assert fmt(everyone, "{{ releaseartists | artistsfmt(omit=['djmixer']) }}") == (
        "C performed by A under D (feat. B) (prod. C)"
    )
    omit_all = "{{ releaseartists | artistsfmt(omit=['djmixer', 'composer', 'conductor', 'guest', 'producer']) }}"
    assert fmt(everyone, omit_all) == "A"


@pytest.mark.parametrize(
    "template",
    [
        "{{ undefinedvar.attr }}",
        "{{ releasedate.year.nope.nope }}",
        "{{ 1 + 'a' }}",
        "{{ 1 / 0 }}",
        "{{ releasetitle | int | arrayfmt }}",
        "{{ releasetitle | artistsfmt }}",
        "{{ '5' | rjust(3, 'ab') }}",
    ],
)
def test_evaluate_template_render_error(config: Config, template: str) -> None:
    """A template that fails to render raises an error instead of rendering as a bogus path."""
    (release, track), _, _ = get_sample_music(config)
    with pytest.raises(InvalidPathTemplateError, match="Failed to render template") as exc:
        evaluate_release_template(PathTemplate(template), release)
    assert exc.value.key == ""
    with pytest.raises(InvalidPathTemplateError, match="Failed to render template"):
        evaluate_track_template(PathTemplate(template), track)
    # Whether a template renders depends on the release, so it is not checked ahead of time.
    PathTemplateTriad(PathTemplate(template), PathTemplate(template), PathTemplate(template)).parse()


@pytest.mark.parametrize(
    "template",
    [
        "{% if %}",
        "{{ releasetitle",
        "{% for x in genres %}",
        "{{ releasetitle | nope }}",
        "{{ releasetitle is nope }}",
        # The filters and tests of a branch that is not rendered are validated too.
        "{% if compositiondate %}{{ releasetitle | nope }}{% endif %}",
        "{% if releasetitle is nope %}{% endif %}",
    ],
)
def test_path_template_parse_invalid(config: Config, template: str) -> None:
    """Syntax errors and unknown filters and tests are reported when the templates are validated."""
    valid = PathTemplate("{{ releasetitle }}")
    invalid = PathTemplate(template)

    for key in ["release", "track", "all_tracks"]:
        triad = PathTemplateTriad(valid, valid, valid)
        setattr(triad, key, invalid)
        with pytest.raises(InvalidPathTemplateError, match="Failed to compile template") as exc:
            triad.parse()
        assert exc.value.key == key

    # Every template of the configuration is validated.
    fields = [f.name for f in dataclasses.fields(PathTemplateConfig)]
    assert len(fields) == 13
    for field in fields:
        templates = PathTemplateConfig.with_defaults()
        templates.parse()
        if field == "playlists":
            templates.playlists = invalid
            keys = ["playlists"]
        else:
            keys = [f"{field}.release", f"{field}.track", f"{field}.all_tracks"]
        for key in keys:
            templates = PathTemplateConfig.with_defaults()
            if field == "playlists":
                templates.playlists = invalid
            else:
                setattr(getattr(templates, field), key.split(".")[1], invalid)
            with pytest.raises(InvalidPathTemplateError) as exc:
                templates.parse()
            assert exc.value.key == key

    # Rendering it also fails.
    _, _, (debussy, _) = get_sample_music(config)
    with pytest.raises(InvalidPathTemplateError):
        evaluate_release_template(invalid, debussy)


@pytest.mark.parametrize(
    "template",
    [
        # MiniJinja has no methods of Python values.
        "{{ releasetitle.upper() }}",
        "{{ tracknumber.rjust(2, '0') }}",
        # MiniJinja has no % formatting.
        "{{ '%02d' % 5 }}",
        # Not every builtin filter of Jinja2 is a builtin filter of MiniJinja.
        "{{ releasetitle | wordcount }}",
    ],
)
def test_evaluate_template_jinja2_only_features(config: Config, template: str) -> None:
    """The documented differences from Jinja2: these templates do not render."""
    (release, _), _, _ = get_sample_music(config)
    with pytest.raises(InvalidPathTemplateError):
        evaluate_release_template(PathTemplate(template), release)


def test_invalid_path_template_error() -> None:
    e = InvalidPathTemplateError("Failed to compile template: oops", key="source.release")
    assert isinstance(e, MusicExpectedError)
    assert str(e) == "Failed to compile template: oops"
    assert e.key == "source.release"
    unpickled = pickle.loads(pickle.dumps(e))
    assert type(unpickled) is InvalidPathTemplateError
    assert str(unpickled) == str(e)
    assert unpickled.key == e.key


def test_path_template_value() -> None:
    template = PathTemplate("{{ releasetitle }}")
    assert template.text == "{{ releasetitle }}"
    assert template == PathTemplate("{{ releasetitle }}")
    assert template != PathTemplate("{{ tracktitle }}")
    assert hash(template) == hash(PathTemplate("{{ releasetitle }}"))
    assert repr(template) == "PathTemplate(text='{{ releasetitle }}')"
    assert deepcopy(template) == template
    assert pickle.loads(pickle.dumps(template)) == template
    # A template is not validated until it is parsed or evaluated.
    assert PathTemplate("{% if %}").text == "{% if %}"


def test_get_sample_music(config: Config) -> None:
    samples = get_sample_music(config)
    assert [(r.releasetitle, t.tracktitle) for r, t in samples] == [
        ("Kim Lip", "Eclipse"),
        ("Young Forever (花樣年華)", "House of Cards"),
        ("Images", "Gigues: Modéré"),
    ]
    for release, track in samples:
        assert track.release is release
        assert release.source_path.parent == config.music_source_dir
        assert track.source_path.parent == release.source_path
    templates = PathTemplateConfig.with_defaults()
    assert [evaluate_release_template(templates.source.release, r) for r, _ in samples] == [
        "Kim Lip - 2017. Kim Lip - Single [NEW]",
        "BTS - 2016. Young Forever (花樣年華)",
        "Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images",
    ]
    assert [evaluate_track_template(templates.source.track, t) for _, t in samples] == [
        "01. Eclipse.opus",
        "02-05. House of Cards.opus",
        "01-01. Gigues: Modéré.opus",
    ]
    assert [evaluate_track_template(templates.releases_added_on.release, t) for _, t in samples[:1]] == [
        "[2023-04-20] Kim Lip - 2017. Kim Lip - Single [NEW].opus",
    ]
    assert [evaluate_release_template(templates.releases_released_on.release, r) for r, _ in samples[1:2]] == [
        "[2016] BTS - 2016. Young Forever (花樣年華)",
    ]
