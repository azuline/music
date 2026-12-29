//! Bindings for `music_core::genre_hierarchy`.

use music_core::genre_hierarchy;
use pyo3::prelude::*;
use pyo3::types::PyDict;

fn table_to_py<'py>(py: Python<'py>, table: &[(&str, &[&str])]) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (genre, genres) in table {
        dict.set_item(genre, genres.to_vec())?;
    }
    Ok(dict)
}

pub fn init(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add(
        "TRANSITIVE_PARENT_GENRES",
        table_to_py(py, genre_hierarchy::TRANSITIVE_PARENT_GENRES)?,
    )?;
    m.add(
        "TRANSITIVE_CHILD_GENRES",
        table_to_py(py, genre_hierarchy::TRANSITIVE_CHILD_GENRES)?,
    )?;
    m.add(
        "IMMEDIATE_CHILD_GENRES",
        table_to_py(py, genre_hierarchy::IMMEDIATE_CHILD_GENRES)?,
    )
}
