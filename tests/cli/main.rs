//! Tests of the `music` program, which run it as a user would. These spot-check that the commands
//! reach the library; the exhaustive tests of the behavior are next to the functions of the library.

#[path = "../common/mod.rs"]
mod common;

mod arguments;
mod dump;
mod e2e;
mod templates;
