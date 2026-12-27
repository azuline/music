//! The cache module encapsulates the read cache database, a SQLite database that replicates the
//! metadata of the source files so that reads are fast.
//!
//! Only the data types of the cached entities are ported so far.

use std::path::PathBuf;
use std::sync::Arc;

use crate::audiotags::{MusicDate, MusicDateOrRange};
use crate::common::ArtistMapping;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub id: String,
    pub source_path: PathBuf,
    pub cover_image_path: Option<PathBuf>,
    /// ISO8601 timestamp.
    pub added_at: String,
    pub datafile_mtime: String,
    pub releasetitle: String,
    pub releasetype: String,
    pub releasedate: Option<MusicDate>,
    pub originaldate: Option<MusicDate>,
    pub compositiondate: Option<MusicDateOrRange>,
    pub edition: Option<String>,
    pub catalognumber: Option<String>,
    pub media: Option<String>,
    pub new: bool,
    pub favorite: bool,
    pub rating: Option<i64>,
    pub disctotal: i64,
    pub genres: Vec<String>,
    pub parent_genres: Vec<String>,
    pub secondary_genres: Vec<String>,
    pub parent_secondary_genres: Vec<String>,
    pub descriptors: Vec<String>,
    pub labels: Vec<String>,
    pub releaseartists: ArtistMapping,
    pub metahash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    pub source_path: PathBuf,
    pub source_mtime: String,
    pub tracktitle: String,
    pub tracknumber: String,
    pub tracktotal: i64,
    pub discnumber: String,
    pub duration_seconds: i64,
    pub trackartists: ArtistMapping,
    pub metahash: String,

    /// Shared between the tracks of the release.
    pub release: Arc<Release>,
}
