//! Python bindings for `music-core`, built as the `music._rust` extension module.
//!
//! Each module binds the `music-core` module of the same name. The Python package `music` decides
//! which of these bindings replace its own implementations; see `ported` in `music/common.py`. The
//! types of everything exported here are declared in `music/_rust.pyi`.

use pyo3::prelude::*;

mod common;

#[pymodule]
mod _rust {
    use super::*;

    #[pymodule_export]
    use crate::common::normalize_unicode;

    #[pymodule_init]
    fn init(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add("VERSION", music_core::common::VERSION)
    }
}
