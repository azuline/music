//! Bindings for `music_core::rule_parser`.
//!
//! The module is not ported yet. Its errors are defined here so that they are Rust exceptions already.

use pyo3::create_exception;
use pyo3::prelude::*;

use crate::common::{MusicExpectedError, set_python_module};

create_exception!(_rust, InvalidRuleError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    set_python_module(&py.get_type::<InvalidRuleError>(), "music.rule_parser")
}
