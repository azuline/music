from copy import deepcopy
from pathlib import Path

from music.audiotags import MusicDate, MusicDateRange
from music.cache import Release, Track
from music.common import Artist, ArtistMapping
from music.config import Config
from music.templates import (
    PathTemplate,
    PathTemplateConfig,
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
