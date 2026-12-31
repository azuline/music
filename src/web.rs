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
//! command line, the virtual filesystem, and the watcher reach the browser. One change never commits
//! to the cache: a cover art that is replaced by another file of the same name. The server finds
//! those by polling the cover art files.
//!
//! Cover arts and audio are not units. They are served by the ID of their release, playlist, or
//! track, and never by a path. A browser keeps a cover art forever when it asks for it by its
//! version, which is in its unit, and asks again otherwise. Thumbnails of the cover arts are made on first request and kept in
//! the cache directory.
//!
//! The server has no login. Whoever can reach its address can change the library, so the address
//! that it binds to is the access control. It rejects the cross-site requests of other web pages
//! by requiring that the `Origin` of a write is the `Host` that was requested.
//!
//! The async runtime is confined to the handlers of the requests. The functions of the library
//! block, and so does everything here that calls them, so the handlers run it on the runtime's
//! blocking threads.

mod covers;
mod ui_settings;
mod units;
mod writes;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use include_dir::{Dir, include_dir};
use log::{debug, error, info, warn};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::{JoinError, spawn_blocking};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use self::covers::{THUMBNAIL_SIZES, read_cover};
use self::ui_settings::{UiSettingError, write_ui_setting};
use self::units::{
    Changes, CoverVersions, SCHEMA, Unit, UnitKey, UnitKind, UnitStore, covers_changed, load_units, short_hash,
};
use self::writes::{CoverUpload, Mutation, WriteError, apply_mutation, set_playlist_cover, set_release_cover};
use crate::cache::{
    CacheError, connect, get_playlist, get_release, get_track, maybe_invalidate_cache_database, update_cache,
};
use crate::config::{Config, ConfigError};
use crate::rules::RulesError;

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

/// How often the server checks whether another process changed the cache.
const CACHE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How often the server checks whether a cover art file changed. It looks at every cover art of
/// the library, so it does so less often than it polls the cache.
const COVER_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// How long the server waits after it failed to load the library before it tries again.
const CACHE_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The largest cover art that can be uploaded.
const MAX_COVER_BYTES: usize = 64 * 1024 * 1024;

/// What the requests share. Its functions block.
struct Server {
    config: RwLock<Arc<Config>>,
    /// The configuration file that `config` was parsed from. It is locked from when the file is
    /// read until `config` is replaced, so that an older configuration never replaces a newer one.
    config_path: Mutex<PathBuf>,
    units: UnitStore,
    /// The cover art files as of the last load of the cache.
    covers: Mutex<Arc<CoverVersions>>,
    /// Serializes the loads of the cache.
    refreshing: Mutex<()>,
}

impl Server {
    fn new(c: Config, config_path: PathBuf) -> Server {
        Server {
            config: RwLock::new(Arc::new(c)),
            config_path: Mutex::new(config_path),
            units: UnitStore::new(),
            covers: Mutex::default(),
            refreshing: Mutex::new(()),
        }
    }

    fn config(&self) -> Arc<Config> {
        self.config.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_config(&self, config: Config) {
        *self.config.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(config);
    }

    /// Load the units from the cache, and tell the browsers what changed.
    fn refresh(&self) -> Result<(), RulesError> {
        let _refreshing = self.refreshing.lock().unwrap_or_else(PoisonError::into_inner);
        let (units, covers) = load_units(&self.config())?;
        self.units.replace(units);
        *self.covers.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(covers);
        Ok(())
    }

    /// Whether a cover art file changed since the units were loaded.
    fn covers_changed(&self) -> bool {
        let covers = self.covers.lock().unwrap_or_else(PoisonError::into_inner).clone();
        covers_changed(&covers)
    }

    /// Set an option of `[web.ui]`. The other options that were edited in the configuration file
    /// are not applied: they wait for a reload.
    fn set_ui_setting(&self, key: &str, value: &Value) -> Result<(), UiSettingError> {
        let config_path = self.config_path.lock().unwrap_or_else(PoisonError::into_inner);
        let ui = write_ui_setting(&config_path, key, value)?;
        let mut config = Config::clone(&self.config());
        config.web.ui = ui;
        self.set_config(config);
        Ok(())
    }

    /// Read the configuration file again. An invalid configuration is rejected, and the server
    /// keeps the one that it has.
    fn read_config(&self) -> Result<(), ConfigError> {
        let config_path = self.config_path.lock().unwrap_or_else(PoisonError::into_inner);
        let config = Config::parse(Some(&config_path))?;
        let current = self.config();
        if (&config.web.host, config.web.port) != (&current.web.host, current.web.port) {
            warn!("The address of the web app changed in the configuration: restart the web app to move it");
        }
        self.set_config(config);
        Ok(())
    }

    fn reload(&self) {
        if let Err(e) = self.read_config() {
            error!("Failed to reload the configuration of the web app: {e}");
            return;
        }
        info!("Reloaded the configuration of the web app");
        // The cache is derived from the configuration: drop it if the new configuration
        // invalidates it, and pick up whatever the new configuration changes in it.
        let c = self.config();
        if let Err(e) = maybe_invalidate_cache_database(&c).and_then(|()| update_cache(&c, false, false)) {
            error!("Failed to update the read cache after reloading the configuration: {e}");
        }
        if let Err(e) = self.refresh() {
            error!("Failed to load the library after reloading the configuration: {e}");
        }
    }
}

/// A connection to the read cache that tells whether the cache changed since it was last asked.
#[derive(Default)]
struct CacheWatch {
    opened: Option<OpenedCache>,
}

struct OpenedCache {
    connection: Connection,
    /// The inode of the database that the connection is open on: the cache is replaced by a new
    /// file when it is invalidated.
    inode: u64,
    /// The `data_version` that was last seen. The versions of two connections do not compare.
    version: Option<i64>,
}

impl CacheWatch {
    /// Whether another process or connection changed the cache since the last call. The first call
    /// on a database reports a change.
    fn changed(&mut self, c: &Config) -> Result<bool, CacheError> {
        let inode = fs::metadata(c.cache_database_path())?.ino();
        let opened = match self.opened.take() {
            Some(opened) if opened.inode == inode => opened,
            _ => OpenedCache {
                connection: connect(c)?,
                inode,
                version: None,
            },
        };
        // A connection that fails is dropped here, and the next call opens another one.
        let version = opened
            .connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))?;
        let changed = opened.version != Some(version);
        self.opened = Some(OpenedCache {
            version: Some(version),
            ..opened
        });
        Ok(changed)
    }
}

/// Reload the units whenever another process commits to the cache or changes a cover art file.
/// Never returns.
fn watch_cache(server: &Server) {
    let mut watch = CacheWatch::default();
    let mut covers_checked = Instant::now();
    loop {
        thread::sleep(CACHE_POLL_INTERVAL);
        let covers_changed = covers_checked.elapsed() >= COVER_POLL_INTERVAL && {
            covers_checked = Instant::now();
            server.covers_changed()
        };
        match watch.changed(&server.config()) {
            Ok(false) if !covers_changed => {}
            Ok(_) => {
                if let Err(e) = server.refresh() {
                    error!("Failed to load the library after the cache changed: {e}");
                    // Report the change again.
                    watch = CacheWatch::default();
                    thread::sleep(CACHE_RETRY_INTERVAL);
                }
            }
            // The database is missing for a moment while the cache is rebuilt.
            Err(e) => debug!("Failed to check whether the cache changed: {e}"),
        }
    }
}

/// The reason that something could not be read.
enum ReadError {
    NotFound,
    BadRequest(&'static str),
    Failed(String),
}

impl From<CacheError> for ReadError {
    fn from(e: CacheError) -> Self {
        ReadError::Failed(e.to_string())
    }
}

impl From<JoinError> for ReadError {
    fn from(e: JoinError) -> Self {
        ReadError::Failed(e.to_string())
    }
}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => ReadError::NotFound,
            _ => ReadError::Failed(e.to_string()),
        }
    }
}

impl IntoResponse for ReadError {
    fn into_response(self) -> Response {
        match self {
            ReadError::NotFound => StatusCode::NOT_FOUND.into_response(),
            ReadError::BadRequest(reason) => (StatusCode::BAD_REQUEST, reason).into_response(),
            ReadError::Failed(reason) => {
                error!("Failed to answer a request: {reason}");
                (StatusCode::INTERNAL_SERVER_ERROR, reason).into_response()
            }
        }
    }
}

impl IntoResponse for WriteError {
    fn into_response(self) -> Response {
        match self {
            WriteError::Busy => (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::RETRY_AFTER, "1")],
                Json(json!({"error": "The library is being written to. Try again."})),
            )
                .into_response(),
            WriteError::Refused(error) => {
                (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"error": error}))).into_response()
            }
        }
    }
}

#[derive(Serialize)]
struct Snapshot<'a> {
    schema: u32,
    generation: u64,
    units: Vec<&'a Unit>,
}

async fn get_snapshot(State(server): State<Arc<Server>>) -> Response {
    let library = server.units.library();
    Json(Snapshot {
        schema: SCHEMA,
        generation: library.generation,
        units: library.units.values().map(Arc::as_ref).collect(),
    })
    .into_response()
}

#[derive(Serialize)]
struct Manifest<'a> {
    schema: u32,
    generation: u64,
    /// The hash of each unit, by its kind and ID.
    units: BTreeMap<UnitKind, BTreeMap<&'a str, &'a str>>,
}

async fn get_manifest(State(server): State<Arc<Server>>) -> Response {
    let library = server.units.library();
    let mut units: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
    for (key, unit) in &library.units {
        units
            .entry(key.kind)
            .or_default()
            .insert(key.id.as_str(), unit.hash.as_str());
    }
    Json(Manifest {
        schema: SCHEMA,
        generation: library.generation,
        units,
    })
    .into_response()
}

#[derive(Deserialize)]
struct UnitsRequest {
    units: Vec<RequestedUnit>,
}

/// The key of a unit that a browser asks for. A tab that was opened on another version of the app
/// may ask for a kind of unit that this version does not have.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RequestedUnit {
    Known(UnitKey),
    Unknown { kind: String, id: String },
}

#[derive(Serialize)]
struct UnitsAnswer {
    generation: u64,
    units: Vec<Arc<Unit>>,
    /// The requested units that do not exist.
    deleted: Vec<RequestedUnit>,
}

async fn post_units(State(server): State<Arc<Server>>, Json(request): Json<UnitsRequest>) -> Json<UnitsAnswer> {
    let library = server.units.library();
    let mut answer = UnitsAnswer {
        generation: library.generation,
        units: vec![],
        deleted: vec![],
    };
    for requested in request.units {
        let found = match &requested {
            RequestedUnit::Known(key) => library.units.get(key),
            RequestedUnit::Unknown { .. } => None,
        };
        match found {
            Some(unit) => answer.units.push(unit.clone()),
            None => answer.deleted.push(requested),
        }
    }
    Json(answer)
}

async fn get_events(State(server): State<Arc<Server>>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let json_event = |event: Event, data: Value| Ok(event.data(data.to_string()));
    let changes = BroadcastStream::new(server.units.subscribe()).map(move |message| match message {
        Ok(event) => json_event(Event::default(), json!(event)),
        // The browser fell behind, so it has to compare against the manifest.
        Err(BroadcastStreamRecvError::Lagged(_)) => json_event(Event::default().event("resync"), json!({})),
    });
    let hello = json_event(
        Event::default().event("hello"),
        json!({"schema": SCHEMA, "generation": server.units.library().generation}),
    );
    Sse::new(tokio_stream::once(hello).chain(changes)).keep_alive(KeepAlive::default())
}

/// Make a write, then load what it changed and answer with it.
async fn write(
    server: Arc<Server>,
    apply: impl FnOnce(&Server) -> Result<(), WriteError> + Send + 'static,
) -> Result<Json<Changes>, WriteError> {
    let write = move || {
        let generation = server.units.library().generation;
        apply(&server)?;
        if let Err(e) = server.refresh() {
            error!("Failed to load the library after a write: {e}");
        }
        Ok(Json(server.units.changes_since(generation)))
    };
    // A write that panics is refused. The browser would send it again forever if the server failed.
    spawn_blocking(write).await?
}

async fn post_mutation(
    State(server): State<Arc<Server>>,
    Json(mutation): Json<Mutation>,
) -> Result<Json<Changes>, WriteError> {
    debug!("Write from the browser: {mutation:?}");
    write(server, move |server| apply_mutation(server, mutation)).await
}

fn cover_upload<'a>(headers: &'a HeaderMap, image: &'a [u8]) -> CoverUpload<'a> {
    CoverUpload {
        content_type: headers.get(header::CONTENT_TYPE).and_then(|x| x.to_str().ok()),
        image,
    }
}

async fn put_release_cover(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    image: Bytes,
) -> Result<Json<Changes>, WriteError> {
    write(server, move |server| {
        set_release_cover(&server.config(), &id, &cover_upload(&headers, &image))
    })
    .await
}

async fn put_playlist_cover(
    State(server): State<Arc<Server>>,
    UrlPath(name): UrlPath<String>,
    headers: HeaderMap,
    image: Bytes,
) -> Result<Json<Changes>, WriteError> {
    write(server, move |server| {
        set_playlist_cover(&server.config(), &name, &cover_upload(&headers, &image))
    })
    .await
}

async fn delete_release_cover(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Changes>, WriteError> {
    write(server, move |server| {
        apply_mutation(server, Mutation::DeleteReleaseCover { id })
    })
    .await
}

async fn delete_playlist_cover(
    State(server): State<Arc<Server>>,
    UrlPath(name): UrlPath<String>,
) -> Result<Json<Changes>, WriteError> {
    write(server, move |server| {
        apply_mutation(server, Mutation::DeletePlaylistCover { name })
    })
    .await
}

#[derive(Deserialize)]
struct CoverQuery {
    /// The width of the thumbnail to serve. The cover art itself is served without it.
    size: Option<u32>,
    /// The version of the cover art that the browser has in its unit.
    v: Option<String>,
}

/// Serve the cover art that `find` returns the path of.
async fn serve_cover(
    server: Arc<Server>,
    query: CoverQuery,
    find: impl FnOnce(&Config) -> Result<Option<PathBuf>, CacheError> + Send + 'static,
) -> Result<Response, ReadError> {
    let size = query.size;
    if size.is_some_and(|size| !THUMBNAIL_SIZES.contains(&size)) {
        return Err(ReadError::BadRequest("No thumbnails of that size"));
    }
    let read = move || {
        let c = server.config();
        let path = find(&c)?.ok_or(ReadError::NotFound)?;
        Ok::<_, ReadError>(read_cover(&c, &path, size)?)
    };
    let cover = spawn_blocking(read).await??;
    // A URL with the version of a cover art in it is never that of another cover art, so the
    // browser can keep what it gets from it forever. A URL without the version, or with the version
    // of a cover art that was replaced since, is that of whichever cover art there is, so the
    // browser must not keep it: it would show it in place of the cover arts that follow.
    let cache_control = if query.v.as_deref() == Some(cover.version.as_str()) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let headers = [
        (header::CONTENT_TYPE, cover.content_type),
        (header::CACHE_CONTROL, cache_control),
    ];
    Ok((headers, cover.image).into_response())
}

async fn get_release_cover(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<CoverQuery>,
) -> Result<Response, ReadError> {
    serve_cover(server, query, move |c| {
        Ok(get_release(c, &id)?.and_then(|release| release.cover_image_path))
    })
    .await
}

async fn get_playlist_cover(
    State(server): State<Arc<Server>>,
    UrlPath(name): UrlPath<String>,
    Query(query): Query<CoverQuery>,
) -> Result<Response, ReadError> {
    serve_cover(server, query, move |c| {
        Ok(get_playlist(c, &name)?.and_then(|playlist| playlist.cover_path))
    })
    .await
}

/// Stream the audio file of a track as it is on disk. Players seek with `Range` requests.
async fn get_track_audio(
    State(server): State<Arc<Server>>,
    UrlPath(id): UrlPath<String>,
    request: Request,
) -> Result<Response, ReadError> {
    let track = spawn_blocking(move || get_track(&server.config(), &id)).await??;
    let track = track.ok_or(ReadError::NotFound)?;
    match ServeFile::new(&track.source_path).oneshot(request).await {
        Ok(response) => Ok(response.map(Body::new)),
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
async fn get_bundle(method: Method, uri: Uri, headers: HeaderMap) -> Response {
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

/// Serve the web app until the process is signalled to stop.
///
/// `config_path` is the configuration file that `c` was parsed from. The server writes the options
/// of `[web.ui]` to it, and reads it again on SIGUSR2. The address of the server is fixed when it
/// starts.
pub fn serve_web(c: Config, config_path: PathBuf) -> Result<(), WebError> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let address = if c.web.host.contains(':') {
        format!("[{}]:{}", c.web.host, c.web.port)
    } else {
        format!("{}:{}", c.web.host, c.web.port)
    };
    let listener = runtime
        .block_on(TcpListener::bind(&address))
        .map_err(|source| WebError::Bind {
            address: address.clone(),
            source,
        })?;

    let server = Arc::new(Server::new(c, config_path));
    if let Err(e) = server.refresh() {
        error!("Failed to load the library: {e}");
    }
    let watched = server.clone();
    thread::spawn(move || watch_cache(&watched));
    // Pick up what changed in the source directory while no one was looking. The watch above sees
    // the update.
    let c = server.config();
    thread::spawn(move || {
        if let Err(e) = update_cache(&c, false, false) {
            error!("Failed to update the read cache after starting the web app: {e}");
        }
    });

    let served = runtime.block_on(async {
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut reload = signal(SignalKind::user_defined2())?;
        let app = router(server.clone());
        info!("Serving the web app at http://{address}");
        // The reloads run one after the other in a task of their own: a reload may rebuild the
        // cache, and the server keeps serving meanwhile.
        tokio::spawn(async move {
            while reload.recv().await.is_some() {
                let server = server.clone();
                if let Err(e) = spawn_blocking(move || server.reload()).await {
                    error!("Failed to reload the configuration of the web app: {e}");
                }
            }
        });
        tokio::select! {
            result = axum::serve(listener, app) => result,
            // The event streams never end, so the server does not wait for its connections.
            _ = interrupt.recv() => Ok(()),
            _ = terminate.recv() => Ok(()),
        }
    });
    Ok(served?)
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
