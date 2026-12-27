//! The `music` command line interface.
//!
//! The implementation is still the Python package `music_cli` next to this crate. It is ported once
//! `music-core` is complete; until then this binary is not installed and only reports its version.

use std::process::ExitCode;

use music_core::common::VERSION;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => {
            println!("music {VERSION}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("The Rust CLI is not ported yet. Run the Python CLI instead: python -m music_cli");
            ExitCode::from(2)
        }
    }
}
