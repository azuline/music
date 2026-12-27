//! Bindings for `music_core::rules`.
//!
//! The module is not ported yet. Its errors are defined here so that they are Rust exceptions already.

use pyo3::create_exception;
use pyo3::prelude::*;

use crate::common::{MusicError, MusicExpectedError, set_python_module};

create_exception!(_rust, TrackTagNotAllowedError, MusicExpectedError);
create_exception!(_rust, MissingConfirmerError, MusicError);
create_exception!(_rust, InvalidReplacementValueError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<TrackTagNotAllowedError>(),
        py.get_type::<MissingConfirmerError>(),
        py.get_type::<InvalidReplacementValueError>(),
    ] {
        set_python_module(&class, "music.rules")?;
    }
    Ok(())
}
