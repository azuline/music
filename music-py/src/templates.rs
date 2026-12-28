//! Bindings for `music_core::templates`.

use std::path::PathBuf;

use music_core::common::repr_str;
use music_core::templates;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple, PyType};

use crate::cache::{release_from_py, release_to_py, track_from_py, track_to_py};
use crate::common::{MusicExpectedError, set_python_module};

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [py.get_type::<InvalidPathTemplateError>(), py.get_type::<PathTemplate>()] {
        set_python_module(&class, "music.templates")?;
    }
    Ok(())
}

#[pyclass(extends = MusicExpectedError)]
pub struct InvalidPathTemplateError {
    message: String,
    /// The configuration key of the template, such as `source.release`. Empty if the error was not
    /// raised by validating a configuration.
    #[pyo3(get)]
    key: String,
}

#[pymethods]
impl InvalidPathTemplateError {
    #[new]
    fn new(message: String, key: String) -> PyClassInitializer<Self> {
        MusicExpectedError::initializer().add_subclass(Self { message, key })
    }

    // BaseException.__init__ takes no keyword arguments.
    #[pyo3(signature = (*_args, **_kwargs))]
    fn __init__(&self, _args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) {}

    fn __str__(&self) -> &str {
        &self.message
    }

    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyType>, Bound<'py, PyTuple>)> {
        let error = slf.borrow();
        Ok((slf.get_type(), (&error.message, &error.key).into_pyobject(slf.py())?))
    }
}

pub fn invalid_path_template_error(py: Python<'_>, e: templates::InvalidPathTemplateError) -> PyErr {
    // The arguments of the exception are the ones that the constructor takes.
    let class = py.get_type::<InvalidPathTemplateError>();
    match class.call1((e.message, e.key)) {
        Ok(error) => PyErr::from_value(error),
        Err(e) => e,
    }
}

/// A template, stored as its text. It is compiled on its first use, and the compiled template is
/// cached for the lifetime of the process.
#[pyclass(frozen, eq, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PathTemplate(pub templates::PathTemplate);

#[pymethods]
impl PathTemplate {
    #[classattr]
    fn __match_args__() -> (&'static str,) {
        ("text",)
    }

    #[new]
    fn new(text: String) -> Self {
        Self(templates::PathTemplate::new(text))
    }

    #[getter]
    fn text(&self) -> &str {
        &self.0.text
    }

    fn __repr__(&self) -> String {
        format!("PathTemplate(text={})", repr_str(&self.0.text))
    }

    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyType>, Bound<'py, PyTuple>)> {
        Ok((slf.get_type(), (&slf.get().0.text,).into_pyobject(slf.py())?))
    }

    // Templates are immutable, so a copy is the template itself.
    fn __copy__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }
}

// The dataclasses that hold templates are not ported yet. They are converted to and from the types
// of `music_core` wherever a ported function takes or returns them.

fn path_template_from_py(template: &Bound<'_, PyAny>) -> PyResult<templates::PathTemplate> {
    Ok(template.cast::<PathTemplate>()?.get().0.clone())
}

pub fn path_template_triad_from_py(triad: &Bound<'_, PyAny>) -> PyResult<templates::PathTemplateTriad> {
    Ok(templates::PathTemplateTriad {
        release: path_template_from_py(&triad.getattr("release")?)?,
        track: path_template_from_py(&triad.getattr("track")?)?,
        all_tracks: path_template_from_py(&triad.getattr("all_tracks")?)?,
    })
}

pub fn path_template_triad_to_py<'py>(
    py: Python<'py>,
    triad: &templates::PathTemplateTriad,
) -> PyResult<Bound<'py, PyAny>> {
    let kwargs = PyDict::new(py);
    kwargs.set_item("release", PathTemplate(triad.release.clone()))?;
    kwargs.set_item("track", PathTemplate(triad.track.clone()))?;
    kwargs.set_item("all_tracks", PathTemplate(triad.all_tracks.clone()))?;
    py.import("music.templates")?
        .getattr("PathTemplateTriad")?
        .call((), Some(&kwargs))
}

pub fn path_template_config_from_py(config: &Bound<'_, PyAny>) -> PyResult<templates::PathTemplateConfig> {
    let triad = |name: &str| path_template_triad_from_py(&config.getattr(name)?);
    Ok(templates::PathTemplateConfig {
        source: triad("source")?,
        releases: triad("releases")?,
        releases_favorite: triad("releases_favorite")?,
        releases_new: triad("releases_new")?,
        releases_added_on: triad("releases_added_on")?,
        releases_released_on: triad("releases_released_on")?,
        artists: triad("artists")?,
        genres: triad("genres")?,
        descriptors: triad("descriptors")?,
        labels: triad("labels")?,
        loose_tracks: triad("loose_tracks")?,
        collages: triad("collages")?,
        playlists: path_template_from_py(&config.getattr("playlists")?)?,
    })
}

pub fn path_template_config_to_py<'py>(
    py: Python<'py>,
    config: &templates::PathTemplateConfig,
) -> PyResult<Bound<'py, PyAny>> {
    let kwargs = PyDict::new(py);
    for (name, triad) in config.triads() {
        kwargs.set_item(name, path_template_triad_to_py(py, triad)?)?;
    }
    kwargs.set_item("playlists", PathTemplate(config.playlists.clone()))?;
    py.import("music.templates")?
        .getattr("PathTemplateConfig")?
        .call((), Some(&kwargs))
}

fn path_context_from_py(context: Option<&Bound<'_, PyAny>>) -> PyResult<Option<templates::PathContext>> {
    let Some(context) = context.filter(|context| !context.is_none()) else {
        return Ok(None);
    };
    Ok(Some(templates::PathContext {
        genre: context.getattr("genre")?.extract()?,
        artist: context.getattr("artist")?.extract()?,
        label: context.getattr("label")?.extract()?,
        descriptor: context.getattr("descriptor")?.extract()?,
        collage: context.getattr("collage")?.extract()?,
        playlist: context.getattr("playlist")?.extract()?,
    }))
}

/// `PathTemplateTriad.parse`: validate the templates of a triad. The key of the error is the name of
/// the invalid template.
#[pyfunction]
pub fn path_template_triad_parse(triad: &Bound<'_, PyAny>) -> PyResult<()> {
    path_template_triad_from_py(triad)?
        .parse()
        .map_err(|e| invalid_path_template_error(triad.py(), e))
}

/// `PathTemplateConfig.parse`: validate all the templates. The key of the error is the configuration
/// key of the invalid template, such as `source.release`.
#[pyfunction]
pub fn path_template_config_parse(config: &Bound<'_, PyAny>) -> PyResult<()> {
    path_template_config_from_py(config)?
        .parse()
        .map_err(|e| invalid_path_template_error(config.py(), e))
}

#[pyfunction]
#[pyo3(signature = (template, release, context=None, position=None))]
pub fn evaluate_release_template(
    py: Python<'_>,
    template: &PathTemplate,
    release: &Bound<'_, PyAny>,
    context: Option<&Bound<'_, PyAny>>,
    position: Option<&str>,
) -> PyResult<String> {
    let release = release_from_py(release)?;
    let context = path_context_from_py(context)?;
    templates::evaluate_release_template(&template.0, &release, context.as_ref(), position)
        .map_err(|e| invalid_path_template_error(py, e))
}

#[pyfunction]
#[pyo3(signature = (template, track, context=None, position=None))]
pub fn evaluate_track_template(
    py: Python<'_>,
    template: &PathTemplate,
    track: &Bound<'_, PyAny>,
    context: Option<&Bound<'_, PyAny>>,
    position: Option<&str>,
) -> PyResult<String> {
    let track = track_from_py(track)?;
    let context = path_context_from_py(context)?;
    templates::evaluate_track_template(&template.0, &track, context.as_ref(), position)
        .map_err(|e| invalid_path_template_error(py, e))
}

/// Three releases and one track of each, for previewing and validating templates.
#[pyfunction]
pub fn get_sample_music<'py>(py: Python<'py>, c: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>> {
    let music_source_dir: PathBuf = c.getattr("music_source_dir")?.extract()?;
    let samples = templates::get_sample_music(&music_source_dir)
        .iter()
        .map(|(release, track)| {
            let release = release_to_py(py, release)?;
            let track = track_to_py(py, track, &release)?;
            Ok((release, track))
        })
        .collect::<PyResult<Vec<_>>>()?;
    PyTuple::new(py, samples)
}
