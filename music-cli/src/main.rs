//! The `music` command line interface.
//!
//! This is the port of the Python package `music_cli` next to this crate. The commands of the
//! virtual filesystem and of the watcher are not ported yet: they are passed to the Python CLI.

mod cli;
mod completion;
mod dump;
mod templates;
mod terminal;

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::cli::CliError;
use crate::terminal::{Style, echo, echo_raw, style};

/// Writes the logs to standard error, in the format of the Python CLI.
struct StderrLogger;

impl Log for StderrLogger {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARNING",
            Level::Info => "INFO",
            Level::Debug | Level::Trace => "DEBUG",
        };
        let time = chrono::Local::now().format("%H:%M:%S");
        // There is nowhere to report a failure to log to.
        let _ = writeln!(std::io::stderr().lock(), "[{time}] {level}: {}", record.args());
    }

    fn flush(&self) {}
}

fn main() -> ExitCode {
    if let Ok(instruction) = std::env::var("_MUSIC_COMPLETE") {
        return completion::run(&instruction);
    }

    if log::set_logger(&StderrLogger).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
    match cli::run(std::env::args_os().collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Expected {
            class,
            message,
            styled_message,
        }) => {
            echo_raw(&style(&format!("{class}: "), Style::RED));
            echo(styled_message.as_deref().unwrap_or(&message));
            ExitCode::FAILURE
        }
        Err(CliError::Failure(message)) => {
            let label = if std::io::stderr().is_terminal() {
                Style::RED.paint("Error:")
            } else {
                "Error:".to_owned()
            };
            eprintln!("{label} {message}");
            ExitCode::FAILURE
        }
        Err(CliError::Abort) => {
            eprintln!("Aborted!");
            ExitCode::FAILURE
        }
    }
}
