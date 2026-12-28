//! Forwards the logs of `music-core` to Python's `logging`, so that they reach the handlers that the
//! Python package sets up.

use log::{Level, LevelFilter, Log, Metadata, Record};
use pyo3::prelude::*;

struct PythonLogger;

impl Log for PythonLogger {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        // A module of music-core logs to the logger of the Python module that it is the port of.
        let name = record.target().replacen("music_core", "music", 1).replace("::", ".");
        let level = match record.level() {
            Level::Error => 40,
            Level::Warn => 30,
            Level::Info => 20,
            Level::Debug | Level::Trace => 10,
        };
        Python::attach(|py| {
            let result = py
                .import("logging")
                .and_then(|logging| logging.call_method1("getLogger", (name,)))
                .and_then(|logger| logger.call_method1("log", (level, record.args().to_string())));
            // There is nowhere to report a failure to log to.
            if let Err(e) = result {
                e.write_unraisable(py, None);
            }
        });
    }

    fn flush(&self) {}
}

pub fn init() {
    // The logger is already set if the module is initialized a second time.
    if log::set_logger(&PythonLogger).is_ok() {
        log::set_max_level(LevelFilter::Debug);
    }
}
