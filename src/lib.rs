//! The music library and its frontends. The library reads and writes the tags of the source
//! directory and maintains the read cache. The command line, the virtual filesystem, and the watcher
//! are the frontends, which the `music` binary runs as subcommands.

pub mod audiotags;
pub mod cache;
pub mod cli;
pub mod collages;
pub mod common;
pub mod config;
pub mod genre_hierarchy;
pub mod playlists;
pub mod releases;
pub mod rule_parser;
pub mod rules;
pub mod templates;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tracks;
pub mod virtualfs;
pub mod watcher;
#[cfg(feature = "web")]
pub mod web;
