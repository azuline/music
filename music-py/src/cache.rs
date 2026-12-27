//! Bindings for `music_core::cache`.
//!
//! The cache is not ported yet. Its dataclasses are converted to and from the types of `music_core`
//! wherever a ported function takes or returns them.

use std::sync::Arc;

use music_core::cache::{Release, Track};
use pyo3::prelude::*;
use pyo3::types::PyDict;

use crate::audiotags::{MusicDate, optional_date_or_range_from_py, optional_date_or_range_to_py};
use crate::common::{artist_mapping_from_py, artist_mapping_to_py};

fn optional_date_from_py(date: &Bound<'_, PyAny>) -> PyResult<Option<music_core::audiotags::MusicDate>> {
    Ok(if date.is_none() {
        None
    } else {
        Some(date.cast::<MusicDate>()?.get().0)
    })
}

pub fn release_from_py(release: &Bound<'_, PyAny>) -> PyResult<Release> {
    Ok(Release {
        id: release.getattr("id")?.extract()?,
        source_path: release.getattr("source_path")?.extract()?,
        cover_image_path: release.getattr("cover_image_path")?.extract()?,
        added_at: release.getattr("added_at")?.extract()?,
        datafile_mtime: release.getattr("datafile_mtime")?.extract()?,
        releasetitle: release.getattr("releasetitle")?.extract()?,
        releasetype: release.getattr("releasetype")?.extract()?,
        releasedate: optional_date_from_py(&release.getattr("releasedate")?)?,
        originaldate: optional_date_from_py(&release.getattr("originaldate")?)?,
        compositiondate: optional_date_or_range_from_py(&release.getattr("compositiondate")?)?,
        edition: release.getattr("edition")?.extract()?,
        catalognumber: release.getattr("catalognumber")?.extract()?,
        media: release.getattr("media")?.extract()?,
        new: release.getattr("new")?.extract()?,
        favorite: release.getattr("favorite")?.extract()?,
        rating: release.getattr("rating")?.extract()?,
        disctotal: release.getattr("disctotal")?.extract()?,
        genres: release.getattr("genres")?.extract()?,
        parent_genres: release.getattr("parent_genres")?.extract()?,
        secondary_genres: release.getattr("secondary_genres")?.extract()?,
        parent_secondary_genres: release.getattr("parent_secondary_genres")?.extract()?,
        descriptors: release.getattr("descriptors")?.extract()?,
        labels: release.getattr("labels")?.extract()?,
        releaseartists: artist_mapping_from_py(&release.getattr("releaseartists")?)?,
        metahash: release.getattr("metahash")?.extract()?,
    })
}

pub fn track_from_py(track: &Bound<'_, PyAny>) -> PyResult<Track> {
    Ok(Track {
        id: track.getattr("id")?.extract()?,
        source_path: track.getattr("source_path")?.extract()?,
        source_mtime: track.getattr("source_mtime")?.extract()?,
        tracktitle: track.getattr("tracktitle")?.extract()?,
        tracknumber: track.getattr("tracknumber")?.extract()?,
        tracktotal: track.getattr("tracktotal")?.extract()?,
        discnumber: track.getattr("discnumber")?.extract()?,
        duration_seconds: track.getattr("duration_seconds")?.extract()?,
        trackartists: artist_mapping_from_py(&track.getattr("trackartists")?)?,
        metahash: track.getattr("metahash")?.extract()?,
        release: Arc::new(release_from_py(&track.getattr("release")?)?),
    })
}

pub fn release_to_py<'py>(py: Python<'py>, release: &Release) -> PyResult<Bound<'py, PyAny>> {
    let optional_date = |date: Option<music_core::audiotags::MusicDate>| date.map(MusicDate);
    let kwargs = PyDict::new(py);
    kwargs.set_item("id", &release.id)?;
    kwargs.set_item("source_path", &release.source_path)?;
    kwargs.set_item("cover_image_path", &release.cover_image_path)?;
    kwargs.set_item("added_at", &release.added_at)?;
    kwargs.set_item("datafile_mtime", &release.datafile_mtime)?;
    kwargs.set_item("releasetitle", &release.releasetitle)?;
    kwargs.set_item("releasetype", &release.releasetype)?;
    kwargs.set_item("releasedate", optional_date(release.releasedate))?;
    kwargs.set_item("originaldate", optional_date(release.originaldate))?;
    kwargs.set_item(
        "compositiondate",
        optional_date_or_range_to_py(py, release.compositiondate)?,
    )?;
    kwargs.set_item("edition", &release.edition)?;
    kwargs.set_item("catalognumber", &release.catalognumber)?;
    kwargs.set_item("media", &release.media)?;
    kwargs.set_item("new", release.new)?;
    kwargs.set_item("favorite", release.favorite)?;
    kwargs.set_item("rating", release.rating)?;
    kwargs.set_item("disctotal", release.disctotal)?;
    kwargs.set_item("genres", &release.genres)?;
    kwargs.set_item("parent_genres", &release.parent_genres)?;
    kwargs.set_item("secondary_genres", &release.secondary_genres)?;
    kwargs.set_item("parent_secondary_genres", &release.parent_secondary_genres)?;
    kwargs.set_item("descriptors", &release.descriptors)?;
    kwargs.set_item("labels", &release.labels)?;
    kwargs.set_item("releaseartists", artist_mapping_to_py(py, &release.releaseartists)?)?;
    kwargs.set_item("metahash", &release.metahash)?;
    py.import("music.cache")?.getattr("Release")?.call((), Some(&kwargs))
}

/// `release` is the Python object of the track's release.
pub fn track_to_py<'py>(py: Python<'py>, track: &Track, release: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let kwargs = PyDict::new(py);
    kwargs.set_item("id", &track.id)?;
    kwargs.set_item("source_path", &track.source_path)?;
    kwargs.set_item("source_mtime", &track.source_mtime)?;
    kwargs.set_item("tracktitle", &track.tracktitle)?;
    kwargs.set_item("tracknumber", &track.tracknumber)?;
    kwargs.set_item("tracktotal", track.tracktotal)?;
    kwargs.set_item("discnumber", &track.discnumber)?;
    kwargs.set_item("duration_seconds", track.duration_seconds)?;
    kwargs.set_item("trackartists", artist_mapping_to_py(py, &track.trackartists)?)?;
    kwargs.set_item("metahash", &track.metahash)?;
    kwargs.set_item("release", release)?;
    py.import("music.cache")?.getattr("Track")?.call((), Some(&kwargs))
}
