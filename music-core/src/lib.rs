//! The music library. Each module is the Rust port of the Python module of the same name in
//! `music-py/music`, and is exposed back to Python by the `music-py` crate as `music._rust`.

pub mod audiotags;
pub mod cache;
pub mod collages;
pub mod common;
pub mod config;
pub mod genre_hierarchy;
pub mod playlists;
pub mod releases;
pub mod rule_parser;
pub mod rules;
pub mod templates;
#[cfg(test)]
mod testing;
pub mod tracks;
