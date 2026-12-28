//! Bindings for `music_core::common`.

use std::borrow::Cow;

use music_core::common::{self, Artist, ArtistMapping};
use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyString, PyTuple, PyType};

// The two base classes are classes rather than `create_exception!` types so that the errors that
// carry data can extend them.

#[pyclass(extends = PyException, subclass)]
pub struct MusicError;

#[pymethods]
impl MusicError {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self
    }
}

/// These errors are printed without traceback.
#[pyclass(extends = MusicError, subclass)]
pub struct MusicExpectedError;

#[pymethods]
impl MusicExpectedError {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::initializer()
    }
}

impl MusicExpectedError {
    pub fn initializer() -> PyClassInitializer<Self> {
        PyClassInitializer::from(MusicError).add_subclass(MusicExpectedError)
    }
}

create_exception!(_rust, GenreDoesNotExistError, MusicExpectedError);
create_exception!(_rust, LabelDoesNotExistError, MusicExpectedError);
create_exception!(_rust, DescriptorDoesNotExistError, MusicExpectedError);
create_exception!(_rust, ArtistDoesNotExistError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<MusicError>(),
        py.get_type::<MusicExpectedError>(),
        py.get_type::<GenreDoesNotExistError>(),
        py.get_type::<LabelDoesNotExistError>(),
        py.get_type::<DescriptorDoesNotExistError>(),
        py.get_type::<ArtistDoesNotExistError>(),
    ] {
        set_python_module(&class, "music.common")?;
    }
    Ok(())
}

/// Declare that a class belongs to the Python module that exports it, which is where Python looks a
/// class up when it unpickles an instance, and what it calls the class in a traceback.
pub fn set_python_module(class: &Bound<'_, PyType>, module: &str) -> PyResult<()> {
    class.setattr("__module__", module)
}

// The dataclasses of `music.common` are not ported yet. They are converted to and from the types of
// `music_core` wherever a ported function takes or returns them.

fn artists_from_py(artists: &Bound<'_, PyAny>) -> PyResult<Vec<Artist>> {
    artists
        .try_iter()?
        .map(|artist| {
            let artist = artist?;
            Ok(Artist {
                name: artist.getattr("name")?.extract()?,
                alias: artist.getattr("alias")?.extract()?,
            })
        })
        .collect()
}

pub fn artist_mapping_from_py(mapping: &Bound<'_, PyAny>) -> PyResult<ArtistMapping> {
    Ok(ArtistMapping {
        main: artists_from_py(&mapping.getattr("main")?)?,
        guest: artists_from_py(&mapping.getattr("guest")?)?,
        remixer: artists_from_py(&mapping.getattr("remixer")?)?,
        producer: artists_from_py(&mapping.getattr("producer")?)?,
        composer: artists_from_py(&mapping.getattr("composer")?)?,
        conductor: artists_from_py(&mapping.getattr("conductor")?)?,
        djmixer: artists_from_py(&mapping.getattr("djmixer")?)?,
    })
}

pub fn artist_mapping_to_py<'py>(py: Python<'py>, mapping: &ArtistMapping) -> PyResult<Bound<'py, PyAny>> {
    let module = py.import("music.common")?;
    let artist_class = module.getattr("Artist")?;
    let kwargs = PyDict::new(py);
    for (role, artists) in mapping.items() {
        let artists = artists
            .iter()
            .map(|a| artist_class.call1((&a.name, a.alias)))
            .collect::<PyResult<Vec<_>>>()?;
        kwargs.set_item(role, artists)?;
    }
    module.getattr("ArtistMapping")?.call((), Some(&kwargs))
}

/// Normalize to NFC. Unicode can encode the same text in multiple ways: "é" is one codepoint in NFC
/// and an "e" plus a combining accent in NFD. They look identical but compare unequal, so normalize
/// all text that is compared against metadata.
#[pyfunction]
pub fn normalize_unicode<'py>(x: Bound<'py, PyString>) -> PyResult<Bound<'py, PyString>> {
    let normalized = match x.to_str() {
        Ok(s) => match common::normalize_unicode(s) {
            Cow::Borrowed(_) => None,
            Cow::Owned(normalized) => Some(PyString::new(x.py(), &normalized)),
        },
        // Python decodes the undecodable bytes of a filename into lone surrogates, which Rust strings
        // cannot hold.
        Err(_) => Some(normalize_unicode_with_surrogates(&x)?),
    };
    Ok(normalized.unwrap_or(x))
}

/// Normalize the text between the lone surrogates and keep the surrogates. A surrogate neither
/// decomposes nor combines with its neighbors, so this equals normalizing the whole string.
fn normalize_unicode_with_surrogates<'py>(x: &Bound<'py, PyString>) -> PyResult<Bound<'py, PyString>> {
    map_text_between_surrogates(x, |valid| common::normalize_unicode(valid).into_owned())
}

/// Transform the text between the lone surrogates of a string and keep the surrogates.
fn map_text_between_surrogates<'py>(
    x: &Bound<'py, PyString>,
    f: impl Fn(&str) -> String,
) -> PyResult<Bound<'py, PyString>> {
    let encoded = x
        .call_method1("encode", ("utf-8", "surrogatepass"))?
        .cast_into::<PyBytes>()?;
    let mut rest = encoded.as_bytes();
    let mut mapped = Vec::with_capacity(rest.len());
    while !rest.is_empty() {
        let valid = match std::str::from_utf8(rest) {
            Ok(valid) => valid,
            Err(e) => std::str::from_utf8(&rest[..e.valid_up_to()]).expect("validated by the failed decode"),
        };
        mapped.extend_from_slice(f(valid).as_bytes());
        // Whatever stops the decode is a surrogate, which surrogatepass encodes into three bytes.
        let surrogate_end = (valid.len() + 3).min(rest.len());
        mapped.extend_from_slice(&rest[valid.len()..surrogate_end]);
        rest = &rest[surrogate_end..];
    }
    let decoded = PyBytes::new(x.py(), &mapped).call_method1("decode", ("utf-8", "surrogatepass"))?;
    Ok(decoded.cast_into::<PyString>()?)
}

/// Sanitize a name that Python decoded from a filename. Only a name that is not truncated may have
/// lone surrogates, which a truncation to a number of UTF-8 bytes cannot encode. Illegal characters
/// and diacritics are replaced within the text between the surrogates, which are neither.
fn sanitize<'py>(
    c: &Bound<'py, PyAny>,
    name: &Bound<'py, PyString>,
    enforce_maxlen: bool,
    f: impl Fn(&str, Option<usize>) -> String,
) -> PyResult<Bound<'py, PyString>> {
    if enforce_maxlen {
        let max_bytes: usize = c.getattr("max_filename_bytes")?.extract()?;
        return Ok(PyString::new(name.py(), &f(name.to_str()?, Some(max_bytes))));
    }
    match name.to_str() {
        Ok(valid) => Ok(PyString::new(name.py(), &f(valid, None))),
        Err(_) => map_text_between_surrogates(name, |valid| f(valid, None)),
    }
}

/// Replace illegal characters and truncate. We have 255 bytes in ext4, and we truncate to 240 in
/// order to leave room for any collision numbers.
///
/// enforce_maxlen is for host filesystems, which are sometimes subject to length constraints (e.g.
/// ext4).
#[pyfunction]
#[pyo3(signature = (c, name, enforce_maxlen, *, sanitize_diacritics=false))]
pub fn sanitize_dirname<'py>(
    c: &Bound<'py, PyAny>,
    name: &Bound<'py, PyString>,
    enforce_maxlen: bool,
    sanitize_diacritics: bool,
) -> PyResult<Bound<'py, PyString>> {
    sanitize(c, name, enforce_maxlen, |name, max_bytes| {
        common::sanitize_dirname_within(name, max_bytes, sanitize_diacritics)
    })
}

/// Same as sanitize dirname, except we preserve file extension.
#[pyfunction]
#[pyo3(signature = (c, name, enforce_maxlen, sanitize_diacritics=false))]
pub fn sanitize_filename<'py>(
    c: &Bound<'py, PyAny>,
    name: &Bound<'py, PyString>,
    enforce_maxlen: bool,
    sanitize_diacritics: bool,
) -> PyResult<Bound<'py, PyString>> {
    sanitize(c, name, enforce_maxlen, |name, max_bytes| {
        common::sanitize_filename_within(name, max_bytes, sanitize_diacritics)
    })
}
