//! Bindings for `music::cache`.
//!
//! The dataclasses of `music.cache` stay Python dataclasses, as the rest of the Python library
//! constructs them and modifies their fields in place. They are converted to and from the types of
//! the `music` crate wherever a ported function takes or returns them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use indexmap::IndexMap;
use music::cache::{self, CacheError, CaseVariantEntity, Release, ReleaseFilter, Track, TrackFilter};
use music::config::{Config, VirtualFSConfig, WebConfig, WebUiConfig};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use crate::audiotags::{MusicDate, audio_tags_error, optional_date_or_range_from_py, optional_date_or_range_to_py};
use crate::common::{artist_mapping_from_py, artist_mapping_to_py};
use crate::rule_parser::rule_from_py;
use crate::templates::path_template_config_from_py;

pub fn cache_error(py: Python<'_>, e: CacheError) -> PyErr {
    match e {
        // What Python's sqlite3 module raises.
        CacheError::Sqlite(e) => match py
            .import("sqlite3")
            .and_then(|sqlite3| sqlite3.getattr("OperationalError"))
        {
            Ok(class) => PyErr::from_type(class.cast_into().expect("an exception class is a type"), e.to_string()),
            Err(e) => e,
        },
        CacheError::Io(e) => e.into(),
        CacheError::AudioTags(e) => audio_tags_error(e),
        CacheError::Decode(m) => PyValueError::new_err(m),
    }
}

/// Run a function of the cache without holding the interpreter. The cache update runs on multiple
/// threads, all of which log through the interpreter.
fn run<T: Send>(c: &Bound<'_, PyAny>, f: impl FnOnce(&Config) -> Result<T, CacheError> + Send) -> PyResult<T> {
    let py = c.py();
    let c = config_from_py(c)?;
    py.detach(|| f(&c)).map_err(|e| cache_error(py, e))
}

fn aliases_from_py(aliases: &Bound<'_, PyAny>) -> PyResult<IndexMap<String, Vec<String>>> {
    let mut map = IndexMap::new();
    for (name, names) in aliases.cast::<PyDict>()?.iter() {
        map.insert(name.extract()?, names.extract()?);
    }
    Ok(map)
}

/// Convert a configuration, except for the stored metadata rules and the virtual filesystem
/// configuration, which are left empty. The library does not read the latter, and the former are
/// only read when they are executed (see `config_with_rules_from_py`): they are costly to convert,
/// and this function is called on every read of the cache.
pub fn config_from_py(c: &Bound<'_, PyAny>) -> PyResult<Config> {
    Ok(Config {
        music_source_dir: c.getattr("music_source_dir")?.extract()?,
        cache_dir: c.getattr("cache_dir")?.extract()?,
        max_proc: c.getattr("max_proc")?.extract()?,
        ignore_release_directories: c.getattr("ignore_release_directories")?.extract()?,
        rename_source_files: c.getattr("rename_source_files")?.extract()?,
        extract_embedded_cover_arts: c.getattr("extract_embedded_cover_arts")?.extract()?,
        max_filename_bytes: c.getattr("max_filename_bytes")?.extract()?,
        cover_art_stems: c.getattr("cover_art_stems")?.extract()?,
        valid_art_exts: c.getattr("valid_art_exts")?.extract()?,
        write_parent_genres: c.getattr("write_parent_genres")?.extract()?,
        artist_aliases_map: aliases_from_py(&c.getattr("artist_aliases_map")?)?,
        artist_aliases_parents_map: aliases_from_py(&c.getattr("artist_aliases_parents_map")?)?,
        label_aliases_map: aliases_from_py(&c.getattr("label_aliases_map")?)?,
        label_aliases_parents_map: aliases_from_py(&c.getattr("label_aliases_parents_map")?)?,
        path_templates: path_template_config_from_py(&c.getattr("path_templates")?)?,
        stored_metadata_rules: vec![],
        vfs: VirtualFSConfig {
            mount_dir: PathBuf::new(),
            views: vec![],
            artists_whitelist: None,
            genres_whitelist: None,
            descriptors_whitelist: None,
            labels_whitelist: None,
            artists_blacklist: None,
            genres_blacklist: None,
            descriptors_blacklist: None,
            labels_blacklist: None,
            artists_pinned: vec![],
            genres_pinned: vec![],
            descriptors_pinned: vec![],
            labels_pinned: vec![],
            pinned_prefix: String::new(),
            hide_genres_with_only_new_releases: false,
            hide_descriptors_with_only_new_releases: false,
            hide_labels_with_only_new_releases: false,
        },
        // The web app is not part of the Python package.
        web: WebConfig {
            host: String::new(),
            port: 0,
            allowed_hosts: vec![],
            views: vec![],
            ui: WebUiConfig::default(),
        },
    })
}

/// Convert a configuration, including the stored metadata rules.
pub fn config_with_rules_from_py(c: &Bound<'_, PyAny>) -> PyResult<Config> {
    let mut config = config_from_py(c)?;
    config.stored_metadata_rules = c
        .getattr("stored_metadata_rules")?
        .try_iter()?
        .map(|rule| rule_from_py(&rule?))
        .collect::<PyResult<_>>()?;
    Ok(config)
}

fn optional_date_from_py(date: &Bound<'_, PyAny>) -> PyResult<Option<music::audiotags::MusicDate>> {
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
        recordingdate: optional_date_or_range_from_py(&release.getattr("recordingdate")?)?,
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
    kwargs.set_item(
        "recordingdate",
        optional_date_or_range_to_py(py, release.recordingdate)?,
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
    py.import("music._types")?.getattr("Release")?.call((), Some(&kwargs))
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
    py.import("music._types")?.getattr("Track")?.call((), Some(&kwargs))
}

fn optional_date(date: Option<music::audiotags::MusicDate>) -> Option<MusicDate> {
    date.map(MusicDate)
}

fn collage_to_py<'py>(py: Python<'py>, collage: &cache::Collage) -> PyResult<Bound<'py, PyAny>> {
    py.import("music._types")?
        .getattr("Collage")?
        .call1((&collage.name, &collage.source_mtime))
}

fn playlist_to_py<'py>(py: Python<'py>, playlist: &cache::Playlist) -> PyResult<Bound<'py, PyAny>> {
    py.import("music._types")?.getattr("Playlist")?.call1((
        &playlist.name,
        &playlist.source_mtime,
        &playlist.cover_path,
    ))
}

pub fn releases_to_py<'py>(py: Python<'py>, releases: &[Release]) -> PyResult<Vec<Bound<'py, PyAny>>> {
    releases.iter().map(|release| release_to_py(py, release)).collect()
}

/// Convert tracks. The tracks of one release share its Python object, as they share it in Rust.
pub fn tracks_to_py<'py>(py: Python<'py>, tracks: &[Track]) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let mut releases: HashMap<*const Release, Bound<'py, PyAny>> = HashMap::new();
    tracks
        .iter()
        .map(|track| {
            let key = Arc::as_ptr(&track.release);
            let release = match releases.get(&key) {
                Some(release) => release.clone(),
                None => {
                    let release = release_to_py(py, &track.release)?;
                    releases.insert(key, release.clone());
                    release
                }
            };
            track_to_py(py, track, &release)
        })
        .collect()
}

/// "Migrate" the database. If the schema in the database does not match that on disk, then nuke the
/// database and recreate it from scratch. Otherwise, no op.
#[pyfunction]
pub fn maybe_invalidate_cache_database(c: &Bound<'_, PyAny>) -> PyResult<()> {
    run(c, cache::maybe_invalidate_cache_database)
}

/// The context manager that `write_lock` returns. The lock is taken on entry and released on exit.
#[pyclass(module = "music._rust")]
pub struct WriteLock {
    c: Config,
    held: Option<cache::WriteLock>,
}

#[pymethods]
impl WriteLock {
    fn __enter__(&mut self, py: Python<'_>) -> PyResult<()> {
        let held = py
            .detach(|| cache::write_lock(&self.c))
            .map_err(|e| cache_error(py, e))?;
        self.held = Some(held);
        Ok(())
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&mut self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> bool {
        let held = self.held.take();
        py.detach(|| drop(held));
        false
    }
}

/// Take the write lock of the library for the duration of a `with` block. A script takes it
/// around the writes that it makes to the source files itself. The functions of the library that
/// write take it themselves, and it is reentrant in the thread that holds it.
#[pyfunction]
pub fn write_lock(c: &Bound<'_, PyAny>) -> PyResult<WriteLock> {
    Ok(WriteLock {
        c: config_from_py(c)?,
        held: None,
    })
}

/// Return the datafile of a release directory. If the directory has multiple datafiles, the
/// alphanumerically first one is the release's datafile; the cache update ignores the others.
#[pyfunction]
pub fn find_release_datafile(release_dir: PathBuf) -> PyResult<Option<PathBuf>> {
    Ok(cache::find_release_datafile(&release_dir)?)
}

/// Update the read cache to match the data for all releases in the music source directory. Delete
/// any cached releases that are no longer present on disk.
#[pyfunction]
#[pyo3(signature = (c, force = false, force_multiprocessing = false))]
pub fn update_cache(c: &Bound<'_, PyAny>, force: bool, force_multiprocessing: bool) -> PyResult<()> {
    run(c, |c| cache::update_cache(c, force, force_multiprocessing))
}

#[pyfunction]
pub fn update_cache_evict_nonexistent_releases(c: &Bound<'_, PyAny>) -> PyResult<()> {
    run(c, cache::update_cache_evict_nonexistent_releases)
}

/// Update the read cache to match the data for any passed-in releases. Leave `release_dirs` as None
/// to update all releases.
#[pyfunction]
#[pyo3(signature = (c, release_dirs = None, force = false, force_multiprocessing = false))]
pub fn update_cache_for_releases(
    c: &Bound<'_, PyAny>,
    release_dirs: Option<Vec<PathBuf>>,
    force: bool,
    force_multiprocessing: bool,
) -> PyResult<()> {
    run(c, |c| {
        cache::update_cache_for_releases(c, release_dirs.as_deref(), force, force_multiprocessing)
    })
}

/// Update the read cache to match the data for all stored collages. Leave `collage_names` as None
/// to update all collages.
#[pyfunction]
#[pyo3(signature = (c, collage_names = None, force = false))]
pub fn update_cache_for_collages(
    c: &Bound<'_, PyAny>,
    collage_names: Option<Vec<String>>,
    force: bool,
) -> PyResult<()> {
    run(c, |c| {
        cache::update_cache_for_collages(c, collage_names.as_deref(), force)
    })
}

#[pyfunction]
pub fn update_cache_evict_nonexistent_collages(c: &Bound<'_, PyAny>) -> PyResult<()> {
    run(c, cache::update_cache_evict_nonexistent_collages)
}

/// Update the read cache to match the data for all stored playlists. Leave `playlist_names` as None
/// to update all playlists.
#[pyfunction]
#[pyo3(signature = (c, playlist_names = None, force = false))]
pub fn update_cache_for_playlists(
    c: &Bound<'_, PyAny>,
    playlist_names: Option<Vec<String>>,
    force: bool,
) -> PyResult<()> {
    run(c, |c| {
        cache::update_cache_for_playlists(c, playlist_names.as_deref(), force)
    })
}

#[pyfunction]
pub fn update_cache_evict_nonexistent_playlists(c: &Bound<'_, PyAny>) -> PyResult<()> {
    run(c, cache::update_cache_evict_nonexistent_playlists)
}

#[pyfunction]
#[pyo3(signature = (
    c,
    *,
    release_artist_filter = None,
    all_artist_filter = None,
    genre_filter = None,
    descriptor_filter = None,
    label_filter = None,
    release_type_filter = None,
    new = None,
    favorite = None,
    include_loose_tracks = true,
))]
#[allow(clippy::too_many_arguments)]
pub fn filter_releases<'py>(
    c: &Bound<'py, PyAny>,
    release_artist_filter: Option<String>,
    all_artist_filter: Option<String>,
    genre_filter: Option<String>,
    descriptor_filter: Option<String>,
    label_filter: Option<String>,
    release_type_filter: Option<String>,
    new: Option<bool>,
    favorite: Option<bool>,
    include_loose_tracks: bool,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let filter = ReleaseFilter {
        release_artist: release_artist_filter.as_deref(),
        all_artist: all_artist_filter.as_deref(),
        genre: genre_filter.as_deref(),
        descriptor: descriptor_filter.as_deref(),
        label: label_filter.as_deref(),
        release_type: release_type_filter.as_deref(),
        new,
        favorite,
        include_loose_tracks,
    };
    releases_to_py(c.py(), &run(c, |c| cache::filter_releases(c, &filter))?)
}

#[pyfunction]
#[pyo3(signature = (
    c,
    track_artist_filter = None,
    release_artist_filter = None,
    all_artist_filter = None,
    genre_filter = None,
    descriptor_filter = None,
    label_filter = None,
    new = None,
    favorite = None,
    track_ids = None,
))]
#[allow(clippy::too_many_arguments)]
pub fn filter_tracks<'py>(
    c: &Bound<'py, PyAny>,
    track_artist_filter: Option<String>,
    release_artist_filter: Option<String>,
    all_artist_filter: Option<String>,
    genre_filter: Option<String>,
    descriptor_filter: Option<String>,
    label_filter: Option<String>,
    new: Option<bool>,
    favorite: Option<bool>,
    track_ids: Option<Vec<String>>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let filter = TrackFilter {
        track_artist: track_artist_filter.as_deref(),
        release_artist: release_artist_filter.as_deref(),
        all_artist: all_artist_filter.as_deref(),
        genre: genre_filter.as_deref(),
        descriptor: descriptor_filter.as_deref(),
        label: label_filter.as_deref(),
        new,
        favorite,
        track_ids: track_ids.as_deref(),
    };
    tracks_to_py(c.py(), &run(c, |c| cache::filter_tracks(c, &filter))?)
}

/// Fetch data associated with given release IDs. Pass None to fetch all.
#[pyfunction]
#[pyo3(signature = (c, release_ids = None, *, include_loose_tracks = true))]
pub fn list_releases<'py>(
    c: &Bound<'py, PyAny>,
    release_ids: Option<Vec<String>>,
    include_loose_tracks: bool,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let releases = run(c, |c| {
        cache::list_releases(c, release_ids.as_deref(), include_loose_tracks)
    })?;
    releases_to_py(c.py(), &releases)
}

#[pyfunction]
pub fn get_release<'py>(c: &Bound<'py, PyAny>, release_id: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(c, |c| cache::get_release(c, release_id))?
        .map(|release| release_to_py(c.py(), &release))
        .transpose()
}

/// Get a human-readable identifier for a release suitable for logging.
#[pyfunction]
pub fn get_release_logtext(c: &Bound<'_, PyAny>, release_id: &str) -> PyResult<Option<String>> {
    run(c, |c| cache::get_release_logtext(c, release_id))
}

#[pyfunction]
pub fn make_release_logtext(
    title: &str,
    releasedate: Option<&MusicDate>,
    artists: &Bound<'_, PyAny>,
) -> PyResult<String> {
    Ok(cache::make_release_logtext(
        title,
        releasedate.map(|date| date.0),
        &artist_mapping_from_py(artists)?,
    ))
}

/// A release and its tracks, as Python `Release` and `Track` objects.
type ReleaseAndTracks<'py> = (Bound<'py, PyAny>, Vec<Bound<'py, PyAny>>);

/// The ID, source path, and disc total of a release, and the source path of each of its tracks.
type ReleaseOfTracks<'py> = (String, PathBuf, i64, Bound<'py, PyDict>);

/// Fetch data associated with given track IDs. Pass None to fetch all.
#[pyfunction]
#[pyo3(signature = (c, track_ids = None))]
pub fn list_tracks<'py>(c: &Bound<'py, PyAny>, track_ids: Option<Vec<String>>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    tracks_to_py(c.py(), &run(c, |c| cache::list_tracks(c, track_ids.as_deref()))?)
}

#[pyfunction]
pub fn get_track<'py>(c: &Bound<'py, PyAny>, uuid: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    let track = run(c, |c| cache::get_track(c, uuid))?;
    Ok(tracks_to_py(c.py(), track.as_slice())?.pop())
}

#[pyfunction]
pub fn get_tracks_of_release<'py>(
    c: &Bound<'py, PyAny>,
    release: &Bound<'py, PyAny>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let core_release = Arc::new(release_from_py(release)?);
    run(c, |c| cache::get_tracks_of_release(c, &core_release))?
        .iter()
        // The tracks refer to the release that was passed in.
        .map(|track| track_to_py(c.py(), track, release))
        .collect()
}

#[pyfunction]
pub fn get_tracks_of_releases<'py>(
    c: &Bound<'py, PyAny>,
    releases: Vec<Bound<'py, PyAny>>,
) -> PyResult<Vec<ReleaseAndTracks<'py>>> {
    let core_releases = releases
        .iter()
        .map(|release| release_from_py(release).map(Arc::new))
        .collect::<PyResult<Vec<_>>>()?;
    let tracks = run(c, |c| cache::get_tracks_of_releases(c, &core_releases))?;
    releases
        .into_iter()
        .zip(tracks)
        .map(|(release, (_, tracks))| {
            let tracks = tracks
                .iter()
                .map(|track| track_to_py(c.py(), track, &release))
                .collect::<PyResult<Vec<_>>>()?;
            Ok((release, tracks))
        })
        .collect()
}

/// Fetch the releases that the given tracks belong to, as tuples of (release ID, release source
/// path, disctotal, tracks). The tracks are all of the tracks of the release, as a map of track ID
/// to source path.
#[pyfunction]
pub fn list_releases_of_tracks<'py>(
    c: &Bound<'py, PyAny>,
    track_ids: Vec<String>,
) -> PyResult<Vec<ReleaseOfTracks<'py>>> {
    run(c, |c| cache::list_releases_of_tracks(c, &track_ids))?
        .into_iter()
        .map(|r| {
            let tracks = PyDict::new(c.py());
            for (track_id, path) in r.tracks {
                tracks.set_item(track_id, path)?;
            }
            Ok((r.release_id, r.source_path, r.disctotal, tracks))
        })
        .collect()
}

/// Fetch the tracks that a reflush has work to do on: the IDs of the tracks whose tags a flush
/// would change, and the IDs of the tracks that have an embedded image.
#[pyfunction]
pub fn list_reflushable_track_ids(c: &Bound<'_, PyAny>) -> PyResult<(HashSet<String>, HashSet<String>)> {
    run(c, cache::list_reflushable_track_ids)
}

#[pyfunction]
pub fn track_within_release(c: &Bound<'_, PyAny>, track_id: &str, release_id: &str) -> PyResult<bool> {
    run(c, |c| cache::track_within_release(c, track_id, release_id))
}

#[pyfunction]
pub fn track_within_playlist(c: &Bound<'_, PyAny>, track_id: &str, playlist_name: &str) -> PyResult<bool> {
    run(c, |c| cache::track_within_playlist(c, track_id, playlist_name))
}

#[pyfunction]
pub fn release_within_collage(c: &Bound<'_, PyAny>, release_id: &str, collage_name: &str) -> PyResult<bool> {
    run(c, |c| cache::release_within_collage(c, release_id, collage_name))
}

/// Get a human-readable identifier for a track suitable for logging.
#[pyfunction]
pub fn get_track_logtext(c: &Bound<'_, PyAny>, track_id: &str) -> PyResult<Option<String>> {
    run(c, |c| cache::get_track_logtext(c, track_id))
}

#[pyfunction]
pub fn make_track_logtext(
    title: &str,
    artists: &Bound<'_, PyAny>,
    releasedate: Option<&MusicDate>,
    suffix: &str,
) -> PyResult<String> {
    Ok(cache::make_track_logtext(
        title,
        &artist_mapping_from_py(artists)?,
        releasedate.map(|date| date.0),
        suffix,
    ))
}

#[pyfunction]
pub fn list_playlists(c: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    run(c, cache::list_playlists)
}

#[pyfunction]
pub fn get_playlist<'py>(c: &Bound<'py, PyAny>, playlist_name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(c, |c| cache::get_playlist(c, playlist_name))?
        .map(|playlist| playlist_to_py(c.py(), &playlist))
        .transpose()
}

#[pyfunction]
pub fn get_playlist_tracks<'py>(c: &Bound<'py, PyAny>, playlist_name: &str) -> PyResult<Vec<Bound<'py, PyAny>>> {
    tracks_to_py(c.py(), &run(c, |c| cache::get_playlist_tracks(c, playlist_name))?)
}

#[pyfunction]
pub fn list_collages(c: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    run(c, cache::list_collages)
}

#[pyfunction]
pub fn get_collage<'py>(c: &Bound<'py, PyAny>, collage_name: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(c, |c| cache::get_collage(c, collage_name))?
        .map(|collage| collage_to_py(c.py(), &collage))
        .transpose()
}

#[pyfunction]
pub fn get_collage_releases<'py>(c: &Bound<'py, PyAny>, collage_name: &str) -> PyResult<Vec<Bound<'py, PyAny>>> {
    releases_to_py(c.py(), &run(c, |c| cache::get_collage_releases(c, collage_name))?)
}

#[pyfunction]
#[pyo3(signature = (c, collage_names, *, release_ids = None))]
pub fn list_release_ids_in_collages(
    c: &Bound<'_, PyAny>,
    collage_names: Vec<String>,
    release_ids: Option<Vec<String>>,
) -> PyResult<HashSet<String>> {
    run(c, |c| {
        cache::list_release_ids_in_collages(c, &collage_names, release_ids.as_deref())
    })
}

#[pyfunction]
#[pyo3(signature = (c, playlist_names, *, track_ids = None))]
pub fn list_track_ids_in_playlists(
    c: &Bound<'_, PyAny>,
    playlist_names: Vec<String>,
    track_ids: Option<Vec<String>>,
) -> PyResult<HashSet<String>> {
    run(c, |c| {
        cache::list_track_ids_in_playlists(c, &playlist_names, track_ids.as_deref())
    })
}

#[pyfunction]
pub fn list_artists(c: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    run(c, cache::list_artists)
}

#[pyfunction]
pub fn artist_exists(c: &Bound<'_, PyAny>, artist: &str) -> PyResult<bool> {
    run(c, |c| cache::artist_exists(c, artist))
}

/// Construct the entries of a listing, which are dataclasses of a name and of whether it only has
/// new releases.
fn entries_to_py<'py>(
    py: Python<'py>,
    class: &str,
    entries: impl Iterator<Item = (String, bool)>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let class = py.import("music._types")?.getattr(class)?;
    entries.map(|entry| class.call1(entry)).collect()
}

#[pyfunction]
pub fn list_genres<'py>(c: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let genres = run(c, cache::list_genres)?;
    entries_to_py(
        c.py(),
        "GenreEntry",
        genres.into_iter().map(|e| (e.genre, e.only_new_releases)),
    )
}

#[pyfunction]
pub fn genre_exists(c: &Bound<'_, PyAny>, genre: &str) -> PyResult<bool> {
    run(c, |c| cache::genre_exists(c, genre))
}

#[pyfunction]
pub fn list_descriptors<'py>(c: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let descriptors = run(c, cache::list_descriptors)?;
    entries_to_py(
        c.py(),
        "DescriptorEntry",
        descriptors.into_iter().map(|e| (e.descriptor, e.only_new_releases)),
    )
}

#[pyfunction]
pub fn descriptor_exists(c: &Bound<'_, PyAny>, descriptor: &str) -> PyResult<bool> {
    run(c, |c| cache::descriptor_exists(c, descriptor))
}

#[pyfunction]
pub fn list_labels<'py>(c: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let labels = run(c, cache::list_labels)?;
    entries_to_py(
        c.py(),
        "LabelEntry",
        labels.into_iter().map(|e| (e.label, e.only_new_releases)),
    )
}

#[pyfunction]
pub fn label_exists(c: &Bound<'_, PyAny>, label: &str) -> PyResult<bool> {
    run(c, |c| cache::label_exists(c, label))
}

/// List the artists, genres, or labels whose name equals the passed in name when ignoring case.
#[pyfunction]
pub fn list_case_variants(c: &Bound<'_, PyAny>, entity: &str, name: &str) -> PyResult<Vec<String>> {
    let entity = match entity {
        "artist" => CaseVariantEntity::Artist,
        "genre" => CaseVariantEntity::Genre,
        "label" => CaseVariantEntity::Label,
        _ => return Err(pyo3::exceptions::PyKeyError::new_err(entity.to_owned())),
    };
    run(c, |c| cache::list_case_variants(c, entity, name))
}
