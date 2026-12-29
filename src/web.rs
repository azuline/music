//! The web app: an HTTP server that serves the library to browsers, and the browser bundle of
//! `web/` that it embeds.
//!
//! The server is a frontend like the virtual filesystem: it reads the cache, and it writes through
//! the functions of the library. It keeps no state of its own on disk.
//!
//! The browser holds a full copy of the library's metadata and keeps it in sync. To do that, the
//! server breaks the library into _units_: one per release, track, collage, playlist, and view,
//! plus one for the settings of the interface. A unit has a kind, an ID, and a hash of its
//! contents. The browser downloads every unit once (`/api/snapshot`). From then on it compares
//! the hashes that it has against the hashes of the server (`/api/manifest`), and fetches the units
//! that differ (`/api/units`). The server also pushes the hash of each unit that changes
//! (`/api/events`), but those events are only hints: a browser that misses them repairs itself
//! from the manifest.
//!
//! The server holds the current units in memory. It reloads them from the cache after each of its
//! own writes, and whenever another process commits to the cache: it polls SQLite's
//! `PRAGMA data_version`, which changes on every such commit. This is how the changes of the
//! command line, the virtual filesystem, and the watcher reach the browser.
//!
//! Cover arts and audio are not units. They are served by the ID of their release, playlist, or
//! track, and never by a path. Thumbnails of the cover arts are made on first request and kept in
//! the cache directory.
//!
//! The server has no login. Whoever can reach its address can change the library, so the address
//! that it binds to is the access control. It rejects the cross-site requests of other web pages
//! by requiring that the `Origin` of a write is the `Host` that was requested.
//!
//! The async runtime is confined to this module. The functions of the library block, so they run
//! on the runtime's blocking threads.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use include_dir::{Dir, include_dir};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::cache::{
    Release, Track, connect, get_collage, get_collage_releases, get_playlist, get_playlist_tracks, get_release,
    get_track, list_collages, list_playlists, list_releases, list_tracks, maybe_invalidate_cache_database,
    try_write_lock, update_cache,
};
use crate::collages::{
    add_release_to_collage, create_collage, delete_collage, remove_release_from_collage, rename_collage,
};
use crate::common::ArtistMapping;
use crate::config::{Config, VirtualViewEntity, WEB_TABLE_KINDS, WebUiConfig, WebViewConfig};
use crate::playlists::{
    add_track_to_playlist, create_playlist, delete_playlist, delete_playlist_cover_art, remove_track_from_playlist,
    rename_playlist, set_playlist_cover_art,
};
use crate::releases::{
    delete_release, delete_release_cover_art, find_releases_with_matching_track, set_release_cover_art,
    set_release_favorite, set_release_new, set_release_rating,
};
use crate::rule_parser::Tag;
use crate::rules::matches_pattern;
use crate::tracks::find_tracks_matching_rule;

#[derive(Debug)]
pub enum WebError {
    /// The server could not listen on its address.
    Bind {
        address: String,
        source: io::Error,
    },
    Io(io::Error),
}

impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WebError::Bind { address, source } => write!(f, "Failed to listen on {address}: {source}"),
            WebError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for WebError {}

impl From<io::Error> for WebError {
    fn from(e: io::Error) -> Self {
        WebError::Io(e)
    }
}

/// The browser bundle. See `build.rs`.
static BUNDLE: Dir<'static> = include_dir!("$MUSIC_WEB_BUNDLE");

/// The version of the units' format. A browser discards the copy of the library that it stored
/// under another version. Bump it when the JSON of a unit changes shape.
const SCHEMA: u32 = 1;

/// How long a write waits for the write lock before the server answers that the library is busy.
const WRITE_LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the server checks whether another process changed the cache.
const CACHE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The widths of the thumbnails that are served: 64px for the rows of the tables at twice their
/// density, and 512px for the inspector.
const THUMBNAIL_SIZES: [u32; 2] = [64, 512];

/// The largest cover art that can be uploaded.
const MAX_COVER_BYTES: usize = 64 * 1024 * 1024;

/// A piece of the library that is synced as a whole.
#[derive(Debug, Serialize)]
struct Unit {
    kind: &'static str,
    id: String,
    /// A hash of `data`.
    hash: String,
    data: Value,
}

impl Unit {
    fn new(kind: &'static str, id: impl Into<String>, data: Value) -> Arc<Unit> {
        let hash = short_hash(&serde_json::to_vec(&data).expect("JSON values serialize"));
        Arc::new(Unit {
            kind,
            id: id.into(),
            hash,
            data,
        })
    }
}

type UnitKey = (&'static str, String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UnitRef {
    kind: String,
    id: String,
}

/// The units as of one load of the cache.
#[derive(Default)]
struct Library {
    /// Counts the loads that found a change.
    generation: u64,
    units: BTreeMap<UnitKey, Arc<Unit>>,
}

/// What one load of the cache changed.
struct Change {
    generation: u64,
    changed: Vec<Arc<Unit>>,
    deleted: Vec<UnitRef>,
}

/// How many changes are remembered for the writes that are in flight. A write answers with the
/// changes that happened while it ran.
const CHANGE_HISTORY: usize = 64;

struct Server {
    config: RwLock<Arc<Config>>,
    config_path: PathBuf,
    library: RwLock<Arc<Library>>,
    history: Mutex<VecDeque<Arc<Change>>>,
    /// Serializes the loads of the cache.
    refreshing: tokio::sync::Mutex<()>,
    events: broadcast::Sender<String>,
}

impl Server {
    fn config(&self) -> Arc<Config> {
        self.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn library(&self) -> Arc<Library> {
        self.library.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Load the units from the cache, and tell the browsers what changed.
    async fn refresh(&self) -> Result<(), String> {
        let _refreshing = self.refreshing.lock().await;
        let c = self.config();
        let units = tokio::task::spawn_blocking(move || load_units(&c))
            .await
            .map_err(|e| e.to_string())??;
        let current = self.library();
        let changed: Vec<Arc<Unit>> = units
            .iter()
            .filter(|(key, unit)| current.units.get(*key).is_none_or(|old| old.hash != unit.hash))
            .map(|(_, unit)| unit.clone())
            .collect();
        let deleted: Vec<UnitRef> = current
            .units
            .keys()
            .filter(|key| !units.contains_key(*key))
            .map(|(kind, id)| UnitRef {
                kind: (*kind).to_owned(),
                id: id.clone(),
            })
            .collect();
        if changed.is_empty() && deleted.is_empty() {
            return Ok(());
        }
        let generation = current.generation + 1;
        debug!(
            "The library changed: generation {generation} has {} changed and {} deleted units",
            changed.len(),
            deleted.len()
        );
        *self.library.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(Library { generation, units });
        // The events are hints, so it does not matter whether anyone receives them.
        for unit in &changed {
            let _ = self
                .events
                .send(json!({"kind": unit.kind, "id": unit.id, "hash": unit.hash}).to_string());
        }
        for unit in &deleted {
            let _ = self
                .events
                .send(json!({"kind": unit.kind, "id": unit.id, "deleted": true}).to_string());
        }
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        if history.len() == CHANGE_HISTORY {
            history.pop_front();
        }
        history.push_back(Arc::new(Change {
            generation,
            changed,
            deleted,
        }));
        Ok(())
    }

    /// The changes after a generation, as a write answers with them. The browser applies them to
    /// the copy of the library that its pending writes are replayed over.
    fn changes_since(&self, generation: u64) -> Value {
        let history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        let mut units: BTreeMap<UnitKey, &Unit> = BTreeMap::new();
        let mut deleted: BTreeMap<UnitKey, &UnitRef> = BTreeMap::new();
        for change in history.iter().filter(|change| change.generation > generation) {
            for unit in &change.changed {
                deleted.remove(&(unit.kind, unit.id.clone()));
                units.insert((unit.kind, unit.id.clone()), unit);
            }
            for unit in &change.deleted {
                if let Some((key, _)) = units.remove_entry(&(kind_of(&unit.kind).unwrap_or(""), unit.id.clone())) {
                    deleted.insert(key, unit);
                } else if let Some(kind) = kind_of(&unit.kind) {
                    deleted.insert((kind, unit.id.clone()), unit);
                }
            }
        }
        json!({
            "generation": self.library().generation,
            "units": units.values().collect::<Vec<_>>(),
            "deleted": deleted.values().collect::<Vec<_>>(),
        })
    }
}

const KINDS: [&str; 6] = ["release", "track", "collage", "playlist", "view", "ui"];

fn kind_of(kind: &str) -> Option<&'static str> {
    KINDS.into_iter().find(|k| *k == kind)
}

fn short_hash(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A value that changes when the file at a path does, or None if there is no file. It stands in
/// for a hash of the file's contents, which would cost a read of every cover art on every load.
fn file_version(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    Some(short_hash(
        format!(
            "{}:{}:{}:{}",
            path.display(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.len()
        )
        .as_bytes(),
    ))
}

fn artists_json(artists: &ArtistMapping) -> Value {
    Value::Object(
        artists
            .items()
            .into_iter()
            .filter(|(_, artists)| !artists.is_empty())
            .map(|(role, artists)| {
                let artists = artists.iter().map(|a| json!({"name": a.name, "alias": a.alias}));
                (role.to_owned(), artists.collect())
            })
            .collect(),
    )
}

fn release_unit(r: &Release) -> Arc<Unit> {
    let date = |date: Option<&dyn fmt::Display>| date.map(ToString::to_string);
    Unit::new(
        "release",
        &r.id,
        json!({
            "id": r.id,
            "title": r.releasetitle,
            "type": r.releasetype,
            "releasedate": date(r.releasedate.as_ref().map(|d| d as &dyn fmt::Display)),
            "originaldate": date(r.originaldate.as_ref().map(|d| d as &dyn fmt::Display)),
            "compositiondate": date(r.compositiondate.as_ref().map(|d| d as &dyn fmt::Display)),
            "recordingdate": date(r.recordingdate.as_ref().map(|d| d as &dyn fmt::Display)),
            "edition": r.edition,
            "catalognumber": r.catalognumber,
            "media": r.media,
            "new": r.new,
            "favorite": r.favorite,
            "rating": r.rating,
            "disctotal": r.disctotal,
            "genres": r.genres,
            "parent_genres": r.parent_genres,
            "secondary_genres": r.secondary_genres,
            "parent_secondary_genres": r.parent_secondary_genres,
            "descriptors": r.descriptors,
            "labels": r.labels,
            "artists": artists_json(&r.releaseartists),
            "added_at": r.added_at,
            // The version of the cover art, for the URL that it is fetched from.
            "cover": r.cover_image_path.as_deref().and_then(file_version),
        }),
    )
}

fn track_unit(t: &Track) -> Arc<Unit> {
    Unit::new(
        "track",
        &t.id,
        json!({
            "id": t.id,
            "release": t.release.id,
            "title": t.tracktitle,
            "tracknumber": t.tracknumber,
            "tracktotal": t.tracktotal,
            "discnumber": t.discnumber,
            "duration": t.duration_seconds,
            "artists": artists_json(&t.trackartists),
        }),
    )
}

/// The unit of a view. A view with a matcher lists the IDs of what it shows. A view without one
/// shows everything of its entity, which the browser already has.
fn view_unit(c: &Config, position: usize, view: &WebViewConfig) -> Arc<Unit> {
    let mut releases = None;
    let mut tracks = None;
    if let Some(matcher) = &view.matcher {
        if view.entity == VirtualViewEntity::Track {
            let found = find_tracks_matching_rule(c, matcher, None).unwrap_or_else(|e| {
                warn!("Failed to list the tracks of the view {}: {e}", view.name);
                vec![]
            });
            tracks = Some(found.into_iter().map(|t| t.id).collect::<Vec<_>>());
        } else {
            let found = find_releases_with_matching_track(c, matcher).unwrap_or_else(|e| {
                warn!("Failed to list the releases of the view {}: {e}", view.name);
                vec![]
            });
            // As in the virtual filesystem, the loose tracks are only shown by the views that ask
            // for them.
            let wants_loose_tracks = matcher
                .list_matchers(false)
                .iter()
                .any(|m| m.tags.contains(&Tag::ReleaseType) && matches_pattern(&m.pattern, "loosetrack"));
            releases = Some(
                found
                    .into_iter()
                    .filter(|r| wants_loose_tracks || r.releasetype != "loosetrack")
                    .map(|r| r.id)
                    .collect::<Vec<_>>(),
            );
        }
    }
    Unit::new(
        "view",
        &view.name,
        json!({
            "name": view.name,
            "entity": view.entity.as_str(),
            "position": position,
            "releases": releases,
            "tracks": tracks,
        }),
    )
}

fn ui_unit(ui: &WebUiConfig) -> Arc<Unit> {
    let tables: serde_json::Map<String, Value> = ui
        .tables
        .iter()
        .map(|(kind, table)| {
            (
                kind.clone(),
                json!({
                    "columns": table.columns,
                    "auto_columns": table.auto_columns,
                    "widths": table.widths.iter().collect::<BTreeMap<_, _>>(),
                    "sort": table.sort,
                }),
            )
        })
        .collect();
    Unit::new(
        "ui",
        "ui",
        json!({
            "sidebar_width": ui.sidebar_width,
            "detail_width": ui.detail_width,
            "detail_split": ui.detail_split.map(|x| x.get()),
            "tables": tables,
        }),
    )
}

/// Read every unit from the cache.
fn load_units(c: &Config) -> Result<BTreeMap<UnitKey, Arc<Unit>>, String> {
    let mut units = vec![];
    for release in list_releases(c, None, true).map_err(|e| e.to_string())? {
        units.push(release_unit(&release));
    }
    for track in list_tracks(c, None).map_err(|e| e.to_string())? {
        units.push(track_unit(&track));
    }
    for name in list_collages(c).map_err(|e| e.to_string())? {
        let releases = get_collage_releases(c, &name).map_err(|e| e.to_string())?;
        let releases: Vec<_> = releases.into_iter().map(|r| r.id).collect();
        units.push(Unit::new("collage", &name, json!({"name": name, "releases": releases})));
    }
    for name in list_playlists(c).map_err(|e| e.to_string())? {
        let Some(playlist) = get_playlist(c, &name).map_err(|e| e.to_string())? else {
            continue;
        };
        let tracks = get_playlist_tracks(c, &name).map_err(|e| e.to_string())?;
        let tracks: Vec<_> = tracks.into_iter().map(|t| t.id).collect();
        let cover = playlist.cover_path.as_deref().and_then(file_version);
        units.push(Unit::new(
            "playlist",
            &name,
            json!({"name": name, "tracks": tracks, "cover": cover}),
        ));
    }
    for (position, view) in c.web.views.iter().enumerate() {
        units.push(view_unit(c, position, view));
    }
    units.push(ui_unit(&c.web.ui));
    Ok(units
        .into_iter()
        .map(|unit| ((unit.kind, unit.id.clone()), unit))
        .collect())
}

/// A write to the library. Each sets something to a value instead of changing it relative to what
/// it is, so that a write which is sent twice has the effect of one.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Mutation {
    SetReleaseNew {
        id: String,
        value: bool,
    },
    SetReleaseFavorite {
        id: String,
        value: bool,
    },
    SetReleaseRating {
        id: String,
        value: Option<i64>,
    },
    DeleteRelease {
        id: String,
    },
    DeleteReleaseCover {
        id: String,
    },
    CreateCollage {
        name: String,
    },
    RenameCollage {
        name: String,
        new_name: String,
    },
    DeleteCollage {
        name: String,
    },
    AddReleaseToCollage {
        name: String,
        release: String,
    },
    RemoveReleaseFromCollage {
        name: String,
        release: String,
    },
    CreatePlaylist {
        name: String,
    },
    RenamePlaylist {
        name: String,
        new_name: String,
    },
    DeletePlaylist {
        name: String,
    },
    AddTrackToPlaylist {
        name: String,
        track: String,
    },
    RemoveTrackFromPlaylist {
        name: String,
        track: String,
    },
    DeletePlaylistCover {
        name: String,
    },
    /// Set an option of `[web.ui]`: `key` is its path below that table. Null unsets the option.
    SetUi {
        key: String,
        value: Value,
    },
}

enum MutationError {
    /// Another write holds the write lock. The browser sends the write again.
    Busy,
    /// The write cannot be made. The browser drops it and shows the reason.
    Refused(String),
}

impl MutationError {
    fn refused(e: impl fmt::Display) -> MutationError {
        MutationError::Refused(e.to_string())
    }
}

/// The errors of the library are the reasons that a write cannot be made.
impl<E: std::error::Error> From<E> for MutationError {
    fn from(e: E) -> Self {
        MutationError::Refused(e.to_string())
    }
}

impl IntoResponse for MutationError {
    fn into_response(self) -> Response {
        match self {
            MutationError::Busy => (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::RETRY_AFTER, "1")],
                Json(json!({"error": "The library is being written to. Try again."})),
            )
                .into_response(),
            MutationError::Refused(error) => {
                (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": error}))).into_response()
            }
        }
    }
}

/// Make a write. Returns the new configuration if the write changed it.
///
/// The browser sends a write again when it does not hear back, so a write whose effect is already
/// there succeeds: creating what exists, deleting what is gone, renaming what was renamed.
fn apply_mutation(c: &Config, config_path: &Path, mutation: Mutation) -> Result<Option<Config>, MutationError> {
    use MutationError::Refused;
    let _lock = try_write_lock(c, WRITE_LOCK_TIMEOUT)?.ok_or(MutationError::Busy)?;
    let has_release = |id: &str| Ok::<_, MutationError>(get_release(c, id)?.is_some());
    let has_collage = |name: &str| Ok::<_, MutationError>(get_collage(c, name)?.is_some());
    let has_playlist = |name: &str| Ok::<_, MutationError>(get_playlist(c, name)?.is_some());
    match mutation {
        Mutation::SetReleaseNew { id, value } => set_release_new(c, &id, value)?,
        Mutation::SetReleaseFavorite { id, value } => set_release_favorite(c, &id, value)?,
        Mutation::SetReleaseRating { id, value } => set_release_rating(c, &id, value)?,
        Mutation::DeleteRelease { id } => {
            if has_release(&id)? {
                delete_release(c, &id)?;
            }
        }
        Mutation::DeleteReleaseCover { id } => delete_release_cover_art(c, &id)?,
        Mutation::CreateCollage { name } => {
            validate_name(&name)?;
            if !has_collage(&name)? {
                create_collage(c, &name)?;
            }
        }
        Mutation::RenameCollage { name, new_name } => {
            validate_name(&new_name)?;
            validate_name(&name)?;
            if has_collage(&name)? || !has_collage(&new_name)? {
                rename_collage(c, &name, &new_name)?;
            }
        }
        Mutation::DeleteCollage { name } => {
            validate_name(&name)?;
            if has_collage(&name)? {
                delete_collage(c, &name)?;
            }
        }
        Mutation::AddReleaseToCollage { name, release } => {
            validate_name(&name)?;
            add_release_to_collage(c, &name, &release)?;
        }
        Mutation::RemoveReleaseFromCollage { name, release } => {
            validate_name(&name)?;
            remove_release_from_collage(c, &name, &release)?;
        }
        Mutation::CreatePlaylist { name } => {
            validate_name(&name)?;
            if !has_playlist(&name)? {
                create_playlist(c, &name)?;
            }
        }
        Mutation::RenamePlaylist { name, new_name } => {
            validate_name(&new_name)?;
            validate_name(&name)?;
            if has_playlist(&name)? || !has_playlist(&new_name)? {
                rename_playlist(c, &name, &new_name)?;
            }
        }
        Mutation::DeletePlaylist { name } => {
            validate_name(&name)?;
            if has_playlist(&name)? {
                delete_playlist(c, &name)?;
            }
        }
        Mutation::AddTrackToPlaylist { name, track } => {
            validate_name(&name)?;
            add_track_to_playlist(c, &name, &track)?;
        }
        Mutation::RemoveTrackFromPlaylist { name, track } => {
            validate_name(&name)?;
            remove_track_from_playlist(c, &name, &track)?;
        }
        Mutation::DeletePlaylistCover { name } => {
            validate_name(&name)?;
            delete_playlist_cover_art(c, &name)?;
        }
        Mutation::SetUi { key, value } => return set_ui_option(config_path, &key, &value).map(Some).map_err(Refused),
    }
    Ok(None)
}

/// Collages and playlists are files, and their names are the names of the files.
fn validate_name(name: &str) -> Result<(), MutationError> {
    if name.trim().is_empty() || name.contains('/') || name.contains('\0') {
        return Err(MutationError::Refused(format!("{name:?} is not a valid name")));
    }
    Ok(())
}

/// The table at a key of a table of the configuration file, created if it is not there.
fn child_table<'a>(
    parent: &'a mut dyn toml_edit::TableLike,
    key: &str,
) -> Result<&'a mut dyn toml_edit::TableLike, String> {
    if !parent.contains_key(key) {
        let mut table = toml_edit::Table::new();
        // Written as `[web.ui]`, without a `[web]` of its own.
        table.set_implicit(true);
        parent.insert(key, toml_edit::Item::Table(table));
    }
    parent
        .get_mut(key)
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| format!("`{key}` is not a table in the configuration file"))
}

fn toml_value(value: &Value) -> Result<toml_edit::Value, String> {
    Ok(match value {
        Value::Bool(x) => (*x).into(),
        Value::Number(x) => match (x.as_i64(), x.as_f64()) {
            (Some(x), _) => x.into(),
            (None, Some(x)) => x.into(),
            (None, None) => return Err(format!("{x} is not a number that the configuration can hold")),
        },
        Value::String(x) => x.as_str().into(),
        Value::Array(xs) => {
            let mut array = toml_edit::Array::new();
            for x in xs {
                array.push(toml_value(x)?);
            }
            array.into()
        }
        Value::Object(xs) => {
            let mut table = toml_edit::InlineTable::new();
            for (key, x) in xs {
                table.insert(key, toml_value(x)?);
            }
            table.into()
        }
        Value::Null => return Err("null is not a value that the configuration can hold".to_owned()),
    })
}

/// Set an option of `[web.ui]` in the configuration file, and return the configuration that the
/// file now holds. The caller holds the write lock.
///
/// Only the options of `[web.ui]` can be set, since the request comes from a browser. The rest of
/// the file is kept as it was written, comments and all. The new file is parsed before it replaces
/// the old one, so a value that the configuration rejects never reaches the file.
fn set_ui_option(config_path: &Path, key: &str, value: &Value) -> Result<Config, String> {
    let path: Vec<&str> = key.split('.').collect();
    let settable = match path.as_slice() {
        ["sidebar_width" | "detail_width" | "detail_split"] => true,
        ["tables", kind, "columns" | "auto_columns" | "widths" | "sort"] => WEB_TABLE_KINDS.contains(kind),
        _ => false,
    };
    if !settable {
        return Err(format!("web.ui.{key} is not an option of the web app's interface"));
    }

    // Edit the file itself, and not a symlink to it.
    let config_path =
        fs::canonicalize(config_path).map_err(|e| format!("Failed to read the configuration file: {e}"))?;
    let text = fs::read_to_string(&config_path).map_err(|e| format!("Failed to read the configuration file: {e}"))?;
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("Failed to read the configuration file: {e}"))?;
    let mut table: &mut dyn toml_edit::TableLike = document.as_table_mut();
    for key in ["web", "ui"].iter().chain(&path[..path.len() - 1]) {
        table = child_table(table, key)?;
    }
    let option = path[path.len() - 1];
    if value.is_null() {
        table.remove(option);
    } else {
        let mut new = toml_value(value)?;
        match table.get_mut(option) {
            // Replace the value in place, which keeps the comments around the option.
            Some(item) => {
                if let Some(old) = item.as_value() {
                    *new.decor_mut() = old.decor().clone();
                }
                *item = toml_edit::Item::Value(new);
            }
            None => {
                table.insert(option, toml_edit::Item::Value(new));
            }
        }
    }

    let unwritable = |e: io::Error| {
        format!(
            "Failed to write the configuration file ({}): {e}. The setting was not saved.",
            config_path.display()
        )
    };
    let metadata = fs::metadata(&config_path).map_err(unwritable)?;
    if metadata.permissions().readonly() {
        return Err(unwritable(io::Error::from(io::ErrorKind::PermissionDenied)));
    }
    let mut temporary = config_path.clone().into_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, document.to_string()).map_err(unwritable)?;
    // The configuration file may be private: the file that replaces it is as private.
    fs::set_permissions(&temporary, metadata.permissions()).map_err(unwritable)?;
    let config = match Config::parse(Some(&temporary)) {
        Ok(config) => config,
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            return Err(e
                .to_string()
                .replace(&temporary.display().to_string(), &config_path.display().to_string()));
        }
    };
    fs::rename(&temporary, &config_path).map_err(|e| {
        let _ = fs::remove_file(&temporary);
        unwritable(e)
    })?;
    info!("Set web.ui.{key} in the configuration file");
    Ok(config)
}

/// Run a write on a blocking thread, then load what it changed and answer with it.
async fn write(
    server: &Arc<Server>,
    apply: impl FnOnce(&Config, &Path) -> Result<Option<Config>, MutationError> + Send + 'static,
) -> Response {
    let generation = server.library().generation;
    let c = server.config();
    let config_path = server.config_path.clone();
    let result = tokio::task::spawn_blocking(move || apply(&c, &config_path)).await;
    match result {
        Ok(Ok(new_config)) => {
            if let Some(new_config) = new_config {
                *server.config.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(new_config);
            }
        }
        Ok(Err(e)) => return e.into_response(),
        Err(e) => return MutationError::refused(e).into_response(),
    }
    if let Err(e) = server.refresh().await {
        error!("Failed to load the library after a write: {e}");
    }
    Json(server.changes_since(generation)).into_response()
}

async fn post_mutation(State(server): State<Arc<Server>>, Json(mutation): Json<Mutation>) -> Response {
    debug!("Write from the browser: {mutation:?}");
    write(&server, move |c, config_path| apply_mutation(c, config_path, mutation)).await
}

/// Set a cover art from the bytes of an upload. The library takes cover arts as files, so the
/// upload is written into the cache directory first.
fn set_cover(
    c: &Config,
    headers: &HeaderMap,
    image: &[u8],
    set: impl FnOnce(&Path) -> Result<(), MutationError>,
) -> Result<Option<Config>, MutationError> {
    let extension = match headers.get(header::CONTENT_TYPE).and_then(|x| x.to_str().ok()) {
        Some("image/jpeg") => "jpg",
        Some("image/png") => "png",
        other => {
            return Err(MutationError::Refused(format!(
                "A cover art must be a JPEG or a PNG image: got {}",
                other.unwrap_or("no content type")
            )));
        }
    };
    let _lock = try_write_lock(c, WRITE_LOCK_TIMEOUT)
        .map_err(MutationError::refused)?
        .ok_or(MutationError::Busy)?;
    let upload = c.cache_dir.join(format!("web-upload.{extension}"));
    fs::write(&upload, image).map_err(MutationError::refused)?;
    let result = set(&upload);
    let _ = fs::remove_file(&upload);
    result.map(|()| None)
}

async fn put_release_cover(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    image: Bytes,
) -> Response {
    write(&server, move |c, _| {
        set_cover(c, &headers, &image, |path| {
            set_release_cover_art(c, &id, path).map_err(MutationError::refused)
        })
    })
    .await
}

async fn put_playlist_cover(
    State(server): State<Arc<Server>>,
    UrlPath(name): UrlPath<String>,
    headers: HeaderMap,
    image: Bytes,
) -> Response {
    write(&server, move |c, _| {
        validate_name(&name)?;
        set_cover(c, &headers, &image, |path| {
            set_playlist_cover_art(c, &name, path).map_err(MutationError::refused)
        })
    })
    .await
}

async fn get_snapshot(State(server): State<Arc<Server>>) -> Response {
    let library = server.library();
    let units: Vec<&Unit> = library.units.values().map(Arc::as_ref).collect();
    Json(json!({"schema": SCHEMA, "generation": library.generation, "units": units})).into_response()
}

async fn get_manifest(State(server): State<Arc<Server>>) -> Response {
    let library = server.library();
    let mut manifest: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for unit in library.units.values() {
        manifest.entry(unit.kind).or_default().insert(&unit.id, &unit.hash);
    }
    Json(json!({"schema": SCHEMA, "generation": library.generation, "units": manifest})).into_response()
}

#[derive(Deserialize)]
struct UnitsRequest {
    units: Vec<UnitRef>,
}

/// Fetch units by their IDs. The ones that no longer exist are returned as `deleted`.
async fn post_units(State(server): State<Arc<Server>>, Json(request): Json<UnitsRequest>) -> Response {
    let library = server.library();
    let mut units: Vec<&Unit> = vec![];
    let mut deleted = vec![];
    for unit in &request.units {
        let found = kind_of(&unit.kind).and_then(|kind| library.units.get(&(kind, unit.id.clone())));
        match found {
            Some(found) => units.push(found),
            None => deleted.push(unit),
        }
    }
    Json(json!({"generation": library.generation, "units": units, "deleted": deleted})).into_response()
}

async fn get_events(State(server): State<Arc<Server>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let changes = BroadcastStream::new(server.events.subscribe()).map(|message| {
        Ok(match message {
            Ok(change) => Event::default().data(change),
            // The browser fell behind, so it has to compare against the manifest.
            Err(BroadcastStreamRecvError::Lagged(_)) => Event::default().event("resync").data("{}"),
        })
    });
    let hello = Event::default()
        .event("hello")
        .data(json!({"schema": SCHEMA, "generation": server.library().generation}).to_string());
    Sse::new(tokio_stream::once(Ok(hello)).chain(changes)).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
struct CoverQuery {
    /// The width of the thumbnail to serve. The cover art itself is served without it.
    size: Option<u32>,
}

fn image_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|x| x.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

/// The bytes and the content type of a cover art, or of its thumbnail.
///
/// A thumbnail is made the first time that it is asked for and kept in the cache directory, under
/// the version of the cover art that it was made from. Like the read cache, the thumbnails can be
/// deleted at any time. A cover art that cannot be made smaller is served as it is.
fn read_cover(c: &Config, path: &Path, size: Option<u32>) -> io::Result<(Vec<u8>, &'static str)> {
    let original = |path: &Path| Ok((fs::read(path)?, image_content_type(path)));
    let Some(size) = size else {
        return original(path);
    };
    let Some(version) = file_version(path) else {
        return Err(io::ErrorKind::NotFound.into());
    };
    let thumbnail_path = c.web_thumbnails_dir().join(format!("{version}-{size}.jpg"));
    if let Ok(thumbnail) = fs::read(&thumbnail_path) {
        return Ok((thumbnail, "image/jpeg"));
    }
    let image = match image::open(path) {
        Ok(image) if image.width() > size || image.height() > size => image,
        Ok(_) => return original(path),
        Err(e) => {
            debug!("Failed to make a thumbnail of {}: {e}", path.display());
            return original(path);
        }
    };
    let thumbnail = image
        .resize_to_fill(size, size, image::imageops::FilterType::Triangle)
        .into_rgb8();
    let mut encoded = vec![];
    if let Err(e) = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 85).encode_image(&thumbnail) {
        debug!("Failed to make a thumbnail of {}: {e}", path.display());
        return original(path);
    }
    // Two requests can make the same thumbnail at once, so each writes its own file and moves it
    // into place.
    fs::create_dir_all(c.web_thumbnails_dir())?;
    let temporary = c
        .web_thumbnails_dir()
        .join(format!(".{version}-{size}.{}.tmp", uuid::Uuid::now_v7()));
    fs::write(&temporary, &encoded)?;
    fs::rename(&temporary, &thumbnail_path)?;
    Ok((encoded, "image/jpeg"))
}

/// Serve the cover art that `find` returns the path of.
async fn serve_cover(
    server: &Arc<Server>,
    size: Option<u32>,
    find: impl FnOnce(&Config) -> Option<PathBuf> + Send + 'static,
) -> Response {
    if size.is_some_and(|size| !THUMBNAIL_SIZES.contains(&size)) {
        return (StatusCode::BAD_REQUEST, "No thumbnails of that size").into_response();
    }
    let c = server.config();
    let cover = tokio::task::spawn_blocking(move || find(&c).map(|path| read_cover(&c, &path, size))).await;
    match cover {
        Ok(Some(Ok((image, content_type)))) => (
            [
                (header::CONTENT_TYPE, content_type),
                // The URL of a cover art has its version in it, so a changed cover art has
                // another URL.
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            image,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Ok(Some(Err(e))) if e.kind() == io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        Ok(Some(Err(e))) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn get_release_cover(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<CoverQuery>,
) -> Response {
    serve_cover(&server, query.size, move |c| {
        get_release(c, &id).ok().flatten()?.cover_image_path
    })
    .await
}

async fn get_playlist_cover(
    State(server): State<Arc<Server>>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<CoverQuery>,
) -> Response {
    serve_cover(&server, query.size, move |c| {
        get_playlist(c, &name).ok().flatten()?.cover_path
    })
    .await
}

async fn delete_release_cover(State(server): State<Arc<Server>>, UrlPath(id): UrlPath<String>) -> Response {
    write(&server, move |c, config_path| {
        apply_mutation(c, config_path, Mutation::DeleteReleaseCover { id })
    })
    .await
}

async fn delete_playlist_cover(State(server): State<Arc<Server>>, UrlPath(name): UrlPath<String>) -> Response {
    write(&server, move |c, config_path| {
        apply_mutation(c, config_path, Mutation::DeletePlaylistCover { name })
    })
    .await
}

/// Stream the audio file of a track as it is on disk. Players seek with `Range` requests.
async fn get_track_audio(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Response {
    let c = server.config();
    let track = tokio::task::spawn_blocking(move || get_track(&c, &id)).await;
    let Ok(Ok(Some(track))) = track else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match ServeFile::new(&track.source_path).oneshot(request).await {
        Ok(response) => response.map(Body::new),
        Err(e) => match e {},
    }
}

fn bundle_content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json" | "map" | "webmanifest") => "application/json",
        _ => "application/octet-stream",
    }
}

/// Serve the browser bundle. The app routes in the browser, so every path that is not a file of
/// the bundle is the app itself.
async fn get_bundle(method: Method, uri: axum::http::Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") || !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (path, file) = match BUNDLE.get_file(path) {
        Some(file) => (path, file),
        None => (
            "index.html",
            BUNDLE.get_file("index.html").expect("the bundle has an index"),
        ),
    };
    // The files keep their names across builds, so the browser asks each time whether its copy is
    // still the current one.
    let etag = format!("\"{}\"", short_hash(file.contents()));
    if headers.get(header::IF_NONE_MATCH).and_then(|x| x.to_str().ok()) == Some(etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, bundle_content_type(path).to_owned()),
            (header::CACHE_CONTROL, "no-cache".to_owned()),
            (header::ETAG, etag),
        ],
        file.contents(),
    )
        .into_response()
}

/// The name in a `Host` header, without the port.
fn hostname(host: &str) -> &str {
    match host.rsplit_once(':') {
        // An IPv6 address without a port ends in a bracket.
        Some((name, port)) if !port.ends_with(']') => name,
        _ => host,
    }
}

fn check_request(c: &Config, request: &Request) -> Result<(), (StatusCode, &'static str)> {
    let header = |name: HeaderName| request.headers().get(name).and_then(|x| x.to_str().ok());
    let host = header(header::HOST).unwrap_or("").to_lowercase();
    if !c.web.allowed_hosts.is_empty()
        && !c
            .web
            .allowed_hosts
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&host) || allowed.eq_ignore_ascii_case(hostname(&host)))
    {
        return Err((StatusCode::FORBIDDEN, "This host is not in web.allowed_hosts"));
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        let origin = header(header::ORIGIN).unwrap_or("").to_lowercase();
        let origin_host = origin.split_once("://").map_or("", |(_, host)| host);
        if host.is_empty() || origin_host != host {
            return Err((StatusCode::FORBIDDEN, "Writes must come from the web app itself"));
        }
    }
    Ok(())
}

/// Reject the requests that the browser of the user did not mean to make to this server, and tell
/// browsers to keep the app to itself.
///
/// - A request for a `Host` that is not allowed is one that was made through another name for this
///   address (DNS rebinding). This is only checked when `web.allowed_hosts` is set.
/// - A write whose `Origin` is not the requested `Host` is one that another web page made (CSRF).
///   Browsers send `Origin` on every write, so one without it is rejected too.
async fn guard(State(server): State<Arc<Server>>, request: Request, next: Next) -> Response {
    if let Err(rejection) = check_request(&server.config(), &request) {
        return rejection.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"),
    );
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    response
}

fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route("/api/snapshot", get(get_snapshot))
        .route("/api/manifest", get(get_manifest))
        .route("/api/units", post(post_units))
        .route("/api/events", get(get_events))
        .route("/api/mutations", post(post_mutation))
        .route(
            "/api/releases/{id}/cover",
            get(get_release_cover)
                .put(put_release_cover)
                .delete(delete_release_cover),
        )
        .route(
            "/api/playlists/{name}/cover",
            get(get_playlist_cover)
                .put(put_playlist_cover)
                .delete(delete_playlist_cover),
        )
        .route("/api/tracks/{id}/audio", get(get_track_audio))
        .fallback(get_bundle)
        .layer(DefaultBodyLimit::max(MAX_COVER_BYTES))
        .layer(middleware::from_fn_with_state(server.clone(), guard))
        .with_state(server)
}

/// Reload the units whenever another process commits to the cache.
fn watch_cache(server: Arc<Server>, runtime: tokio::runtime::Handle) {
    std::thread::spawn(move || {
        // The connection, with the inode of the database that it is open on: the cache is replaced
        // by a new file when it is invalidated.
        let mut connection = None;
        let mut seen: Option<(u64, i64)> = None;
        loop {
            std::thread::sleep(CACHE_POLL_INTERVAL);
            let c = server.config();
            let Ok(inode) = fs::metadata(c.cache_database_path()).map(|m| m.ino()) else {
                continue;
            };
            if seen.is_none_or(|(seen_inode, _)| seen_inode != inode) {
                connection = connect(&c).ok();
            }
            let Some(conn) = &connection else { continue };
            let Ok(version) = conn.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)) else {
                connection = None;
                continue;
            };
            // The first look loads the library too: it may have changed between the load that the
            // server started with and this look.
            if seen != Some((inode, version)) {
                let server = server.clone();
                runtime.spawn(async move {
                    if let Err(e) = server.refresh().await {
                        error!("Failed to load the library after the cache changed: {e}");
                    }
                });
            }
            seen = Some((inode, version));
        }
    });
}

/// Serve the web app until the process is signalled to stop.
///
/// `config_path` is the configuration file that `c` was parsed from. The server writes the options
/// of `[web.ui]` to it, and reads it again on SIGUSR2. The address of the server is fixed when it
/// starts.
pub fn serve_web(c: Config, config_path: PathBuf) -> Result<(), WebError> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async move {
        let address = if c.web.host.contains(':') {
            format!("[{}]:{}", c.web.host, c.web.port)
        } else {
            format!("{}:{}", c.web.host, c.web.port)
        };
        let listener = tokio::net::TcpListener::bind(&address)
            .await
            .map_err(|source| WebError::Bind {
                address: address.clone(),
                source,
            })?;
        let server = Arc::new(Server {
            config: RwLock::new(Arc::new(c)),
            config_path,
            library: RwLock::default(),
            history: Mutex::default(),
            refreshing: tokio::sync::Mutex::new(()),
            events: broadcast::channel(1024).0,
        });
        if let Err(e) = server.refresh().await {
            error!("Failed to load the library: {e}");
        }
        watch_cache(server.clone(), tokio::runtime::Handle::current());
        // Pick up what changed in the source directory while no one was looking. The watch above
        // sees the update.
        let c = server.config();
        std::thread::spawn(move || {
            if let Err(e) = update_cache(&c, false, false) {
                error!("Failed to update the read cache after starting the web app: {e}");
            }
        });

        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut reload = signal(SignalKind::user_defined2())?;
        let app = router(server.clone());
        info!("Serving the web app at http://{address}");
        let serving = async { axum::serve(listener, app).await };
        tokio::pin!(serving);
        loop {
            tokio::select! {
                result = &mut serving => return Ok(result?),
                // The event streams never end, so the server does not wait for its connections.
                _ = interrupt.recv() => return Ok(()),
                _ = terminate.recv() => return Ok(()),
                // The reload may rebuild the cache: the server keeps serving meanwhile.
                _ = reload.recv() => {
                    let server = server.clone();
                    tokio::spawn(async move { reload_config(&server).await });
                }
            }
        }
    })
}

/// Read the configuration file again. An invalid configuration is rejected, and the server keeps
/// the one that it has.
async fn reload_config(server: &Arc<Server>) {
    let config_path = server.config_path.clone();
    match tokio::task::spawn_blocking(move || Config::parse(Some(&config_path))).await {
        Ok(Ok(config)) => {
            let current = server.config();
            if (&config.web.host, config.web.port) != (&current.web.host, current.web.port) {
                warn!("The address of the web app changed in the configuration: restart the web app to move it");
            }
            let config = Arc::new(config);
            *server.config.write().unwrap_or_else(PoisonError::into_inner) = config.clone();
            info!("Reloaded the configuration of the web app");
            // The cache is derived from the configuration: drop it if the new configuration
            // invalidates it, and pick up whatever the new configuration changes in it.
            let updated = tokio::task::spawn_blocking(move || {
                maybe_invalidate_cache_database(&config)?;
                update_cache(&config, false, false)
            })
            .await;
            match updated {
                Ok(Ok(())) => {}
                Ok(Err(e)) => error!("Failed to update the read cache after reloading the configuration: {e}"),
                Err(e) => error!("Failed to update the read cache after reloading the configuration: {e}"),
            }
            if let Err(e) = server.refresh().await {
                error!("Failed to load the library after reloading the configuration: {e}");
            }
        }
        Ok(Err(e)) => error!("Failed to reload the configuration of the web app: {e}"),
        Err(e) => error!("Failed to reload the configuration of the web app: {e}"),
    }
}

/// Signal the running web app to reload its configuration. Returns its PID, if it is running.
pub fn reload_web(c: &Config) -> Option<i32> {
    signal_web(c, nix::sys::signal::Signal::SIGUSR2)
}

/// Stop the running web app. Returns its PID, if it was running.
pub fn stop_web(c: &Config) -> Option<i32> {
    let pid = signal_web(c, nix::sys::signal::Signal::SIGTERM);
    let _ = fs::remove_file(c.web_pid_path());
    pid
}

fn signal_web(c: &Config, signal: nix::sys::signal::Signal) -> Option<i32> {
    let pid = fs::read_to_string(c.web_pid_path()).ok()?.trim().parse::<i32>().ok()?;
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), signal)
        .ok()
        .map(|()| pid)
}
