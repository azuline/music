//! Bindings for `music_core::playlists`.
//!
//! The module is not ported yet. Its errors are defined here so that they are Rust exceptions already.

use pyo3::create_exception;
use pyo3::prelude::*;

use crate::common::{MusicExpectedError, set_python_module};

create_exception!(_rust, PlaylistModifiedDuringEditError, MusicExpectedError);
create_exception!(_rust, PlaylistDoesNotExistError, MusicExpectedError);
create_exception!(_rust, PlaylistAlreadyExistsError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<PlaylistModifiedDuringEditError>(),
        py.get_type::<PlaylistDoesNotExistError>(),
        py.get_type::<PlaylistAlreadyExistsError>(),
    ] {
        set_python_module(&class, "music.playlists")?;
    }
    Ok(())
}
