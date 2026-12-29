//! Bindings for `music::releases`.

use std::collections::HashSet;
use std::path::PathBuf;

use music::releases::{self, ReleasesError, SingleReleaseType, TagEntity};
use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::cache::{cache_error, config_from_py, release_from_py, releases_to_py};
use crate::common::{MusicExpectedError, set_python_module};
use crate::rule_parser::{actions_from_py, matcher_expression_from_py};
use crate::rules::{Execution, music_error, rules_error};

create_exception!(_rust, InvalidCoverArtFileError, MusicExpectedError);
create_exception!(_rust, ReleaseDoesNotExistError, MusicExpectedError);
create_exception!(_rust, ReleaseEditFailedError, MusicExpectedError);
create_exception!(_rust, InvalidReleaseEditResumeFileError, MusicExpectedError);
create_exception!(_rust, UnknownArtistRoleError, MusicExpectedError);
create_exception!(_rust, InvalidRatingValueError, MusicExpectedError);

pub fn init(py: Python<'_>) -> PyResult<()> {
    for class in [
        py.get_type::<InvalidCoverArtFileError>(),
        py.get_type::<ReleaseDoesNotExistError>(),
        py.get_type::<ReleaseEditFailedError>(),
        py.get_type::<InvalidReleaseEditResumeFileError>(),
        py.get_type::<UnknownArtistRoleError>(),
        py.get_type::<InvalidRatingValueError>(),
    ] {
        set_python_module(&class, "music")?;
    }
    Ok(())
}

fn releases_error(py: Python<'_>, e: ReleasesError) -> PyErr {
    match e {
        ReleasesError::InvalidCoverArtFile(message) => InvalidCoverArtFileError::new_err(message),
        ReleasesError::ReleaseDoesNotExist(message) => ReleaseDoesNotExistError::new_err(message),
        ReleasesError::ReleaseEditFailed(message) => ReleaseEditFailedError::new_err(message),
        ReleasesError::InvalidReleaseEditResumeFile(message) => InvalidReleaseEditResumeFileError::new_err(message),
        ReleasesError::UnknownArtistRole(message) => UnknownArtistRoleError::new_err(message),
        ReleasesError::InvalidRatingValue(message) => InvalidRatingValueError::new_err(message),
        ReleasesError::Rules(e) => rules_error(py, e),
        ReleasesError::Cache(e) => cache_error(py, e),
        ReleasesError::Music(message) => music_error(py, message),
    }
}

/// Run a function of the releases without holding the interpreter. The cache update runs on
/// multiple threads, all of which log through the interpreter.
fn run<T: Send>(
    c: &Bound<'_, PyAny>,
    f: impl FnOnce(&music::config::Config) -> Result<T, ReleasesError> + Send,
) -> PyResult<T> {
    let py = c.py();
    let c = config_from_py(c)?;
    py.detach(|| f(&c)).map_err(|e| releases_error(py, e))
}

#[pyfunction]
pub fn delete_release(c: &Bound<'_, PyAny>, release_id: &str) -> PyResult<()> {
    run(c, |c| releases::delete_release(c, release_id))
}

#[pyfunction]
pub fn set_release_new(c: &Bound<'_, PyAny>, release_id: &str, new: bool) -> PyResult<()> {
    run(c, |c| releases::set_release_new(c, release_id, new))
}

#[pyfunction]
pub fn set_release_favorite(c: &Bound<'_, PyAny>, release_id: &str, favorite: bool) -> PyResult<()> {
    run(c, |c| releases::set_release_favorite(c, release_id, favorite))
}

/// Set the rating of a release, an integer from 1 to 10. Pass None to clear the rating.
#[pyfunction]
pub fn set_release_rating(c: &Bound<'_, PyAny>, release_id: &str, rating: Option<i64>) -> PyResult<()> {
    run(c, |c| releases::set_release_rating(c, release_id, rating))
}

/// This function removes all potential cover arts in the release source directory and copies the
/// file located at the passed in path to `cover.{ext}` in the release source directory.
#[pyfunction]
pub fn set_release_cover_art(c: &Bound<'_, PyAny>, release_id: &str, new_cover_art_path: PathBuf) -> PyResult<()> {
    run(c, |c| {
        releases::set_release_cover_art(c, release_id, &new_cover_art_path)
    })
}

/// This function deletes all potential cover arts in the release source directory.
#[pyfunction]
pub fn delete_release_cover_art(c: &Bound<'_, PyAny>, release_id: &str) -> PyResult<()> {
    run(c, |c| releases::delete_release_cover_art(c, release_id))
}

/// Serialize a release's metadata to an editable TOML string. If `resume_file` is given, its
/// contents are validated and returned instead.
#[pyfunction]
#[pyo3(signature = (c, release_id, *, resume_file=None))]
pub fn serialize_release_metadata(
    c: &Bound<'_, PyAny>,
    release_id: &str,
    resume_file: Option<PathBuf>,
) -> PyResult<String> {
    run(c, |c| {
        releases::serialize_release_metadata(c, release_id, resume_file.as_deref())
    })
}

/// Apply an edited metadata TOML string (see `serialize_release_metadata`) to a release.
#[pyfunction]
#[pyo3(signature = (c, release_id, toml, *, resume_file=None, original_toml=None))]
pub fn upsert_release_metadata(
    c: &Bound<'_, PyAny>,
    release_id: &str,
    toml: &str,
    resume_file: Option<PathBuf>,
    original_toml: Option<&str>,
) -> PyResult<()> {
    run(c, |c| {
        releases::upsert_release_metadata(c, release_id, toml, resume_file.as_deref(), original_toml)
    })
}

#[pyfunction]
#[pyo3(signature = (c, matcher, *, include_loose_tracks=true))]
pub fn find_releases_matching_rule<'py>(
    c: &Bound<'py, PyAny>,
    matcher: &Bound<'py, PyAny>,
    include_loose_tracks: bool,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let matcher = matcher_expression_from_py(matcher)?;
    let found = run(c, |c| {
        Ok(releases::find_releases_matching_rule(
            c,
            &matcher,
            include_loose_tracks,
        )?)
    })?;
    releases_to_py(c.py(), &found)
}

/// Find the releases with at least one track that matches the matcher.
#[pyfunction]
pub fn find_releases_with_matching_track<'py>(
    c: &Bound<'py, PyAny>,
    matcher: &Bound<'py, PyAny>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let matcher = matcher_expression_from_py(matcher)?;
    let found = run(c, |c| Ok(releases::find_releases_with_matching_track(c, &matcher)?))?;
    releases_to_py(c.py(), &found)
}

/// List the artists, genres, descriptors, or labels that at least one of the releases belongs to.
#[pyfunction]
pub fn list_tag_entities_of_releases(
    c: &Bound<'_, PyAny>,
    entity: &str,
    releases: &Bound<'_, PyAny>,
) -> PyResult<HashSet<String>> {
    let entity = match entity {
        "artist" => TagEntity::Artist,
        "genre" => TagEntity::Genre,
        "descriptor" => TagEntity::Descriptor,
        "label" => TagEntity::Label,
        _ => return Err(PyValueError::new_err(format!("Unknown tag entity {entity}"))),
    };
    let releases = releases
        .try_iter()?
        .map(|release| release_from_py(&release?))
        .collect::<PyResult<Vec<_>>>()?;
    Ok(releases::list_tag_entities_of_releases(
        &config_from_py(c)?,
        entity,
        &releases,
    ))
}

/// Run rule engine actions on a release.
#[pyfunction]
#[pyo3(signature = (c, release_id, actions, *, dry_run=false, confirm_yes=false, preview=None, confirm=None))]
pub fn run_actions_on_release<'py>(
    c: &Bound<'py, PyAny>,
    release_id: &str,
    actions: &Bound<'py, PyAny>,
    dry_run: bool,
    confirm_yes: bool,
    preview: Option<Bound<'py, PyAny>>,
    confirm: Option<Bound<'py, PyAny>>,
) -> PyResult<()> {
    let config = config_from_py(c)?;
    let actions = actions_from_py(actions)?;
    Execution::new(c, dry_run, confirm_yes, preview, confirm)
        .run(&config, |c, options| {
            releases::run_actions_on_release(c, release_id, &actions, options)
        })
        .map_err(|e| releases_error(c.py(), e))
}

/// Rewrite the tags of the tracks in the given releases in Music's canonical tag format, move the
/// cover arts embedded in the tracks into external cover art files, and rename the release
/// directories and track files in the source directory to match the source path templates.
///
/// Leave `release_ids` as None to reflush all releases. Leave `rename` and `extract_covers` as None
/// to follow the `rename_source_files` and `extract_embedded_cover_arts` configuration options.
#[pyfunction]
#[pyo3(signature = (c, *, release_ids=None, rename=None, extract_covers=None))]
pub fn reflush_releases(
    c: &Bound<'_, PyAny>,
    release_ids: Option<Vec<String>>,
    rename: Option<bool>,
    extract_covers: Option<bool>,
) -> PyResult<()> {
    run(c, |c| {
        releases::reflush_releases(c, release_ids.as_deref(), rename, extract_covers)
    })
}

/// Takes a track and copies it into a brand new "single" release with only that track.
#[pyfunction]
#[pyo3(signature = (c, track_path, *, releasetype="single", update_references=false))]
pub fn create_single_release(
    c: &Bound<'_, PyAny>,
    track_path: PathBuf,
    releasetype: &str,
    update_references: bool,
) -> PyResult<()> {
    let releasetype = match releasetype {
        "single" => SingleReleaseType::Single,
        "loosetrack" => SingleReleaseType::LooseTrack,
        _ => return Err(PyValueError::new_err(format!("Unknown release type {releasetype}"))),
    };
    run(c, |c| {
        releases::create_single_release(c, &track_path, releasetype, update_references)
    })
}
