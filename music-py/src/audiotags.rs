//! Bindings for `music_core::audiotags`.

use music_core::audiotags::{self, MusicDateOrRange};
use pyo3::create_exception;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyFloat, PyInt, PyString, PyTuple, PyType};

use crate::common::{MusicExpectedError, set_python_module};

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
