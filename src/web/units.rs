//! The units: the pieces of the library that the browser keeps a copy of. See the `web` module for
//! how they are synced.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

use log::debug;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::cache::{
    Playlist, Release, Track, get_collage_releases, get_playlist, get_playlist_tracks, list_collages, list_playlists,
    list_releases, list_tracks,
};
use crate::common::{Artist, ArtistMapping};
use crate::config::{Config, Fraction, VirtualViewEntity, WebTableConfig, WebUiConfig, WebViewConfig};
use crate::releases::{find_releases_with_matching_track, without_loose_tracks};
use crate::rules::RulesError;
use crate::tracks::find_tracks_matching_rule;

/// The version of the units' format. A browser discards the copy of the library that it stored
/// under another version. Bump it when the data of a unit changes shape.
pub const SCHEMA: u32 = 1;

/// How many changes are remembered for the writes that are in flight. A write answers with the
/// changes that happened while it ran.
const CHANGE_HISTORY: usize = 64;

/// How many events a browser can fall behind by before it has to compare against the manifest.
const EVENT_BACKLOG: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    Collage,
    Playlist,
    Release,
    Track,
    Ui,
    View,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UnitKey {
    pub kind: UnitKind,
    pub id: String,
}

/// A piece of the library that is synced as a whole.
#[derive(Debug, Serialize)]
pub struct Unit {
    #[serde(flatten)]
    pub key: UnitKey,
    /// A hash of `data`.
    pub hash: String,
    data: Value,
}

impl Unit {
    fn new(kind: UnitKind, id: &str, data: impl Serialize) -> Unit {
        let data = serde_json::to_value(data).expect("the data of a unit serializes");
        Unit {
            key: UnitKey {
                kind,
                id: id.to_owned(),
            },
            hash: short_hash(data.to_string().as_bytes()),
            data,
        }
    }
}

// The data of the units. The browser application declares the same shapes in `web/src/types.ts`.

#[derive(Serialize)]
struct ArtistData<'a> {
    name: &'a str,
    alias: bool,
}

/// The artists of each role that has any.
type ArtistsData<'a> = BTreeMap<&'static str, Vec<ArtistData<'a>>>;

fn artist_data(artist: &Artist) -> ArtistData<'_> {
    ArtistData {
        name: &artist.name,
        alias: artist.alias,
    }
}

fn artists_data(artists: &ArtistMapping) -> ArtistsData<'_> {
    artists
        .items()
        .into_iter()
        .filter(|(_, artists)| !artists.is_empty())
        .map(|(role, artists)| (role, artists.iter().map(artist_data).collect()))
        .collect()
}

#[derive(Serialize)]
struct ReleaseData<'a> {
    id: &'a str,
    title: &'a str,
    r#type: &'a str,
    releasedate: Option<String>,
    originaldate: Option<String>,
    compositiondate: Option<String>,
    recordingdate: Option<String>,
    edition: Option<&'a str>,
    catalognumber: Option<&'a str>,
    media: Option<&'a str>,
    new: bool,
    favorite: bool,
    rating: Option<i64>,
    disctotal: i64,
    genres: &'a [String],
    parent_genres: &'a [String],
    secondary_genres: &'a [String],
    parent_secondary_genres: &'a [String],
    descriptors: &'a [String],
    labels: &'a [String],
    artists: ArtistsData<'a>,
    added_at: &'a str,
    /// The version of the cover art, for the URL that it is fetched from.
    cover: Option<String>,
}

fn release_unit(r: &Release, cover: Option<String>) -> Unit {
    let data = ReleaseData {
        id: &r.id,
        title: &r.releasetitle,
        r#type: &r.releasetype,
        releasedate: r.releasedate.as_ref().map(ToString::to_string),
        originaldate: r.originaldate.as_ref().map(ToString::to_string),
        compositiondate: r.compositiondate.as_ref().map(ToString::to_string),
        recordingdate: r.recordingdate.as_ref().map(ToString::to_string),
        edition: r.edition.as_deref(),
        catalognumber: r.catalognumber.as_deref(),
        media: r.media.as_deref(),
        new: r.new,
        favorite: r.favorite,
        rating: r.rating,
        disctotal: r.disctotal,
        genres: &r.genres,
        parent_genres: &r.parent_genres,
        secondary_genres: &r.secondary_genres,
        parent_secondary_genres: &r.parent_secondary_genres,
        descriptors: &r.descriptors,
        labels: &r.labels,
        artists: artists_data(&r.releaseartists),
        added_at: &r.added_at,
        cover,
    };
    Unit::new(UnitKind::Release, &r.id, data)
}

#[derive(Serialize)]
struct TrackData<'a> {
    id: &'a str,
    release: &'a str,
    title: &'a str,
    tracknumber: &'a str,
    tracktotal: i64,
    discnumber: &'a str,
    /// In seconds.
    duration: i64,
    artists: ArtistsData<'a>,
}

fn track_unit(t: &Track) -> Unit {
    let data = TrackData {
        id: &t.id,
        release: &t.release.id,
        title: &t.tracktitle,
        tracknumber: &t.tracknumber,
        tracktotal: t.tracktotal,
        discnumber: &t.discnumber,
        duration: t.duration_seconds,
        artists: artists_data(&t.trackartists),
    };
    Unit::new(UnitKind::Track, &t.id, data)
}

#[derive(Serialize)]
struct CollageData<'a> {
    name: &'a str,
    releases: Vec<&'a str>,
}

fn collage_unit(name: &str, releases: &[Release]) -> Unit {
    let releases = releases.iter().map(|r| r.id.as_str()).collect();
    Unit::new(UnitKind::Collage, name, CollageData { name, releases })
}

#[derive(Serialize)]
struct PlaylistData<'a> {
    name: &'a str,
    tracks: Vec<&'a str>,
    /// The version of the cover art, for the URL that it is fetched from.
    cover: Option<String>,
}

fn playlist_unit(playlist: &Playlist, tracks: &[Track], cover: Option<String>) -> Unit {
    let data = PlaylistData {
        name: &playlist.name,
        tracks: tracks.iter().map(|t| t.id.as_str()).collect(),
        cover,
    };
    Unit::new(UnitKind::Playlist, &playlist.name, data)
}

/// A view with a matcher lists the IDs of what it shows. A view without one shows everything of its
/// entity, which the browser already has.
#[derive(Serialize)]
struct ViewData<'a> {
    name: &'a str,
    entity: &'static str,
    position: usize,
    releases: Option<Vec<String>>,
    tracks: Option<Vec<String>>,
}

fn view_unit(c: &Config, position: usize, view: &WebViewConfig) -> Result<Unit, RulesError> {
    let mut data = ViewData {
        name: &view.name,
        entity: view.entity.as_str(),
        position,
        releases: None,
        tracks: None,
    };
    if let Some(matcher) = &view.matcher {
        if view.entity == VirtualViewEntity::Track {
            let tracks = find_tracks_matching_rule(c, matcher, None)?;
            data.tracks = Some(tracks.into_iter().map(|t| t.id).collect());
        } else {
            let releases = find_releases_with_matching_track(c, matcher)?;
            let releases = without_loose_tracks(c, Some(matcher), releases)?;
            data.releases = Some(releases.into_iter().map(|r| r.id).collect());
        }
    }
    Ok(Unit::new(UnitKind::View, &view.name, data))
}

#[derive(Serialize)]
struct UiData<'a> {
    sidebar_width: Option<i64>,
    detail_width: Option<i64>,
    detail_split: Option<f64>,
    tables: BTreeMap<&'a str, TableData<'a>>,
}

#[derive(Serialize)]
struct TableData<'a> {
    columns: Option<&'a [String]>,
    auto_columns: Option<&'a [String]>,
    widths: BTreeMap<&'a str, i64>,
    sort: Option<&'a [String]>,
}

fn table_data(table: &WebTableConfig) -> TableData<'_> {
    TableData {
        columns: table.columns.as_deref(),
        auto_columns: table.auto_columns.as_deref(),
        widths: table
            .widths
            .iter()
            .map(|(column, width)| (column.as_str(), *width))
            .collect(),
        sort: table.sort.as_deref(),
    }
}

fn ui_unit(ui: &WebUiConfig) -> Unit {
    let data = UiData {
        sidebar_width: ui.sidebar_width,
        detail_width: ui.detail_width,
        detail_split: ui.detail_split.map(Fraction::get),
        tables: ui
            .tables
            .iter()
            .map(|(kind, table)| (kind.as_str(), table_data(table)))
            .collect(),
    };
    Unit::new(UnitKind::Ui, "ui", data)
}

pub type Units = BTreeMap<UnitKey, Arc<Unit>>;

/// The cover art files of the units, each with the version that its unit has, or None if there was
/// no file.
///
/// The cache has the path of a cover art and nothing of its contents, so a cover art that is
/// replaced by another file of the same name does not change the cache. The server finds those by
/// looking at the files themselves.
pub type CoverVersions = Vec<(PathBuf, Option<String>)>;

/// Whether a cover art file changed since its unit was loaded.
pub fn covers_changed(covers: &CoverVersions) -> bool {
    covers.iter().any(|(path, version)| file_version(path) != *version)
}

/// Read every unit from the cache, and the version of every cover art from its file.
pub fn load_units(c: &Config) -> Result<(Units, CoverVersions), RulesError> {
    let mut covers = vec![];
    let mut cover_version = |path: Option<&Path>| {
        let version = file_version(path?);
        covers.push((path?.to_owned(), version.clone()));
        version
    };
    let mut units = vec![];
    for release in list_releases(c, None, true)? {
        let cover = cover_version(release.cover_image_path.as_deref());
        units.push(release_unit(&release, cover));
    }
    units.extend(list_tracks(c, None)?.iter().map(track_unit));
    for name in list_collages(c)? {
        units.push(collage_unit(&name, &get_collage_releases(c, &name)?));
    }
    for name in list_playlists(c)? {
        // The playlist may have been deleted since it was listed.
        if let Some(playlist) = get_playlist(c, &name)? {
            let cover = cover_version(playlist.cover_path.as_deref());
            units.push(playlist_unit(&playlist, &get_playlist_tracks(c, &name)?, cover));
        }
    }
    for (position, view) in c.web.views.iter().enumerate() {
        units.push(view_unit(c, position, view)?);
    }
    units.push(ui_unit(&c.web.ui));
    let units = units
        .into_iter()
        .map(|unit| (unit.key.clone(), Arc::new(unit)))
        .collect();
    Ok((units, covers))
}

/// The units as of one load of the cache.
#[derive(Default)]
pub struct Library {
    /// Counts the loads that found a change.
    pub generation: u64,
    pub units: Units,
}

/// The units that changed, or None for the ones that were deleted.
type Changed = BTreeMap<UnitKey, Option<Arc<Unit>>>;

/// The units that changed after a generation of the library.
#[derive(Serialize)]
pub struct Changes {
    /// The generation that the changes lead to.
    generation: u64,
    units: Vec<Arc<Unit>>,
    deleted: Vec<UnitKey>,
}

/// Tells a browser that a unit changed. It then fetches the unit, unless it has that hash already.
#[derive(Debug, Clone, Serialize)]
pub struct UnitEvent {
    #[serde(flatten)]
    key: UnitKey,
    #[serde(flatten)]
    change: UnitChange,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum UnitChange {
    Changed { hash: String },
    Deleted { deleted: bool },
}

#[derive(Default)]
struct StoreState {
    library: Arc<Library>,
    /// What each of the latest generations changed.
    history: VecDeque<(u64, Changed)>,
}

/// The current units, and what changed in them lately.
pub struct UnitStore {
    state: RwLock<StoreState>,
    events: broadcast::Sender<UnitEvent>,
}

impl UnitStore {
    /// A store without units.
    pub fn new() -> UnitStore {
        UnitStore {
            state: RwLock::default(),
            events: broadcast::channel(EVENT_BACKLOG).0,
        }
    }

    fn state(&self) -> RwLockReadGuard<'_, StoreState> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn library(&self) -> Arc<Library> {
        self.state().library.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<UnitEvent> {
        self.events.subscribe()
    }

    /// Replace the units, and tell the browsers which ones changed. Does nothing if none did.
    pub fn replace(&self, units: Units) {
        let mut state = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let current = &state.library;
        let mut changed: Changed = units
            .iter()
            .filter(|(key, unit)| current.units.get(*key).is_none_or(|old| old.hash != unit.hash))
            .map(|(key, unit)| (key.clone(), Some(unit.clone())))
            .collect();
        let deleted = current.units.keys().filter(|key| !units.contains_key(*key));
        changed.extend(deleted.map(|key| (key.clone(), None)));
        if changed.is_empty() {
            return;
        }
        let generation = current.generation + 1;
        debug!(
            "The library changed: generation {generation} has {} changed or deleted units",
            changed.len()
        );
        state.library = Arc::new(Library { generation, units });
        for (key, unit) in &changed {
            let change = match unit {
                Some(unit) => UnitChange::Changed {
                    hash: unit.hash.clone(),
                },
                None => UnitChange::Deleted { deleted: true },
            };
            // This fails when no browser is listening.
            let _ = self.events.send(UnitEvent {
                key: key.clone(),
                change,
            });
        }
        if state.history.len() == CHANGE_HISTORY {
            state.history.pop_front();
        }
        state.history.push_back((generation, changed));
    }

    /// The changes after a generation, as a write answers with them. The browser applies them to
    /// the copy of the library that its pending writes are replayed over.
    pub fn changes_since(&self, generation: u64) -> Changes {
        let state = self.state();
        let mut latest: BTreeMap<&UnitKey, Option<&Arc<Unit>>> = BTreeMap::new();
        for (_, changed) in state.history.iter().filter(|(g, _)| *g > generation) {
            latest.extend(changed.iter().map(|(key, unit)| (key, unit.as_ref())));
        }
        let mut changes = Changes {
            generation: state.library.generation,
            units: vec![],
            deleted: vec![],
        };
        for (key, unit) in latest {
            match unit {
                Some(unit) => changes.units.push(unit.clone()),
                None => changes.deleted.push(key.clone()),
            }
        }
        changes
    }
}

pub fn short_hash(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A value that changes when the file at a path does, or None if there is no file. It stands in
/// for a hash of the file's contents, which would cost a read of every cover art on every load.
pub fn file_version(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    let version = format!(
        "{}:{}:{}:{}",
        path.display(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.len()
    );
    Some(short_hash(version.as_bytes()))
}
