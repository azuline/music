//! Bindings for `music_core::config`.

use std::path::PathBuf;

use indexmap::IndexMap;
use music_core::config::{self, ConfigError};
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyTuple, PyType};

use crate::common::{MusicExpectedError, set_python_module};
use crate::rule_parser::{matcher_expression_to_py, rule_to_py};
use crate::templates::{path_template_config_to_py, path_template_triad_to_py};

create_exception!(_rust, ConfigNotFoundError, MusicExpectedError);
create_exception!(_rust, ConfigDecodeError, MusicExpectedError);
create_exception!(_rust, MissingConfigKeyError, MusicExpectedError);

// An invalid value is also a ValueError. A Rust exception type has one base class, so this class is
// created when the module is initialized.
static INVALID_CONFIG_VALUE_ERROR: PyOnceLock<Py<PyType>> = PyOnceLock::new();

pub fn invalid_config_value_error(py: Python<'_>) -> PyResult<&Bound<'_, PyType>> {
    let class = INVALID_CONFIG_VALUE_ERROR.get_or_try_init(py, || -> PyResult<Py<PyType>> {
        let bases = PyTuple::new(py, [py.get_type::<MusicExpectedError>(), py.get_type::<PyValueError>()])?;
        let class = py
            .get_type::<PyType>()
            .call1(("InvalidConfigValueError", bases, PyDict::new(py)))?;
        Ok(class.cast_into::<PyType>()?.unbind())
    })?;
    Ok(class.bind(py))
}

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        &py.get_type::<ConfigNotFoundError>(),
        &py.get_type::<ConfigDecodeError>(),
        &py.get_type::<MissingConfigKeyError>(),
        invalid_config_value_error(py)?,
    ] {
        set_python_module(class, "music.config")?;
    }
    Ok(())
}

pub fn config_error(py: Python<'_>, e: ConfigError) -> PyErr {
    match e {
        ConfigError::NotFound(message) => ConfigNotFoundError::new_err(message),
        ConfigError::Decode(message) => ConfigDecodeError::new_err(message),
        ConfigError::MissingKey(message) => MissingConfigKeyError::new_err(message),
        ConfigError::InvalidValue(message) => match invalid_config_value_error(py) {
            Ok(class) => PyErr::from_type(class.clone(), message),
            Err(e) => e,
        },
        ConfigError::Io(e) => e.into(),
    }
}

fn aliases_to_py<'py>(py: Python<'py>, aliases: &IndexMap<String, Vec<String>>) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (name, names) in aliases {
        dict.set_item(name, names)?;
    }
    Ok(dict)
}

// The configuration stays Python dataclasses, which the configuration that `music_core` parses is
// converted to.

fn virtual_view_config_to_py<'py>(
    module: &Bound<'py, PyModule>,
    view: &config::VirtualViewConfig,
    rule_parser: &Bound<'py, PyModule>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = module.py();
    let kwargs = PyDict::new(py);
    kwargs.set_item("name", &view.name)?;
    kwargs.set_item("entity", view.entity.as_str())?;
    kwargs.set_item(
        "matcher",
        view.matcher
            .as_ref()
            .map(|matcher| matcher_expression_to_py(rule_parser, matcher))
            .transpose()?,
    )?;
    kwargs.set_item("path_templates", path_template_triad_to_py(py, &view.path_templates)?)?;
    module.getattr("VirtualViewConfig")?.call((), Some(&kwargs))
}

fn virtual_fs_config_to_py<'py>(
    module: &Bound<'py, PyModule>,
    vfs: &config::VirtualFSConfig,
    rule_parser: &Bound<'py, PyModule>,
) -> PyResult<Bound<'py, PyAny>> {
    let views = vfs
        .views
        .iter()
        .map(|view| virtual_view_config_to_py(module, view, rule_parser))
        .collect::<PyResult<Vec<_>>>()?;
    let kwargs = PyDict::new(module.py());
    kwargs.set_item("mount_dir", &vfs.mount_dir)?;
    kwargs.set_item("views", views)?;
    kwargs.set_item("artists_whitelist", &vfs.artists_whitelist)?;
    kwargs.set_item("genres_whitelist", &vfs.genres_whitelist)?;
    kwargs.set_item("descriptors_whitelist", &vfs.descriptors_whitelist)?;
    kwargs.set_item("labels_whitelist", &vfs.labels_whitelist)?;
    kwargs.set_item("artists_blacklist", &vfs.artists_blacklist)?;
    kwargs.set_item("genres_blacklist", &vfs.genres_blacklist)?;
    kwargs.set_item("descriptors_blacklist", &vfs.descriptors_blacklist)?;
    kwargs.set_item("labels_blacklist", &vfs.labels_blacklist)?;
    kwargs.set_item("artists_pinned", &vfs.artists_pinned)?;
    kwargs.set_item("genres_pinned", &vfs.genres_pinned)?;
    kwargs.set_item("descriptors_pinned", &vfs.descriptors_pinned)?;
    kwargs.set_item("labels_pinned", &vfs.labels_pinned)?;
    kwargs.set_item("pinned_prefix", &vfs.pinned_prefix)?;
    kwargs.set_item(
        "hide_genres_with_only_new_releases",
        vfs.hide_genres_with_only_new_releases,
    )?;
    kwargs.set_item(
        "hide_descriptors_with_only_new_releases",
        vfs.hide_descriptors_with_only_new_releases,
    )?;
    kwargs.set_item(
        "hide_labels_with_only_new_releases",
        vfs.hide_labels_with_only_new_releases,
    )?;
    module.getattr("VirtualFSConfig")?.call((), Some(&kwargs))
}

fn config_to_py<'py>(class: &Bound<'py, PyType>, c: &config::Config) -> PyResult<Bound<'py, PyAny>> {
    let py = class.py();
    let module = py.import("music.config")?;
    let rule_parser = py.import("music.rule_parser")?;
    let stored_metadata_rules = c
        .stored_metadata_rules
        .iter()
        .map(|rule| rule_to_py(&rule_parser, rule))
        .collect::<PyResult<Vec<_>>>()?;
    let kwargs = PyDict::new(py);
    kwargs.set_item("music_source_dir", &c.music_source_dir)?;
    kwargs.set_item("cache_dir", &c.cache_dir)?;
    kwargs.set_item("max_proc", c.max_proc)?;
    kwargs.set_item("ignore_release_directories", &c.ignore_release_directories)?;
    kwargs.set_item("rename_source_files", c.rename_source_files)?;
    kwargs.set_item("extract_embedded_cover_arts", c.extract_embedded_cover_arts)?;
    kwargs.set_item("max_filename_bytes", c.max_filename_bytes)?;
    kwargs.set_item("cover_art_stems", &c.cover_art_stems)?;
    kwargs.set_item("valid_art_exts", &c.valid_art_exts)?;
    kwargs.set_item("write_parent_genres", c.write_parent_genres)?;
    kwargs.set_item("artist_aliases_map", aliases_to_py(py, &c.artist_aliases_map)?)?;
    kwargs.set_item(
        "artist_aliases_parents_map",
        aliases_to_py(py, &c.artist_aliases_parents_map)?,
    )?;
    kwargs.set_item("label_aliases_map", aliases_to_py(py, &c.label_aliases_map)?)?;
    kwargs.set_item(
        "label_aliases_parents_map",
        aliases_to_py(py, &c.label_aliases_parents_map)?,
    )?;
    kwargs.set_item("path_templates", path_template_config_to_py(py, &c.path_templates)?)?;
    kwargs.set_item("stored_metadata_rules", stored_metadata_rules)?;
    kwargs.set_item("vfs", virtual_fs_config_to_py(&module, &c.vfs, &rule_parser)?)?;
    class.call((), Some(&kwargs))
}

/// `Config.parse`: read the configuration file at `config_path_override`, or at the default path if
/// None.
#[pyfunction]
#[pyo3(signature = (cls, config_path_override=None))]
pub fn config_parse<'py>(
    cls: &Bound<'py, PyType>,
    config_path_override: Option<PathBuf>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = cls.py();
    let parsed = config::Config::parse(config_path_override.as_deref());
    config_to_py(cls, &parsed.map_err(|e| config_error(py, e))?)
}
