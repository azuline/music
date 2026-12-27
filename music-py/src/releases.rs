//! Bindings for `music_core::releases`.
//!
//! The module is not ported yet. Its errors are defined here so that they are Rust exceptions already.

use pyo3::create_exception;
use pyo3::prelude::*;

use crate::common::{MusicExpectedError, set_python_module};

create_exception!(_rust, InvalidCoverArtFileError, MusicExpectedError);
create_exception!(_rust, ReleaseDoesNotExistError, MusicExpectedError);
create_exception!(_rust, ReleaseEditFailedError, MusicExpectedError);
create_exception!(_rust, InvalidReleaseEditResumeFileError, MusicExpectedError);
create_exception!(_rust, UnknownArtistRoleError, MusicExpectedError);
create_exception!(_rust, InvalidRatingValueError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<InvalidCoverArtFileError>(),
        py.get_type::<ReleaseDoesNotExistError>(),
        py.get_type::<ReleaseEditFailedError>(),
        py.get_type::<InvalidReleaseEditResumeFileError>(),
        py.get_type::<UnknownArtistRoleError>(),
        py.get_type::<InvalidRatingValueError>(),
    ] {
        set_python_module(&class, "music.releases")?;
    }
    Ok(())
}
