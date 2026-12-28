//! Bindings for `music_core::playlists`.

use std::path::PathBuf;

use music_core::config::Config;
use music_core::playlists::{self, PlaylistsError};
use pyo3::create_exception;
use pyo3::prelude::*;

use crate::cache::{cache_error, config_from_py};
use crate::collages::DescriptionMismatchError;
use crate::common::{MusicExpectedError, set_python_module};
use crate::releases::InvalidCoverArtFileError;
use crate::tracks::TrackDoesNotExistError;

create_exception!(_rust, PlaylistModifiedDuringEditError, MusicExpectedError);
create_exception!(_rust, PlaylistDoesNotExistError, MusicExpectedError);
create_exception!(_rust, PlaylistAlreadyExistsError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<PlaylistModifiedDuringEditError>(),
        py.get_type::<PlaylistDoesNotExistError>(),
        py.get_type::<PlaylistAlreadyExistsError>(),
    ] {
        set_python_module(&class, "music.playlists")?;
    }
    Ok(())
}

fn playlists_error(py: Python<'_>, e: PlaylistsError) -> PyErr {
    match e {
        PlaylistsError::DescriptionMismatch(message) => DescriptionMismatchError::new_err(message),
        PlaylistsError::PlaylistModifiedDuringEdit(message) => PlaylistModifiedDuringEditError::new_err(message),
        PlaylistsError::PlaylistDoesNotExist(message) => PlaylistDoesNotExistError::new_err(message),
        PlaylistsError::PlaylistAlreadyExists(message) => PlaylistAlreadyExistsError::new_err(message),
        PlaylistsError::TrackDoesNotExist(message) => TrackDoesNotExistError::new_err(message),
        PlaylistsError::InvalidCoverArtFile(message) => InvalidCoverArtFileError::new_err(message),
        PlaylistsError::Cache(e) => cache_error(py, e),
    }
}

fn run<T: Send>(c: &Bound<'_, PyAny>, f: impl FnOnce(&Config) -> Result<T, PlaylistsError> + Send) -> PyResult<T> {
    let py = c.py();
    let c = config_from_py(c)?;
    py.detach(|| f(&c)).map_err(|e| playlists_error(py, e))
}

#[pyfunction]
pub fn create_playlist(c: &Bound<'_, PyAny>, name: &str) -> PyResult<()> {
    run(c, |c| playlists::create_playlist(c, name))
}

#[pyfunction]
pub fn delete_playlist(c: &Bound<'_, PyAny>, name: &str) -> PyResult<()> {
    run(c, |c| playlists::delete_playlist(c, name))
}

#[pyfunction]
pub fn rename_playlist(c: &Bound<'_, PyAny>, old_name: &str, new_name: &str) -> PyResult<()> {
    run(c, |c| playlists::rename_playlist(c, old_name, new_name))
}

#[pyfunction]
pub fn remove_track_from_playlist(c: &Bound<'_, PyAny>, playlist_name: &str, track_id: &str) -> PyResult<()> {
    run(c, |c| playlists::remove_track_from_playlist(c, playlist_name, track_id))
}

#[pyfunction]
pub fn add_track_to_playlist(c: &Bound<'_, PyAny>, playlist_name: &str, track_id: &str) -> PyResult<()> {
    run(c, |c| playlists::add_track_to_playlist(c, playlist_name, track_id))
}

/// Serialize a playlist's track list into a newline-delimited string of track descriptions,
/// suitable for editing. The frontend is responsible for presenting this to the user and passing
/// the edited result to `upsert_playlist`.
#[pyfunction]
pub fn serialize_playlist(c: &Bound<'_, PyAny>, playlist_name: &str) -> PyResult<String> {
    run(c, |c| playlists::serialize_playlist(c, playlist_name))
}

/// Apply an edited newline-delimited string of track descriptions (see `serialize_playlist`) to a
/// playlist, reordering/removing tracks to match.
#[pyfunction]
#[pyo3(signature = (c, playlist_name, edited_descriptions, *, original_descriptions=None))]
pub fn upsert_playlist(
    c: &Bound<'_, PyAny>,
    playlist_name: &str,
    edited_descriptions: &str,
    original_descriptions: Option<&str>,
) -> PyResult<()> {
    run(c, |c| {
        playlists::upsert_playlist(c, playlist_name, edited_descriptions, original_descriptions)
    })
}

/// This function removes all potential cover arts for the playlist, and then copies the file
/// file located at the passed in path to be the playlist's art file.
#[pyfunction]
pub fn set_playlist_cover_art(c: &Bound<'_, PyAny>, playlist_name: &str, new_cover_art_path: PathBuf) -> PyResult<()> {
    run(c, |c| {
        playlists::set_playlist_cover_art(c, playlist_name, &new_cover_art_path)
    })
}

/// This function removes all potential cover arts for the playlist.
#[pyfunction]
pub fn delete_playlist_cover_art(c: &Bound<'_, PyAny>, playlist_name: &str) -> PyResult<()> {
    run(c, |c| playlists::delete_playlist_cover_art(c, playlist_name))
}

#[pyfunction]
pub fn playlist_path(c: &Bound<'_, PyAny>, name: &str) -> PyResult<PathBuf> {
    Ok(playlists::playlist_path(&config_from_py(c)?, name))
}
