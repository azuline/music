//! Bindings for `music_core::audiotags`.

use music_core::audiotags::{self, MusicDateOrRange};
use pyo3::create_exception;
use std::path::PathBuf;

use pyo3::exceptions::{PyException, PyOSError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyFloat, PyInt, PyString, PyTuple, PyType};

use crate::common::{MusicExpectedError, artist_mapping_from_py, artist_mapping_to_py, set_python_module};

create_exception!(_rust, UnsupportedFiletypeError, MusicExpectedError);
create_exception!(_rust, UnsupportedTagValueTypeError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<UnsupportedFiletypeError>(),
        py.get_type::<UnsupportedTagValueTypeError>(),
        py.get_type::<MusicDate>(),
        py.get_type::<MusicDateRange>(),
    ] {
        set_python_module(&class, "music.audiotags")?;
    }
    Ok(())
}

/// A tag value that may hold a date. Tags are strings, but a year that a user typed into a TOML file
/// without quotes is a number.
enum DateInput<'py> {
    Missing,
    Text(Bound<'py, PyString>),
    Year(i32),
}

impl<'py> DateInput<'py> {
    fn extract(value: Option<&Bound<'py, PyAny>>) -> PyResult<Self> {
        let Some(value) = value.filter(|value| !value.is_none()) else {
            return Ok(DateInput::Missing);
        };
        if let Ok(text) = value.cast::<PyString>() {
            return Ok(DateInput::Text(text.clone()));
        }
        // A number that is not a year is an error rather than a missing date, so that a mistake in
        // an edited file does not clear the date.
        let out_of_range = || PyValueError::new_err(format!("{value} is not a year"));
        let year = if value.is_instance_of::<PyInt>() {
            value.extract::<i32>().map_err(|_| out_of_range())?
        } else if let Ok(year) = value.cast::<PyFloat>() {
            let year = year.value().trunc();
            if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&year) {
                return Err(out_of_range());
            }
            year as i32
        } else {
            return Err(PyTypeError::new_err(format!(
                "a date must be a str or a number, not {}",
                value.get_type().qualname()?
            )));
        };
        // Zero is how an absent year is written in a TOML file, which has no null.
        Ok(if year == 0 {
            DateInput::Missing
        } else {
            DateInput::Year(year)
        })
    }
}

fn date_or_range_to_py(py: Python<'_>, date: MusicDateOrRange) -> PyResult<Py<PyAny>> {
    Ok(match date {
        MusicDateOrRange::Date(date) => Py::new(py, MusicDate(date))?.into_any(),
        MusicDateOrRange::Range(range) => Py::new(py, MusicDateRange(range))?.into_any(),
    })
}

/// A date or a date range, or None.
pub fn optional_date_or_range_to_py(py: Python<'_>, date: Option<MusicDateOrRange>) -> PyResult<Py<PyAny>> {
    date.map_or_else(|| Ok(py.None()), |date| date_or_range_to_py(py, date))
}

/// A MusicDate, a MusicDateRange, or None.
pub fn optional_date_or_range_from_py(date: &Bound<'_, PyAny>) -> PyResult<Option<MusicDateOrRange>> {
    if date.is_none() {
        Ok(None)
    } else if let Ok(range) = date.cast::<MusicDateRange>() {
        Ok(Some(MusicDateOrRange::Range(range.get().0)))
    } else {
        Ok(Some(MusicDateOrRange::Date(date.cast::<MusicDate>()?.get().0)))
    }
}

#[pyclass(frozen, eq, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MusicDate(pub audiotags::MusicDate);

#[pymethods]
impl MusicDate {
    #[classattr]
    fn __match_args__() -> (&'static str, &'static str, &'static str) {
        ("year", "month", "day")
    }

    #[new]
    #[pyo3(signature = (year, month=None, day=None))]
    fn new(year: i32, month: Option<u8>, day: Option<u8>) -> Self {
        Self(audiotags::MusicDate::new(year, month, day))
    }

    #[getter]
    fn year(&self) -> i32 {
        self.0.year
    }

    #[getter]
    fn month(&self) -> Option<u8> {
        self.0.month
    }

    #[getter]
    fn day(&self) -> Option<u8> {
        self.0.day
    }

    /// Parse a year or a date. Returns None for a value that is neither.
    #[classmethod]
    fn parse(_cls: &Bound<'_, PyType>, value: Option<&Bound<'_, PyAny>>) -> PyResult<Option<MusicDate>> {
        Ok(match DateInput::extract(value)? {
            DateInput::Missing => None,
            // Text that Rust cannot hold has lone surrogates in it, which are not in any date.
            DateInput::Text(text) => text.to_str().ok().and_then(audiotags::MusicDate::parse).map(MusicDate),
            DateInput::Year(year) => Some(MusicDate(audiotags::MusicDate::from_year(year))),
        })
    }

    fn __str__(&self) -> String {
        self.0.to_string()
    }

    fn __repr__(&self) -> String {
        let part = |x: Option<u8>| x.map_or("None".to_owned(), |x| x.to_string());
        format!(
            "MusicDate(year={}, month={}, day={})",
            self.0.year,
            part(self.0.month),
            part(self.0.day)
        )
    }

    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyType>, Bound<'py, PyTuple>)> {
        let date = slf.get().0;
        Ok((
            slf.get_type(),
            (date.year, date.month, date.day).into_pyobject(slf.py())?,
        ))
    }

    // Dates are immutable, so a copy is the date itself.
    fn __copy__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }
}

/// A span between two dates, for works that were composed over several years. The string format is
/// `YYYY-YYYY` if both dates are years, and otherwise the two dates separated by a slash, as in ISO
/// 8601 (`YYYY-MM-DD/YYYY-MM-DD`).
#[pyclass(frozen, eq, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MusicDateRange(pub audiotags::MusicDateRange);

#[pymethods]
impl MusicDateRange {
    #[classattr]
    fn __match_args__() -> (&'static str, &'static str) {
        ("start", "end")
    }

    #[new]
    fn new(start: &MusicDate, end: &MusicDate) -> Self {
        Self(audiotags::MusicDateRange {
            start: start.0,
            end: end.0,
        })
    }

    #[getter]
    fn start(&self) -> MusicDate {
        MusicDate(self.0.start)
    }

    #[getter]
    fn end(&self) -> MusicDate {
        MusicDate(self.0.end)
    }

    // The parts of the start date, so that a path template can read the year of a tag that holds
    // either a date or a date range.
    #[getter]
    fn year(&self) -> i32 {
        self.0.start.year
    }

    #[getter]
    fn month(&self) -> Option<u8> {
        self.0.start.month
    }

    #[getter]
    fn day(&self) -> Option<u8> {
        self.0.start.day
    }

    /// Parse a tag that holds either a date or a date range. A range that starts and ends on the
    /// same date is that date. A range that ends before it starts is not a range.
    #[classmethod]
    fn parse(cls: &Bound<'_, PyType>, value: Option<&Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        let py = cls.py();
        let date = match DateInput::extract(value)? {
            DateInput::Missing => None,
            DateInput::Text(text) => text.to_str().ok().and_then(audiotags::MusicDateRange::parse),
            DateInput::Year(year) => Some(MusicDateOrRange::Date(audiotags::MusicDate::from_year(year))),
        };
        optional_date_or_range_to_py(py, date)
    }

    fn __str__(&self) -> String {
        self.0.to_string()
    }

    fn __repr__(&self) -> String {
        format!(
            "MusicDateRange(start={}, end={})",
            self.start().__repr__(),
            self.end().__repr__()
        )
    }

    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyType>, Bound<'py, PyTuple>)> {
        let range = slf.get();
        Ok((slf.get_type(), (range.start(), range.end()).into_pyobject(slf.py())?))
    }

    // Date ranges are immutable, so a copy is the date range itself.
    fn __copy__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }
}

// `AudioTags` and `AudioFileState` stay Python dataclasses, as the rest of the Python library
// modifies their fields in place. They are converted to and from the types of `music_core` wherever
// a ported function takes or returns them.

pub fn audio_tags_error(e: audiotags::AudioTagsError) -> PyErr {
    match e {
        audiotags::AudioTagsError::UnsupportedFiletype(m) => UnsupportedFiletypeError::new_err(m),
        audiotags::AudioTagsError::UnsupportedTagValueType(m) => UnsupportedTagValueTypeError::new_err(m),
        audiotags::AudioTagsError::Io(m) => PyOSError::new_err(m),
    }
}

fn optional_date_from_py(date: &Bound<'_, PyAny>) -> PyResult<Option<audiotags::MusicDate>> {
    match optional_date_or_range_from_py(date)? {
        None => Ok(None),
        Some(MusicDateOrRange::Date(date)) => Ok(Some(date)),
        Some(MusicDateOrRange::Range(_)) => Err(PyTypeError::new_err("expected a MusicDate, not a MusicDateRange")),
    }
}

fn audio_tags_from_py(tags: &Bound<'_, PyAny>) -> PyResult<audiotags::AudioTags> {
    Ok(audiotags::AudioTags {
        id: tags.getattr("id")?.extract()?,
        release_id: tags.getattr("release_id")?.extract()?,
        tracktitle: tags.getattr("tracktitle")?.extract()?,
        tracknumber: tags.getattr("tracknumber")?.extract()?,
        tracktotal: tags.getattr("tracktotal")?.extract()?,
        discnumber: tags.getattr("discnumber")?.extract()?,
        disctotal: tags.getattr("disctotal")?.extract()?,
        trackartists: artist_mapping_from_py(&tags.getattr("trackartists")?)?,
        releasetitle: tags.getattr("releasetitle")?.extract()?,
        releasetype: tags
            .getattr("releasetype")?
            .extract::<Option<String>>()?
            .unwrap_or_default(),
        releasedate: optional_date_from_py(&tags.getattr("releasedate")?)?,
        originaldate: optional_date_from_py(&tags.getattr("originaldate")?)?,
        compositiondate: optional_date_or_range_from_py(&tags.getattr("compositiondate")?)?,
        recordingdate: optional_date_or_range_from_py(&tags.getattr("recordingdate")?)?,
        genre: tags.getattr("genre")?.extract()?,
        secondarygenre: tags.getattr("secondarygenre")?.extract()?,
        descriptor: tags.getattr("descriptor")?.extract()?,
        edition: tags.getattr("edition")?.extract()?,
        label: tags.getattr("label")?.extract()?,
        catalognumber: tags.getattr("catalognumber")?.extract()?,
        media: tags.getattr("media")?.extract()?,
        releaseartists: artist_mapping_from_py(&tags.getattr("releaseartists")?)?,
        duration_sec: tags.getattr("duration_sec")?.extract()?,
        path: tags.getattr("path")?.extract()?,
    })
}

pub fn audio_tags_to_py<'py>(
    cls: &Bound<'py, PyAny>,
    tags: &audiotags::AudioTags,
    path: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = cls.py();
    let kwargs = PyDict::new(py);
    kwargs.set_item("id", &tags.id)?;
    kwargs.set_item("release_id", &tags.release_id)?;
    kwargs.set_item("tracktitle", &tags.tracktitle)?;
    kwargs.set_item("tracknumber", &tags.tracknumber)?;
    kwargs.set_item("tracktotal", tags.tracktotal)?;
    kwargs.set_item("discnumber", &tags.discnumber)?;
    kwargs.set_item("disctotal", tags.disctotal)?;
    kwargs.set_item("trackartists", artist_mapping_to_py(py, &tags.trackartists)?)?;
    kwargs.set_item("releasetitle", &tags.releasetitle)?;
    kwargs.set_item("releasetype", &tags.releasetype)?;
    kwargs.set_item(
        "releasedate",
        optional_date_or_range_to_py(py, tags.releasedate.map(Into::into))?,
    )?;
    kwargs.set_item(
        "originaldate",
        optional_date_or_range_to_py(py, tags.originaldate.map(Into::into))?,
    )?;
    kwargs.set_item(
        "compositiondate",
        optional_date_or_range_to_py(py, tags.compositiondate)?,
    )?;
    kwargs.set_item("recordingdate", optional_date_or_range_to_py(py, tags.recordingdate)?)?;
    kwargs.set_item("genre", &tags.genre)?;
    kwargs.set_item("secondarygenre", &tags.secondarygenre)?;
    kwargs.set_item("descriptor", &tags.descriptor)?;
    kwargs.set_item("edition", &tags.edition)?;
    kwargs.set_item("label", &tags.label)?;
    kwargs.set_item("catalognumber", &tags.catalognumber)?;
    kwargs.set_item("media", &tags.media)?;
    kwargs.set_item("releaseartists", artist_mapping_to_py(py, &tags.releaseartists)?)?;
    kwargs.set_item("duration_sec", tags.duration_sec)?;
    kwargs.set_item("path", path)?;
    cls.call((), Some(&kwargs))
}

/// Read the tags of an audio file on disk.
#[pyfunction]
pub fn audio_tags_from_file<'py>(cls: &Bound<'py, PyAny>, p: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let path: PathBuf = p.extract()?;
    let tags = cls
        .py()
        .detach(|| audiotags::AudioTags::from_file(&path))
        .map_err(audio_tags_error)?;
    audio_tags_to_py(cls, &tags, p)
}

/// Flush the current tags to the file on disk. The file is left untouched, and keeps its mtime, if
/// it already stores exactly these tags in the canonical format.
#[pyfunction]
#[pyo3(signature = (tags, c, *, validate = true))]
pub fn audio_tags_flush(tags: &Bound<'_, PyAny>, c: &Bound<'_, PyAny>, validate: bool) -> PyResult<()> {
    let py = tags.py();
    if !validate && !py.import("sys")?.getattr("modules")?.contains("pytest")? {
        return Err(PyException::new_err("Validate can only be turned off by tests."));
    }
    let write_parent_genres: bool = c.getattr("write_parent_genres")?.extract()?;
    let mut core_tags = audio_tags_from_py(tags)?;
    let result = py.detach(|| core_tags.flush(write_parent_genres, validate));
    // Writing normalizes these fields of the tags.
    tags.setattr("releasetype", &core_tags.releasetype)?;
    tags.setattr("tracknumber", &core_tags.tracknumber)?;
    tags.setattr("discnumber", &core_tags.discnumber)?;
    result.map(|_| ()).map_err(audio_tags_error)
}

/// Read an audio file's tags and whether a reflush has anything to do on the file.
#[pyfunction]
pub fn read_audio_file_state<'py>(c: &Bound<'py, PyAny>, p: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = c.py();
    let write_parent_genres: bool = c.getattr("write_parent_genres")?.extract()?;
    let path: PathBuf = p.extract()?;
    let state = py
        .detach(|| audiotags::read_audio_file_state(write_parent_genres, &path))
        .map_err(audio_tags_error)?;
    let module = py.import("music.audiotags")?;
    let tags = audio_tags_to_py(&module.getattr("AudioTags")?, &state.tags, p)?;
    module
        .getattr("AudioFileState")?
        .call1((tags, state.needs_tag_flush, state.has_embedded_art))
}

/// Read the images embedded in an audio file. The front cover is returned first if the file marks
/// one; the other images follow in their on-disk order.
#[pyfunction]
pub fn read_embedded_arts<'py>(py: Python<'py>, p: PathBuf) -> PyResult<Vec<Bound<'py, PyBytes>>> {
    let arts = py
        .detach(|| audiotags::read_embedded_arts(&p))
        .map_err(audio_tags_error)?;
    Ok(arts.iter().map(|art| PyBytes::new(py, art)).collect())
}

/// Remove the embedded images whose bytes equal one of `arts` from an audio file. Other embedded
/// images are kept. Returns whether the file was modified.
#[pyfunction]
pub fn remove_embedded_arts(py: Python<'_>, p: PathBuf, arts: Vec<Vec<u8>>) -> PyResult<bool> {
    py.detach(|| audiotags::remove_embedded_arts(&p, &arts))
        .map_err(audio_tags_error)
}

#[pyfunction]
#[pyo3(signature = (main, *, remixer = None, composer = None, conductor = None, producer = None, dj = None))]
pub fn parse_artist_string<'py>(
    py: Python<'py>,
    main: Option<&str>,
    remixer: Option<&str>,
    composer: Option<&str>,
    conductor: Option<&str>,
    producer: Option<&str>,
    dj: Option<&str>,
) -> PyResult<Bound<'py, PyAny>> {
    let mapping = audiotags::parse_artist_string(audiotags::ArtistTags {
        main,
        remixer,
        composer,
        conductor,
        producer,
        dj,
    });
    artist_mapping_to_py(py, &mapping)
}

#[pyfunction]
pub fn format_artist_string(mapping: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(audiotags::format_artist_string(&artist_mapping_from_py(mapping)?))
}
