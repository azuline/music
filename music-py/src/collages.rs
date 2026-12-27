//! Bindings for `music_core::collages`.
//!
//! The module is not ported yet. Its errors are defined here so that they are Rust exceptions already.

use pyo3::create_exception;
use pyo3::prelude::*;

use crate::common::{MusicExpectedError, set_python_module};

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
