//! Bindings for `music::watcher::watcher`.

use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;

use crate::cache::config_from_py;

/// Watch the source directory forever. `ready` is an event that is set once the listener is
/// watching.
#[pyfunction]
#[pyo3(signature = (c, ready=None))]
pub fn start_watchdog(c: &Bound<'_, PyAny>, ready: Option<Py<PyAny>>) -> PyResult<()> {
    let py = c.py();
    let c = config_from_py(c)?;
    py.detach(|| {
        let ready = ready.map(|ready| -> Box<dyn FnOnce()> {
            Box::new(move || {
                Python::attach(|py| {
                    if let Err(e) = ready.call_method0(py, "set") {
                        e.print(py);
                    }
                });
            })
        });
        music::watcher::start_watchdog(&c, ready)
    })
    .map_err(|e| PyOSError::new_err(format!("Failed to watch the source directory: {e}")))
}
