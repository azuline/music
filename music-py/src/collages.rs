//! Bindings for `music_core::collages`.

use std::path::PathBuf;

use music_core::collages::{self, CollagesError};
use music_core::config::Config;
use pyo3::create_exception;
use pyo3::prelude::*;

use crate::cache::{cache_error, config_from_py};
use crate::common::{MusicExpectedError, set_python_module};
use crate::releases::ReleaseDoesNotExistError;

create_exception!(_rust, DescriptionMismatchError, MusicExpectedError);
create_exception!(_rust, CollageModifiedDuringEditError, MusicExpectedError);
create_exception!(_rust, CollageDoesNotExistError, MusicExpectedError);
create_exception!(_rust, CollageAlreadyExistsError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<DescriptionMismatchError>(),
        py.get_type::<CollageModifiedDuringEditError>(),
        py.get_type::<CollageDoesNotExistError>(),
        py.get_type::<CollageAlreadyExistsError>(),
    ] {
        set_python_module(&class, "music.collages")?;
    }
    Ok(())
}

fn collages_error(py: Python<'_>, e: CollagesError) -> PyErr {
    match e {
        CollagesError::DescriptionMismatch(message) => DescriptionMismatchError::new_err(message),
        CollagesError::CollageModifiedDuringEdit(message) => CollageModifiedDuringEditError::new_err(message),
        CollagesError::CollageDoesNotExist(message) => CollageDoesNotExistError::new_err(message),
        CollagesError::CollageAlreadyExists(message) => CollageAlreadyExistsError::new_err(message),
        CollagesError::ReleaseDoesNotExist(message) => ReleaseDoesNotExistError::new_err(message),
        CollagesError::Cache(e) => cache_error(py, e),
    }
}

fn run<T: Send>(c: &Bound<'_, PyAny>, f: impl FnOnce(&Config) -> Result<T, CollagesError> + Send) -> PyResult<T> {
    let py = c.py();
    let c = config_from_py(c)?;
    py.detach(|| f(&c)).map_err(|e| collages_error(py, e))
}

#[pyfunction]
pub fn create_collage(c: &Bound<'_, PyAny>, name: &str) -> PyResult<()> {
    run(c, |c| collages::create_collage(c, name))
}

#[pyfunction]
pub fn delete_collage(c: &Bound<'_, PyAny>, name: &str) -> PyResult<()> {
    run(c, |c| collages::delete_collage(c, name))
}

#[pyfunction]
pub fn rename_collage(c: &Bound<'_, PyAny>, old_name: &str, new_name: &str) -> PyResult<()> {
    run(c, |c| collages::rename_collage(c, old_name, new_name))
}

#[pyfunction]
pub fn remove_release_from_collage(c: &Bound<'_, PyAny>, collage_name: &str, release_id: &str) -> PyResult<()> {
    run(c, |c| {
        collages::remove_release_from_collage(c, collage_name, release_id)
    })
}

#[pyfunction]
pub fn add_release_to_collage(c: &Bound<'_, PyAny>, collage_name: &str, release_id: &str) -> PyResult<()> {
    run(c, |c| collages::add_release_to_collage(c, collage_name, release_id))
}

/// Serialize a collage's release list into a newline-delimited string of release descriptions,
/// suitable for editing. The frontend is responsible for presenting this to the user and passing
/// the edited result to `upsert_collage`.
#[pyfunction]
pub fn serialize_collage(c: &Bound<'_, PyAny>, collage_name: &str) -> PyResult<String> {
    run(c, |c| collages::serialize_collage(c, collage_name))
}

/// Apply an edited newline-delimited string of release descriptions (see `serialize_collage`) to a
/// collage, reordering/removing releases to match.
#[pyfunction]
#[pyo3(signature = (c, collage_name, edited_descriptions, *, original_descriptions=None))]
pub fn upsert_collage(
    c: &Bound<'_, PyAny>,
    collage_name: &str,
    edited_descriptions: &str,
    original_descriptions: Option<&str>,
) -> PyResult<()> {
    run(c, |c| {
        collages::upsert_collage(c, collage_name, edited_descriptions, original_descriptions)
    })
}

#[pyfunction]
pub fn collage_path(c: &Bound<'_, PyAny>, name: &str) -> PyResult<PathBuf> {
    Ok(collages::collage_path(&config_from_py(c)?, name))
}
