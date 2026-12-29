//! The cache module encapsulates the read cache and exposes handles for working with the read cache.
//! It also exposes a locking mechanism that uses the read cache for synchronization.
//!
//! The SQLite database is considered part of the cache, and so this module encapsulates the SQLite
//! database too.
//!
//! The read cache is crucial to Music. See `docs/CACHE_MAINTENANCE.md` for more information.
//!
//! We consider a few problems in the cache update, whose solutions contribute to the overall
//! complexity of the cache update sequence:
//!
//! 1. **Arbitrary renames:** Files and directories can be arbitrarily renamed in between cache
//!    scans. We solve for these renames by writing stable identifiers to disk. For performance,
//!    however, a track update ends up as a delete followed by an insert with the just-deleted ID.
//! 2. **In-progress directory creation:** We may come across a directory while it is in the process
//!    of being created. For example, due to `cp -r`. Unless forced, we skip directories that lack a
//!    `.rose.{uuid}.toml` file, yet have a release ID written in their tags.
//! 3. **Performance:** We want to minimize file accesses, so we cache heavily and batch operations
//!    together. This creates a lot of intermediate state that we accumulate throughout the cache
//!    update.
//! 4. **Duplicate IDs:** File synchronization tools can leave behind copies of datafiles, release
//!    directories, and tracks, so that multiple paths claim the same ID. The alphanumerically first
//!    path keeps the ID. We ignore the other paths and log a warning; we never delete them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use log::{debug, info, warn};
use rayon::prelude::*;
use regex::Regex;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Assign, ToSql, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

use crate::audiotags::{
    AudioFileState, AudioTags, AudioTagsError, MusicDate, MusicDateOrRange, MusicDateRange, SUPPORTED_AUDIO_EXTENSIONS,
    WrittenTrack, read_audio_file_state,
};
use crate::common::{
    Artist, ArtistMapping, VERSION, is_adjacent_file, normalize_unicode, repr_float, toml_dumps, uniq,
};
use crate::config::Config;
use crate::genre_hierarchy::{TRANSITIVE_CHILD_GENRES, transitive_child_genres, transitive_parent_genres};
use crate::templates::artistsfmt;

/// The schema of the read cache. The Python package reads the same file.
pub const CACHE_SCHEMA: &str = include_str!("cache.sql");

#[derive(Debug)]
pub enum CacheError {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    AudioTags(AudioTagsError),
    /// A datafile, collage, or playlist does not have the contents that we expect.
    Decode(String),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::AudioTags(e) => e.fmt(f),
            Self::Decode(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for CacheError {}

impl From<rusqlite::Error> for CacheError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

impl From<io::Error> for CacheError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<AudioTagsError> for CacheError {
    fn from(e: AudioTagsError) -> Self {
        Self::AudioTags(e)
    }
}

type Result<T> = std::result::Result<T, CacheError>;

pub fn connect(c: &Config) -> Result<Connection> {
    connect_to(&c.cache_database_path())
}

fn connect_to(cache_database_path: &Path) -> Result<Connection> {
    let conn = Connection::open(cache_database_path)?;
    conn.busy_timeout(Duration::from_secs(15))?;
    // The cache is derived from the source files, so we trade its durability on a power loss for
    // fewer fsyncs. We also keep the temporary files of SQLite in memory: a large update otherwise
    // spills its statement journal to disk.
    conn.execute_batch(
        "
        PRAGMA foreign_keys=ON;
        PRAGMA journal_mode=WAL;
        PRAGMA synchronous=NORMAL;
        PRAGMA temp_store=MEMORY;
        PRAGMA cache_size=-65536;
        ",
    )?;
    conn.set_prepared_statement_cache_capacity(64);
    // The `rarray` table-valued function, which we bind lists of IDs with. See `array`.
    rusqlite::vtab::array::load_module(&conn)?;
    // The function that the full text search index of the rules engine is written with. That
    // cool section breaker shuriken character is our multi-value delimiter and how we force-match
    // strict prefix/suffix.
    conn.create_scalar_function(
        "process_string_for_fts",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(match ctx.get_raw(0) {
                ValueRef::Text(x) => Value::Text(process_string_for_fts(&String::from_utf8_lossy(x))),
                ValueRef::Integer(x) if x != 0 => Value::Text(process_string_for_fts(&x.to_string())),
                ValueRef::Real(x) if x != 0.0 => Value::Text(process_string_for_fts(&repr_float(x))),
                ValueRef::Null => Value::Null,
                ValueRef::Integer(x) => Value::Integer(x),
                ValueRef::Real(x) => Value::Real(x),
                ValueRef::Blob(x) => Value::Blob(x.to_vec()),
            })
        },
    )?;
    Ok(conn)
}

/// Bind a list of values to one parameter, which the query reads with `IN rarray(?)`. A library
/// has more releases and tracks than SQLite has parameters for, so a list is never expanded into
/// A query argument of a query that is assembled at runtime. The list of an `rarray(?)` parameter
/// is bound by value, so the arguments cannot be boxed `ToSql` trait objects.
enum Arg {
    Text(String),
    Bool(bool),
    List(Rc<Vec<Value>>),
}

impl From<String> for Arg {
    fn from(x: String) -> Self {
        Self::Text(x)
    }
}

impl From<bool> for Arg {
    fn from(x: bool) -> Self {
        Self::Bool(x)
    }
}

impl From<Rc<Vec<Value>>> for Arg {
    fn from(x: Rc<Vec<Value>>) -> Self {
        Self::List(x)
    }
}

impl ToSql for Arg {
    fn to_sql(&self, a: Assign) -> rusqlite::Result<()> {
        match self {
            Self::Text(x) => x.to_sql(a),
            Self::Bool(x) => x.to_sql(a),
            Self::List(x) => Rc::clone(x).into_sql(a),
        }
    }
}

/// one parameter per value.
fn array<S: AsRef<str>>(xs: impl IntoIterator<Item = S>) -> Rc<Vec<Value>> {
    Rc::new(xs.into_iter().map(|x| Value::Text(x.as_ref().to_owned())).collect())
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A path without its symlinks, or as is if it does not exist.
fn resolve(p: &Path) -> PathBuf {
    fs::canonicalize(p)
        .or_else(|_| std::path::absolute(p))
        .unwrap_or_else(|_| p.to_owned())
}

/// The file extension in lowercase, with its leading dot.
fn suffix_lower(p: &Path) -> String {
    p.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

fn is_audio_file(p: &Path) -> bool {
    SUPPORTED_AUDIO_EXTENSIONS.contains(&suffix_lower(p).as_str())
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The modification time of a file as the cache stores it: in seconds, formatted the way that
/// Python formats `os.stat(p).st_mtime`. Caches written by either implementation then agree on
/// whether a file has changed.
fn mtime_of(p: &Path) -> io::Result<String> {
    let metadata = fs::metadata(p)?;
    Ok(repr_float(
        metadata.mtime() as f64 + 1e-9 * metadata.mtime_nsec() as f64,
    ))
}

fn now_iso8601() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Encode a string as JSON the way that Python's `json.dumps` does, which escapes non-ASCII.
fn json_string(x: &str) -> String {
    let mut out = String::from("\"");
    for c in x.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

fn json_string_array(xs: &[String]) -> String {
    format!("[{}]", xs.iter().map(|x| json_string(x)).collect::<Vec<_>>().join(", "))
}

/// The hash of the configuration fields that the contents of the cache depend on.
pub(crate) fn config_hash(c: &Config) -> String {
    // Hash a subset of the config fields to use as the cache hash, which invalidates the cache on
    // change. These are the fields that affect cache population. Invalidating the cache on config
    // change ensures that the cache is consistent with the config.
    //
    // This is the JSON that the Python implementation hashes, so that the two implementations do
    // not invalidate each other's caches.
    let config_hash_fields = format!(
        "{{\"music_source_dir\": {}, \"cache_dir\": {}, \"cover_art_stems\": {}, \"valid_art_exts\": {}, \
         \"ignore_release_directories\": {}, \"write_parent_genres\": {}}}",
        json_string(&path_str(&c.music_source_dir)),
        json_string(&path_str(&c.cache_dir)),
        json_string_array(&c.cover_art_stems),
        json_string_array(&c.valid_art_exts),
        json_string_array(&c.ignore_release_directories),
        // Whether flushing a track's tags would change the file depends on this.
        c.write_parent_genres,
    );
    sha256_hex(config_hash_fields.as_bytes())
}

/// "Migrate" the database. If the schema in the database does not match that on disk, then nuke the
/// database and recreate it from scratch. Otherwise, no op.
///
/// We can do this because the database is just a read cache. It is not source-of-truth for any of
/// its own data.
pub fn maybe_invalidate_cache_database(c: &Config) -> Result<()> {
    let schema_hash = sha256_hex(CACHE_SCHEMA.as_bytes());

    let config_hash = config_hash(c);

    debug!("beginning database migration process via cache invalidation schema hashes");
    debug!(
        "calculated cache invalidation schema hashes as schema_hash={schema_hash:?} and config_hash={config_hash:?}"
    );

    {
        let conn = connect(c)?;
        let has_schema_hash: bool = conn.query_row(
            "
            SELECT EXISTS(
                SELECT * FROM sqlite_master
                WHERE type = 'table' AND name = '_schema_hash'
            )
            ",
            [],
            |row| row.get(0),
        )?;
        if has_schema_hash {
            let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT schema_hash, config_hash, version FROM _schema_hash",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if let Some((db_schema_hash, db_config_hash, db_version)) = row {
                debug!(
                    "current cache database has hashes schema_hash={db_schema_hash:?} and config_hash={db_config_hash:?}"
                );
                if db_schema_hash.as_deref() == Some(&schema_hash)
                    && db_config_hash.as_deref() == Some(&config_hash)
                    && db_version.as_deref() == Some(VERSION)
                {
                    debug!("cache invalidation schema hashes match database, ending database migration process");
                    // Everything matches! Exit!
                    return Ok(());
                }
            }
        }
    }

    info!("schema and config hashes do not match cache database, clearing cache database and re-migrating");
    match fs::remove_file(c.cache_database_path()) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let conn = connect(c)?;
    conn.execute_batch(CACHE_SCHEMA)?;
    conn.execute_batch(
        "
        CREATE TABLE _schema_hash (
            schema_hash TEXT
          , config_hash TEXT
          , version TEXT
          , PRIMARY KEY (schema_hash, config_hash, version)
        )
        ",
    )?;
    conn.execute(
        "INSERT INTO _schema_hash (schema_hash, config_hash, version) VALUES (?1, ?2, ?3)",
        params![schema_hash, config_hash, VERSION],
    )?;
    Ok(())
}

/// The write lock of a library, held until it is dropped.
///
/// Writes are rare and short next to reads, so one lock covers the whole library: a workload (a
/// command, a batch of the watcher, a write through the virtual filesystem) takes it once and
/// does all of its writes to the source files and to the read cache under it. The lock is a
/// `flock` on a file in the cache directory, so that the kernel releases it when its holder
/// exits, however it exits.
///
/// The lock is reentrant in the thread that holds it, so that a function which takes it can call
/// another one that does. Other threads of the process wait for it like other processes do.
#[derive(Debug)]
pub struct WriteLock {
    path: PathBuf,
}

struct HeldWriteLock {
    owner: ThreadId,
    depth: usize,
    // Closing the file releases the flock.
    _file: File,
}

static HELD_WRITE_LOCKS: Mutex<Option<HashMap<PathBuf, HeldWriteLock>>> = Mutex::new(None);

fn held_write_locks() -> MutexGuard<'static, Option<HashMap<PathBuf, HeldWriteLock>>> {
    HELD_WRITE_LOCKS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        let mut held = held_write_locks();
        let Some(locks) = held.as_mut() else { return };
        if let Some(lock) = locks.get_mut(&self.path) {
            lock.depth -= 1;
            if lock.depth == 0 {
                debug!("Releasing the write lock {}", self.path.display());
                locks.remove(&self.path);
            }
        }
    }
}

/// Take the write lock of the library, waiting for its current holder to release it.
pub fn write_lock(c: &Config) -> Result<WriteLock> {
    Ok(acquire_write_lock(c, None)?.expect("waits for the lock without a deadline"))
}

/// Take the write lock of the library if its holder releases it within `timeout`. A frontend that
/// answers a person uses this to tell them that the library is busy, instead of leaving them
/// waiting behind a long write.
pub fn try_write_lock(c: &Config, timeout: Duration) -> Result<Option<WriteLock>> {
    acquire_write_lock(c, Some(Instant::now() + timeout))
}

fn acquire_write_lock(c: &Config, deadline: Option<Instant>) -> Result<Option<WriteLock>> {
    let path = c.cache_dir.join("write.lock");
    let me = thread::current().id();
    if let Some(lock) = held_write_locks().as_mut().and_then(|locks| locks.get_mut(&path))
        && lock.owner == me
    {
        lock.depth += 1;
        return Ok(Some(WriteLock { path }));
    }
    // Every acquisition opens the file anew, so the flock also excludes the other threads of this
    // process. We wait for it without holding the table of held locks.
    fs::create_dir_all(&c.cache_dir)?;
    let file = File::options().create(true).truncate(false).write(true).open(&path)?;
    debug!("Waiting for the write lock {}", path.display());
    match deadline {
        None => file.lock()?,
        Some(deadline) => loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        },
    }
    debug!("Acquired the write lock {}", path.display());
    held_write_locks().get_or_insert_default().insert(
        path.clone(),
        HeldWriteLock {
            owner: me,
            depth: 1,
            _file: file,
        },
    );
    Ok(Some(WriteLock { path }))
}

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
    pub recordingdate: Option<MusicDateOrRange>,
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

fn optional_text(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<String>> {
    row.get(column)
}

/// Read a column that holds a path, where an empty value means that there is no path.
fn optional_path(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<PathBuf>> {
    Ok(optional_text(row, column)?.filter(|x| !x.is_empty()).map(PathBuf::from))
}

fn cached_release_from_view(c: &Config, row: &Row<'_>, aliases: bool) -> rusqlite::Result<Release> {
    let genres = split(&row.get::<_, String>("genres")?);
    let secondary_genres = split(&row.get::<_, String>("secondary_genres")?);
    Ok(Release {
        id: row.get("id")?,
        source_path: PathBuf::from(row.get::<_, String>("source_path")?),
        cover_image_path: optional_path(row, "cover_image_path")?,
        added_at: row.get("added_at")?,
        datafile_mtime: row.get("datafile_mtime")?,
        releasetitle: row.get("releasetitle")?,
        releasetype: row.get("releasetype")?,
        releasedate: optional_text(row, "releasedate")?.and_then(|x| MusicDate::parse(&x)),
        originaldate: optional_text(row, "originaldate")?.and_then(|x| MusicDate::parse(&x)),
        compositiondate: optional_text(row, "compositiondate")?.and_then(|x| MusicDateRange::parse(&x)),
        recordingdate: optional_text(row, "recordingdate")?.and_then(|x| MusicDateRange::parse(&x)),
        edition: row.get("edition")?,
        catalognumber: row.get("catalognumber")?,
        media: row.get("media")?,
        new: row.get("new")?,
        favorite: row.get("favorite")?,
        rating: row.get("rating")?,
        disctotal: row.get("disctotal")?,
        parent_genres: get_parent_genres(&genres),
        parent_secondary_genres: get_parent_genres(&secondary_genres),
        genres,
        secondary_genres,
        descriptors: split(&row.get::<_, String>("descriptors")?),
        labels: split(&row.get::<_, String>("labels")?),
        releaseartists: unpack_artists(
            c,
            &row.get::<_, String>("releaseartist_names")?,
            &row.get::<_, String>("releaseartist_roles")?,
            aliases,
        ),
        metahash: row.get("metahash")?,
    })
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

fn cached_track_from_view(c: &Config, row: &Row<'_>, release: Arc<Release>, aliases: bool) -> rusqlite::Result<Track> {
    Ok(Track {
        id: row.get("id")?,
        source_path: PathBuf::from(row.get::<_, String>("source_path")?),
        source_mtime: row.get("source_mtime")?,
        tracktitle: row.get("tracktitle")?,
        tracknumber: row.get("tracknumber")?,
        tracktotal: row.get("tracktotal")?,
        discnumber: row.get("discnumber")?,
        duration_seconds: row.get("duration_seconds")?,
        trackartists: unpack_artists(
            c,
            &row.get::<_, String>("trackartist_names")?,
            &row.get::<_, String>("trackartist_roles")?,
            aliases,
        ),
        metahash: row.get("metahash")?,
        release,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collage {
    pub name: String,
    pub source_mtime: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub name: String,
    pub source_mtime: String,
    pub cover_path: Option<PathBuf>,
}

/// The state of a release that is not in its tags, which is stored in the `.rose.{uuid}.toml`
/// datafile of the release directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDataFile {
    pub new: bool,
    pub favorite: bool,
    pub rating: Option<i64>,
    /// ISO8601 timestamp.
    pub added_at: String,
}

impl Default for StoredDataFile {
    fn default() -> Self {
        Self {
            new: true,
            favorite: false,
            rating: None,
            added_at: now_iso8601(),
        }
    }
}

/// Whether Python considers a TOML value to be true.
fn toml_truthy(x: &toml::Value) -> bool {
    match x {
        toml::Value::Boolean(b) => *b,
        toml::Value::Integer(i) => *i != 0,
        toml::Value::Float(f) => *f != 0.0,
        toml::Value::String(s) => !s.is_empty(),
        toml::Value::Array(xs) => !xs.is_empty(),
        toml::Value::Table(t) => !t.is_empty(),
        toml::Value::Datetime(_) => true,
    }
}

impl StoredDataFile {
    /// Serialize to a table suitable for TOML writing. Uses -1 for unset rating since TOML has no
    /// null.
    pub fn serialize(&self) -> toml::Table {
        let mut table = toml::Table::new();
        table.insert("new".to_owned(), self.new.into());
        table.insert("favorite".to_owned(), self.favorite.into());
        table.insert("rating".to_owned(), self.rating.unwrap_or(-1).into());
        table.insert("added_at".to_owned(), self.added_at.clone().into());
        table
    }

    /// Parse a StoredDataFile from a TOML table. Converts -1 rating to None.
    pub fn parse(data: &toml::Table) -> Result<StoredDataFile> {
        let rating = match data.get("rating") {
            None => -1,
            Some(toml::Value::Integer(i)) => *i,
            Some(toml::Value::Float(f)) => *f as i64,
            Some(toml::Value::Boolean(b)) => i64::from(*b),
            Some(toml::Value::String(s)) => crate::common::parse_int(crate::common::strip(s))
                .ok_or_else(|| CacheError::Decode(format!("Invalid rating in datafile: {s}")))?,
            Some(x) => return Err(CacheError::Decode(format!("Invalid rating in datafile: {x}"))),
        };
        Ok(StoredDataFile {
            new: data.get("new").is_none_or(toml_truthy),
            favorite: data.get("favorite").is_some_and(toml_truthy),
            rating: (rating != -1).then_some(rating),
            added_at: match data.get("added_at") {
                None => now_iso8601(),
                Some(toml::Value::String(s)) => s.clone(),
                Some(toml::Value::Datetime(d)) => python_datetime_str(d),
                Some(x) => x.to_string(),
            },
        })
    }
}

/// Format a TOML date and time as Python formats the `datetime` that it parses it into, which is
/// what the datafiles that have a bare `added_at` were read as.
fn python_datetime_str(d: &toml::value::Datetime) -> String {
    let mut out = String::new();
    if let Some(date) = d.date {
        out += &format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    }
    if let Some(time) = d.time {
        if d.date.is_some() {
            out.push(' ');
        }
        out += &format!("{:02}:{:02}:{:02}", time.hour, time.minute, time.second.unwrap_or(0));
        let microsecond = time.nanosecond.unwrap_or(0) / 1000;
        if microsecond != 0 {
            out += &format!(".{microsecond:06}");
        }
    }
    match d.offset {
        None => {}
        Some(toml::value::Offset::Z) => out += "+00:00",
        Some(toml::value::Offset::Custom { minutes }) => {
            let sign = if minutes < 0 { '-' } else { '+' };
            out += &format!("{sign}{:02}:{:02}", minutes.abs() / 60, minutes.abs() % 60);
        }
    }
    out
}

pub static STORED_DATA_FILE_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.rose\.([^.]+)\.toml$").unwrap());

/// Return the datafile of a release directory. If the directory has multiple datafiles, the
/// alphanumerically first one is the release's datafile; the cache update ignores the others.
pub fn find_release_datafile(release_dir: &Path) -> io::Result<Option<PathBuf>> {
    let mut datafile: Option<PathBuf> = None;
    for entry in fs::read_dir(release_dir)? {
        let path = entry?.path();
        if STORED_DATA_FILE_REGEX.is_match(&file_name(&path)) && datafile.as_ref().is_none_or(|d| path < *d) {
            datafile = Some(path);
        }
    }
    Ok(datafile)
}

/// When multiple paths on disk claim the same ID, the alphanumerically first path keeps the ID and
/// the others are ignored. `holder` is the path that the ID is currently assigned to. The caller
/// checks that the holder still claims the ID, and only if this returns true, as that check reads
/// the disk.
fn loses_duplicate_id(candidate: &Path, holder: &Path) -> bool {
    holder < candidate
}

/// Whether the release directory still claims the release ID with the datafile it is read by.
fn release_dir_has_id(release_dir: &Path, release_id: &str) -> bool {
    match find_release_datafile(release_dir) {
        Ok(Some(datafile)) => file_name(&datafile) == format!(".rose.{release_id}.toml"),
        _ => false,
    }
}

/// Whether the track file still claims the track ID in its tags.
fn track_file_has_id(track_path: &Path, track_id: &str) -> bool {
    AudioTags::from_file(track_path).is_ok_and(|tags| tags.id.as_deref() == Some(track_id))
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Computes the metahash of a release or track: a hash of all of its fields, which can be used as
/// a performant cache key. The fields are hashed in alphabetical order, each in the format that
/// Python's `str` prints it in, so that both implementations compute the same hashes.
struct MetaHasher(Sha256);

impl MetaHasher {
    fn text(&mut self, x: &str) {
        self.0.update(x.as_bytes());
    }

    fn optional_text(&mut self, x: Option<&str>) {
        self.text(x.unwrap_or("None"));
    }

    fn boolean(&mut self, x: bool) {
        self.text(if x { "True" } else { "False" });
    }

    fn list(&mut self, xs: &[String]) {
        for x in xs {
            self.text(x);
        }
    }

    fn date(&mut self, x: MusicDate) {
        self.optional_text(x.day.map(|d| d.to_string()).as_deref());
        self.optional_text(x.month.map(|m| m.to_string()).as_deref());
        self.text(&x.year.to_string());
    }

    fn optional_date(&mut self, x: Option<MusicDate>) {
        match x {
            Some(x) => self.date(x),
            None => self.text("None"),
        }
    }

    fn optional_date_or_range(&mut self, x: Option<MusicDateOrRange>) {
        match x {
            Some(MusicDateOrRange::Date(date)) => self.date(date),
            Some(MusicDateOrRange::Range(range)) => {
                self.date(range.end);
                self.date(range.start);
            }
            None => self.text("None"),
        }
    }

    fn artists(&mut self, x: &ArtistMapping) {
        for role in [
            &x.composer,
            &x.conductor,
            &x.djmixer,
            &x.guest,
            &x.main,
            &x.producer,
            &x.remixer,
        ] {
            for artist in role {
                self.boolean(artist.alias);
                self.text(&artist.name);
            }
        }
    }

    fn release(&mut self, x: &Release) {
        self.text(&x.added_at);
        self.optional_text(x.catalognumber.as_deref());
        self.optional_date_or_range(x.compositiondate);
        self.optional_text(x.cover_image_path.as_deref().map(path_str).as_deref());
        self.text(&x.datafile_mtime);
        self.list(&x.descriptors);
        self.text(&x.disctotal.to_string());
        self.optional_text(x.edition.as_deref());
        self.boolean(x.favorite);
        self.list(&x.genres);
        self.text(&x.id);
        self.list(&x.labels);
        self.optional_text(x.media.as_deref());
        self.text(&x.metahash);
        self.boolean(x.new);
        self.optional_date(x.originaldate);
        self.list(&x.parent_genres);
        self.list(&x.parent_secondary_genres);
        self.optional_text(x.rating.map(|r| r.to_string()).as_deref());
        self.optional_date_or_range(x.recordingdate);
        self.artists(&x.releaseartists);
        self.optional_date(x.releasedate);
        self.text(&x.releasetitle);
        self.text(&x.releasetype);
        self.list(&x.secondary_genres);
        self.text(&path_str(&x.source_path));
    }

    fn finish(self) -> String {
        self.0.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn sha256_release(release: &Release) -> String {
    let mut hasher = MetaHasher(Sha256::new());
    hasher.release(release);
    hasher.finish()
}

fn sha256_track(track: &ScannedTrack, release: &Release) -> String {
    let mut hasher = MetaHasher(Sha256::new());
    hasher.text(&track.discnumber);
    hasher.text(&track.duration_seconds.to_string());
    hasher.text(&track.id);
    hasher.text(&track.metahash);
    hasher.release(release);
    hasher.text(&track.source_mtime);
    hasher.text(&path_str(&track.source_path));
    hasher.artists(&track.trackartists);
    hasher.text(&track.tracknumber);
    hasher.text(&track.tracktitle);
    hasher.text(&track.tracktotal.to_string());
    hasher.finish()
}

/// Update the read cache to match the data for all releases in the music source directory. Delete
/// any cached releases that are no longer present on disk.
///
/// `force_parallel` shards the releases across threads no matter how few there are, for testing.
pub fn update_cache(c: &Config, force: bool, force_parallel: bool) -> Result<()> {
    let _lock = write_lock(c)?;
    update_cache_for_releases(c, None, force, force_parallel)?;
    update_cache_evict_nonexistent_releases(c)?;
    update_cache_for_collages(c, None, force)?;
    update_cache_evict_nonexistent_collages(c)?;
    update_cache_for_playlists(c, None, force)?;
    update_cache_evict_nonexistent_playlists(c)
}

/// The paths of the directories in a directory.
fn subdirectories(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = vec![];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

pub fn update_cache_evict_nonexistent_releases(c: &Config) -> Result<()> {
    let _lock = write_lock(c)?;
    debug!("Evicting cached releases that are not on disk");
    let dirs = subdirectories(&c.music_source_dir)?;
    let conn = connect(c)?;
    let mut stmt = conn.prepare(
        "
        DELETE FROM releases
        WHERE source_path NOT IN rarray(?1)
        RETURNING source_path
        ",
    )?;
    let evicted = stmt.query_map([array(dirs.iter().map(|d| path_str(&resolve(d))))], |row| {
        row.get::<_, String>(0)
    })?;
    for source_path in evicted {
        info!("Evicted missing release {} from cache", source_path?);
    }
    Ok(())
}

/// Update the read cache to match the data for any passed-in releases. Pass None to update all
/// releases. If a directory lacks a .rose.{uuid}.toml datafile, create the datafile for the release
/// and set it to the initial state.
///
/// This is a hot path and is thus performance-optimized. The bottleneck is disk accesses, so we
/// structure this function in order to minimize them. We solely read files that have changed since
/// last run and batch writes together. We trade higher memory for reduced disk accesses.
/// Concretely, we:
///
/// 1. Fetch the previous caches of the releases with one query per batch of releases.
/// 2. Skip reading a file's data if the mtime has not changed since the previous cache update.
/// 3. Only execute a SQLite upsert if the read data differs from the previous caches.
///
/// The releases of a large update are scanned in parallel, on the threads of the global Rayon
/// pool. The scans do not write to the cache. They send the updates that they compute to this
/// thread, which is the only writer and commits the updates of many releases per transaction.
pub fn update_cache_for_releases(
    c: &Config,
    release_dirs: Option<&[PathBuf]>,
    force: bool,
    force_parallel: bool,
) -> Result<()> {
    update_releases(c, release_dirs, force, force_parallel, &HashMap::new())
}

/// Update the read cache for tracks whose tags we have just written. The cache takes the tags of
/// a written track from the write instead of reading the file again. Everything else about the
/// releases of the tracks is updated as `update_cache_for_releases` updates it, so the cache ends
/// up as a scan of the releases would leave it.
pub fn apply_written_tracks(c: &Config, written: Vec<WrittenTrack>) -> Result<()> {
    if written.is_empty() {
        return Ok(());
    }
    // The release of a track is the directory in the source directory that the track is in.
    let source_dir = resolve(&c.music_source_dir);
    let release_dirs: Vec<PathBuf> = uniq(
        written
            .iter()
            .filter_map(|w| {
                let path = resolve(&w.path);
                let name = path.strip_prefix(&source_dir).ok()?.components().next()?;
                Some(source_dir.join(name))
            })
            .collect::<Vec<_>>(),
    );
    update_releases_of_written_tracks(c, &release_dirs, written)
}

/// `apply_written_tracks`, for a caller that knows the releases to update. They can include
/// releases that have no written tracks.
pub(crate) fn update_releases_of_written_tracks(
    c: &Config,
    release_dirs: &[PathBuf],
    written: Vec<WrittenTrack>,
) -> Result<()> {
    if release_dirs.is_empty() {
        return Ok(());
    }
    let written: HashMap<PathBuf, WrittenTrack> = written.into_iter().map(|w| (w.path.clone(), w)).collect();
    update_releases(c, Some(release_dirs), false, false, &written)
}

/// Size the global Rayon pool, which the cache update and the tag writes run on, to `max_proc`.
/// The pool is sized once per process: the first config that is used wins.
pub(crate) fn init_thread_pool(c: &Config) {
    // The only error is that the pool already exists.
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(c.max_proc.max(1))
        .build_global();
}

/// The number of releases that one task of a parallel update scans. The tasks are small so that
/// the threads stay evenly loaded, and large enough to share the query for the previous caches.
const SCAN_BATCH_SIZE: usize = 32;
/// The number of upserted rows after which the writer commits.
const COMMIT_BATCH_SIZE: usize = 8192;

fn update_releases(
    c: &Config,
    release_dirs: Option<&[PathBuf]>,
    force: bool,
    force_parallel: bool,
    written: &HashMap<PathBuf, WrittenTrack>,
) -> Result<()> {
    let _lock = write_lock(c)?;
    let release_dirs: Vec<PathBuf> = match release_dirs {
        Some(dirs) if !dirs.is_empty() => dirs.to_vec(),
        _ => subdirectories(&c.music_source_dir)?,
    };
    let release_dirs: Vec<PathBuf> = release_dirs
        .into_iter()
        .filter(|d| {
            let name = file_name(d);
            name != "!collages" && name != "!playlists" && !c.ignore_release_directories.contains(&name)
        })
        .collect();
    if release_dirs.is_empty() {
        debug!("No-Op: No whitelisted releases passed into update_cache_for_releases");
        return Ok(());
    }
    debug!("Refreshing the read cache for {} releases", release_dirs.len());
    if release_dirs.len() < 10 {
        let names: Vec<String> = release_dirs.iter().map(|d| file_name(d)).collect();
        debug!("Refreshing cached data for {}", names.join(", "));
    }

    let conn = connect(c)?;
    let mut writer = ReleaseWriter {
        conn: &conn,
        in_transaction: false,
        uncommitted: 0,
        update_collages: vec![],
        update_playlists: vec![],
    };
    // If the number of releases changed is less than 50; do not bother with all that parallelism
    // gunk: instead, scan them in this thread.
    //
    // This has an added benefit of not spawning threads from the virtual filesystem and watchdog
    // processes, as those processes always update the cache for one release at a time.
    if !force_parallel && release_dirs.len() < 50 {
        debug!(
            "Scanning releases in same thread because len(release_dirs)={} < 50",
            release_dirs.len()
        );
        writer.write(scan_releases(c, &release_dirs, force, written)?)?;
    } else {
        init_thread_pool(c);
        // The channel is bounded so that the scans wait for the writer instead of piling their
        // updates up in memory.
        let (sender, receiver) = mpsc::sync_channel::<ReleaseUpdates>(4 * c.max_proc.max(1));
        let release_dirs = &release_dirs;
        thread::scope(|scope| -> Result<()> {
            let scanner = scope.spawn(move || {
                release_dirs
                    .par_chunks(SCAN_BATCH_SIZE)
                    .try_for_each_with(sender, |sender, batch| -> Result<()> {
                        let updates = scan_releases(c, batch, force, written)?;
                        // The writer hangs up when it fails. We stop, and it reports the failure.
                        sender
                            .send(updates)
                            .map_err(|_| CacheError::Io(io::Error::other("the cache writer stopped")))
                    })
            });
            let mut written = Ok(());
            for updates in &receiver {
                written = writer.write(updates);
                if written.is_err() {
                    break;
                }
            }
            drop(receiver);
            let scanned = scanner.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            written.and(scanned)
        })?;
    }
    let (update_collages, update_playlists) = writer.finish()?;
    drop(conn);

    if !update_collages.is_empty() {
        update_cache_for_collages(c, Some(&update_collages), true)?;
    }
    if !update_playlists.is_empty() {
        update_cache_for_playlists(c, Some(&update_playlists), true)?;
    }
    Ok(())
}

/// The writer of a release update: the one connection that the updates of all of the scanned
/// releases are written through.
struct ReleaseWriter<'a> {
    conn: &'a Connection,
    in_transaction: bool,
    uncommitted: usize,
    // The collages and playlists that contain an updated release or track. We refresh their
    // descriptions once, after all of the releases are written.
    update_collages: Vec<String>,
    update_playlists: Vec<String>,
}

impl ReleaseWriter<'_> {
    fn write(&mut self, updates: ReleaseUpdates) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        if !self.in_transaction {
            self.conn.execute_batch("BEGIN IMMEDIATE")?;
            self.in_transaction = true;
        }
        self.uncommitted += updates.releases.len() + updates.tracks.len();
        let (collages, playlists) = execute_release_updates(self.conn, updates)?;
        self.update_collages.extend(collages);
        self.update_playlists.extend(playlists);
        if self.uncommitted >= COMMIT_BATCH_SIZE {
            self.commit()?;
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<()> {
        if self.in_transaction {
            self.conn.execute_batch("COMMIT")?;
            self.in_transaction = false;
            self.uncommitted = 0;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(Vec<String>, Vec<String>)> {
        self.commit()?;
        Ok((uniq(self.update_collages), uniq(self.update_playlists)))
    }
}

/// List the files in a directory tree. Symlinks to directories are not followed.
fn walk_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            files.push(path);
        } else if !entry.file_type().is_ok_and(|t| t.is_symlink()) {
            walk_files(&path, files);
        }
    }
}

/// A track as the cache update reads it from the cache or from the tags. Its release is kept apart
/// from it, because the release is still being updated while its tracks are read.
#[derive(Debug, Clone)]
struct ScannedTrack {
    id: String,
    source_path: PathBuf,
    source_mtime: String,
    tracktitle: String,
    tracknumber: String,
    tracktotal: i64,
    discnumber: String,
    duration_seconds: i64,
    trackartists: ArtistMapping,
    metahash: String,
}

struct TrackUpsert {
    track: ScannedTrack,
    /// Whether the fields of the track that the rules engine searches changed.
    search_dirty: bool,
    release_id: String,
    needs_tag_flush: bool,
    has_embedded_art: bool,
    metahash: String,
}

struct ReleaseUpsert {
    release: Release,
    metahash: String,
    /// Whether the fields of the release that the rules engine searches changed.
    search_dirty: bool,
}

/// The updates to the cache that a scan of releases computed.
#[derive(Default)]
struct ReleaseUpdates {
    delete_source_paths: Vec<String>,
    unknown_cached_tracks: Vec<(String, Vec<String>)>,
    releases: Vec<ReleaseUpsert>,
    tracks: Vec<TrackUpsert>,
}

impl ReleaseUpdates {
    fn is_empty(&self) -> bool {
        self.delete_source_paths.is_empty()
            && self.unknown_cached_tracks.is_empty()
            && self.releases.is_empty()
            && self.tracks.is_empty()
    }
}

/// Whether the fields of a release that the rules engine searches are the same in `a` and `b`.
fn release_search_fields_eq(a: &Release, b: &Release) -> bool {
    a.releasetitle == b.releasetitle
        && a.releasetype == b.releasetype
        && a.releasedate == b.releasedate
        && a.originaldate == b.originaldate
        && a.compositiondate == b.compositiondate
        && a.recordingdate == b.recordingdate
        && a.edition == b.edition
        && a.catalognumber == b.catalognumber
        && a.media == b.media
        && a.disctotal == b.disctotal
        && a.genres == b.genres
        && a.secondary_genres == b.secondary_genres
        && a.descriptors == b.descriptors
        && a.labels == b.labels
        && a.releaseartists == b.releaseartists
        && a.new == b.new
        && a.favorite == b.favorite
        && a.rating == b.rating
}

fn track_search_fields_eq(a: &ScannedTrack, b: &ScannedTrack) -> bool {
    a.id == b.id
        && a.tracktitle == b.tracktitle
        && a.tracknumber == b.tracknumber
        && a.tracktotal == b.tracktotal
        && a.discnumber == b.discnumber
        && a.trackartists == b.trackartists
}

/// Scan release directories and compute the updates that bring the cache up to date with them.
/// The scan reads the cache but does not write to it, so that scans can run in parallel. It does
/// write the IDs of new releases and tracks to the source files.
///
/// The tags of the tracks in `written` are taken from it instead of from their files.
fn scan_releases(
    c: &Config,
    release_dirs: &[PathBuf],
    force: bool,
    written: &HashMap<PathBuf, WrittenTrack>,
) -> Result<ReleaseUpdates> {
    // First, call readdir on every release directory. We store the results as tuples of
    // (source path, release ID if exists, filenames).
    let dir_scan_start = Instant::now();
    let mut dir_tree: Vec<(PathBuf, Option<String>, Vec<PathBuf>)> = vec![];
    for rd in release_dirs {
        if !rd.is_dir() {
            debug!("Skipping scanning {} because it is not a directory", rd.display());
            continue;
        }
        let mut files: Vec<PathBuf> = vec![];
        walk_files(rd, &mut files);
        // Force a deterministic file sort order.
        files.sort();
        // If the directory has multiple datafiles, the alphanumerically first one wins. Datafiles
        // at the root of the release directory precede nested ones.
        let mut datafiles: Vec<&PathBuf> = files
            .iter()
            .filter(|f| STORED_DATA_FILE_REGEX.is_match(&file_name(f)))
            .collect();
        datafiles.sort_by_key(|d| (d.components().count(), *d));
        let mut release_id = None;
        if let Some(datafile) = datafiles.first() {
            let name = file_name(datafile);
            release_id = STORED_DATA_FILE_REGEX.captures(&name).map(|m| m[1].to_owned());
            if datafiles.len() > 1 {
                let ignored: Vec<String> = datafiles[1..].iter().map(|d| file_name(d)).collect();
                warn!(
                    "Release {} has multiple datafiles: using {name} and ignoring {}",
                    rd.display(),
                    ignored.join(", ")
                );
            }
        }
        dir_tree.push((resolve(rd), release_id, files));
    }
    // If multiple directories have the same release ID, the alphanumerically first directory wins.
    // We process the directories in sorted order so that the first path to claim an ID keeps it.
    dir_tree.sort_by(|a, b| a.0.cmp(&b.0));
    let mut release_dirs_by_id: HashMap<String, PathBuf> = HashMap::new();
    dir_tree.retain(|(source_path, release_id, files)| {
        if let Some(release_id) = release_id
            && files.iter().any(|f| is_audio_file(f))
        {
            if let Some(winner) = release_dirs_by_id.get(release_id) {
                warn!(
                    "Ignoring release directory {}: its release ID {release_id} is already used by {}",
                    source_path.display(),
                    winner.display()
                );
                return false;
            }
            release_dirs_by_id.insert(release_id.clone(), source_path.clone());
        }
        true
    });
    let release_uuids = array(dir_tree.iter().filter_map(|(_, release_id, _)| release_id.as_ref()));
    debug!("Release update source dir scan time {:?}", dir_scan_start.elapsed());

    let cache_read_start = Instant::now();
    // Then batch query for all metadata associated with the discovered IDs. This pulls all data
    // into memory for fast access throughout this function. We do this in two passes (and two
    // queries!):
    // 1. Fetch all releases.
    // 2. Fetch all tracks in a single query, and then associates each track with a release.
    // The tracks are stored as a map of source_path -> track.
    let mut cached_releases: HashMap<String, (Release, HashMap<String, ScannedTrack>)> = HashMap::new();
    // Track ID -> (needs_tag_flush, has_embedded_art). These are not on the track because they
    // describe the file's encoding rather than the track's metadata.
    let mut cached_reflush_states: HashMap<String, (bool, bool)> = HashMap::new();
    let conn = connect(c)?;
    {
        let mut stmt = conn.prepare("SELECT * FROM releases_view WHERE id IN rarray(?1)")?;
        let mut rows = stmt.query([Rc::clone(&release_uuids)])?;
        while let Some(row) = rows.next()? {
            let release = cached_release_from_view(c, row, false)?;
            cached_releases.insert(release.id.clone(), (release, HashMap::new()));
        }
        debug!(
            "Found {}/{} releases in cache",
            cached_releases.len(),
            release_dirs.len()
        );

        let mut stmt = conn.prepare("SELECT * FROM tracks_view WHERE release_id IN rarray(?1)")?;
        let mut rows = stmt.query([Rc::clone(&release_uuids)])?;
        let mut num_tracks_found = 0;
        while let Some(row) = rows.next()? {
            let track = ScannedTrack {
                id: row.get("id")?,
                source_path: PathBuf::from(row.get::<_, String>("source_path")?),
                source_mtime: row.get("source_mtime")?,
                tracktitle: row.get("tracktitle")?,
                tracknumber: row.get("tracknumber")?,
                tracktotal: row.get("tracktotal")?,
                discnumber: row.get("discnumber")?,
                duration_seconds: row.get("duration_seconds")?,
                trackartists: unpack_artists(
                    c,
                    &row.get::<_, String>("trackartist_names")?,
                    &row.get::<_, String>("trackartist_roles")?,
                    false,
                ),
                metahash: row.get("metahash")?,
            };
            cached_reflush_states.insert(
                track.id.clone(),
                (row.get("needs_tag_flush")?, row.get("has_embedded_art")?),
            );
            if let Some((_, tracks)) = cached_releases.get_mut(&row.get::<_, String>("release_id")?) {
                tracks.insert(path_str(&track.source_path), track);
            }
            num_tracks_found += 1;
        }
        debug!("Found {num_tracks_found} tracks in cache");
    }
    debug!("Release update cache read time {:?}", cache_read_start.elapsed());

    // Now iterate over all releases in the source directory. Leverage mtime from stat to determine
    // whether to even check the file tags or not. Compute the necessary database updates and store
    // them in the `upd_` variables. After this loop, we will execute the database updates based on
    // the `upd_` variables.
    let loop_start = Instant::now();
    let mut upd_delete_source_paths: Vec<String> = vec![];
    let mut upd_releases: Vec<ReleaseUpsert> = vec![];
    let mut upd_unknown_cached_tracks: Vec<(String, Vec<String>)> = vec![];
    let mut upd_tracks: Vec<TrackUpsert> = vec![];
    // The first track path to claim a track ID in this run. Later paths with the same ID are
    // ignored.
    let mut track_paths_by_id: HashMap<String, PathBuf> = HashMap::new();
    for (source_path, preexisting_release_id, files) in dir_tree {
        debug!("Scanning release {}", file_name(&source_path));
        // Check to see if we should even process the directory. If the directory does not have
        // any tracks, skip it. And if it does not have any tracks, but is in the cache, remove
        // it from the cache.
        let Some(first_audio_file) = files.iter().find(|f| is_audio_file(f)) else {
            debug!(
                "Did not find any audio files in release {}, skipping",
                source_path.display()
            );
            debug!(
                "Scheduling cache deletion for empty directory release {}",
                source_path.display()
            );
            upd_delete_source_paths.push(path_str(&source_path));
            continue;
        };

        // This value is used to track whether to update the database for this release. If this
        // is false at the end of this loop body, we can save a database update call.
        let mut release_dirty = false;

        // Fetch the release from the cache. We will be updating this value on-the-fly, so
        // instantiate to zero values if we do not have a default value.
        let cached = preexisting_release_id
            .as_ref()
            .and_then(|id| cached_releases.remove(id));
        let (mut release, cached_tracks) = cached.unwrap_or_else(|| {
            debug!(
                "First-time unidentified release found at release {}, writing UUID and new",
                source_path.display()
            );
            release_dirty = true;
            let release = Release {
                id: preexisting_release_id.clone().unwrap_or_default(),
                source_path: source_path.clone(),
                cover_image_path: None,
                added_at: String::new(),
                datafile_mtime: String::new(),
                releasetitle: String::new(),
                releasetype: String::new(),
                releasedate: None,
                originaldate: None,
                compositiondate: None,
                recordingdate: None,
                edition: None,
                catalognumber: None,
                media: None,
                new: true,
                favorite: false,
                rating: None,
                disctotal: 0,
                genres: vec![],
                parent_genres: vec![],
                secondary_genres: vec![],
                parent_secondary_genres: vec![],
                descriptors: vec![],
                labels: vec![],
                releaseartists: ArtistMapping::default(),
                metahash: String::new(),
            };
            (release, HashMap::new())
        });
        // The release as it is in the cache, which we compare the scanned release to.
        let cached_release = (!release_dirty).then(|| release.clone());

        // If another directory with this release ID is in the cache, the alphanumerically first
        // directory keeps the release ID and the other one is ignored.
        if loses_duplicate_id(&source_path, &release.source_path)
            && release_dir_has_id(&release.source_path, &release.id)
        {
            warn!(
                "Ignoring release directory {}: its release ID {} is already used by {}",
                source_path.display(),
                release.id,
                release.source_path.display()
            );
            continue;
        }

        // Handle source path change; if it's changed, update the release.
        if source_path != release.source_path {
            debug!(
                "Source path change detected for release {}, updating",
                source_path.display()
            );
            release.source_path = source_path.clone();
            release_dirty = true;
        }

        // The directory does not have a release ID, so create the stored data file. Also, in case
        // the directory changes mid-scan, skip the directory if it has disappeared.
        let datafile_synced = match &preexisting_release_id {
            None => create_datafile(&mut release, &source_path, first_audio_file, force),
            Some(release_id) => read_datafile(&mut release, &source_path, release_id, force),
        };
        match datafile_synced {
            Ok(DatafileSync::Unchanged) => {}
            Ok(DatafileSync::Changed) => release_dirty = true,
            Ok(DatafileSync::SkipRelease) => continue,
            Err(CacheError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                warn!(
                    "Skipping update on {}: directory no longer exists",
                    source_path.display()
                );
                continue;
            }
            Err(e) => return Err(e),
        }

        // Handle cover art change.
        let valid_cover_arts = c.valid_cover_arts();
        let cover = files
            .iter()
            .find(|f| valid_cover_arts.contains(&file_name(f).to_lowercase()))
            .cloned();
        if cover != release.cover_image_path {
            debug!(
                "Cover art file for release {} updated to path {cover:?}",
                source_path.display()
            );
            release.cover_image_path = cover;
            release_dirty = true;
        }

        // Now we'll switch over to processing some of the tracks. We need track metadata in
        // order to calculate some fields of the release, so we'll first compute the valid set of
        // tracks, and then we will finalize the release and execute any required database
        // operations for the release and tracks.

        // We want to know which cached tracks are no longer on disk. By the end of the following
        // loop, this set should only contain the such tracks, which will be deleted in the
        // database execution handling step.
        let mut unknown_cached_tracks: HashSet<String> = cached_tracks.keys().cloned().collect();
        // Next, we will construct the list of tracks that are on the release. We will also
        // leverage mtimes and such to avoid unnecessary recomputations. If a track has changed
        // and should be updated in the database, we add its ID to track_ids_to_insert, which
        // will be used in the database execution step.
        let mut tracks: Vec<ScannedTrack> = vec![];
        let mut track_ids_to_insert: HashSet<String> = HashSet::new();
        // This value is set to true if we read an AudioTags and used it to confirm the release
        // tags.
        let mut pulled_release_tags = false;
        let mut totals_ctr: HashMap<String, i64> = HashMap::new();
        for f in files.iter().filter(|f| is_audio_file(f)) {
            let f_str = path_str(f);
            let cached_track = cached_tracks.get(&f_str);
            unknown_cached_tracks.remove(&f_str);

            let mut track_mtime = match mtime_of(f) {
                Ok(mtime) => mtime,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    warn!("Skipping track update for {}: file no longer exists", file_name(f));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            // Skip re-read if we can reuse a cached entry.
            if let Some(cached_track) = cached_track
                && track_mtime == cached_track.source_mtime
                && !force
            {
                debug!("Track cache hit (mtime) for {}, reusing cached data", file_name(f));
                if let Some(winner) = track_paths_by_id.get(&cached_track.id) {
                    warn!(
                        "Ignoring track {}: its track ID {} is already used by {}",
                        f.display(),
                        cached_track.id,
                        winner.display()
                    );
                    unknown_cached_tracks.insert(f_str);
                    continue;
                }
                track_paths_by_id.insert(cached_track.id.clone(), f.clone());
                *totals_ctr.entry(cached_track.discnumber.clone()).or_default() += 1;
                tracks.push(cached_track.clone());
                continue;
            }

            // Otherwise, read tags from disk and construct a new cached_track.
            debug!("Track cache miss for {}, reading tags from disk", file_name(f));
            let mut file_state = match written.get(f).filter(|w| repr_float(w.mtime) == track_mtime) {
                // We wrote the tags of this file, and it has not changed since then.
                Some(w) => AudioFileState {
                    tags: w.tags.clone(),
                    needs_tag_flush: false,
                    has_embedded_art: w.has_embedded_art,
                },
                None => read_audio_file_state(c.write_parent_genres, f)?,
            };
            let tags = &mut file_state.tags;

            // If another file has the same track ID, the alphanumerically first file keeps the
            // track ID and the other one is ignored.
            if let Some(track_id) = tags.id.as_ref().filter(|id| !id.is_empty()) {
                let mut winner = track_paths_by_id.get(track_id).cloned();
                if winner.is_none() && cached_track.is_none_or(|t| &t.id != track_id) {
                    let holder: Option<String> = conn
                        .prepare_cached("SELECT source_path FROM tracks WHERE id = ?1")?
                        .query_row([track_id], |row| row.get(0))
                        .optional()?;
                    if let Some(holder) = holder.map(PathBuf::from)
                        && loses_duplicate_id(f, &holder)
                        && track_file_has_id(&holder, track_id)
                    {
                        winner = Some(holder);
                    }
                }
                if let Some(winner) = winner {
                    warn!(
                        "Ignoring track {}: its track ID {track_id} is already used by {}",
                        f.display(),
                        winner.display()
                    );
                    if cached_track.is_some() {
                        unknown_cached_tracks.insert(f_str);
                    }
                    continue;
                }
                track_paths_by_id.insert(track_id.clone(), f.clone());
            }

            // Now that we're here, pull the release tags. We also need them to compute the
            // formatted artist string.
            if !pulled_release_tags {
                pulled_release_tags = true;
                let release_title = tags
                    .releasetitle
                    .clone()
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| "Unknown Release".to_owned());
                if release_title != release.releasetitle {
                    debug!("Release title change detected for {}, updating", source_path.display());
                    release.releasetitle = release_title;
                    release_dirty = true;
                }

                if tags.releasetype != release.releasetype {
                    debug!("Release type change detected for {}, updating", source_path.display());
                    release.releasetype = tags.releasetype.clone();
                    release_dirty = true;
                }

                if tags.releasedate != release.releasedate {
                    debug!("Release year change detected for {}, updating", source_path.display());
                    release.releasedate = tags.releasedate;
                    release_dirty = true;
                }

                if tags.originaldate != release.originaldate {
                    debug!(
                        "Release original year change detected for {}, updating",
                        source_path.display()
                    );
                    release.originaldate = tags.originaldate;
                    release_dirty = true;
                }

                if tags.compositiondate != release.compositiondate {
                    debug!(
                        "Release composition year change detected for {}, updating",
                        source_path.display()
                    );
                    release.compositiondate = tags.compositiondate;
                    release_dirty = true;
                }

                if tags.recordingdate != release.recordingdate {
                    debug!(
                        "Release recording date change detected for {}, updating",
                        source_path.display()
                    );
                    release.recordingdate = tags.recordingdate;
                    release_dirty = true;
                }

                if tags.edition != release.edition {
                    debug!(
                        "Release edition change detected for {}, updating",
                        source_path.display()
                    );
                    release.edition = tags.edition.clone();
                    release_dirty = true;
                }

                if tags.catalognumber != release.catalognumber {
                    debug!(
                        "Release catalog number change detected for {}, updating",
                        source_path.display()
                    );
                    release.catalognumber = tags.catalognumber.clone();
                    release_dirty = true;
                }

                if tags.media != release.media {
                    debug!("Release media change detected for {}, updating", source_path.display());
                    release.media = tags.media.clone();
                    release_dirty = true;
                }

                if tags.genre != release.genres {
                    debug!("Release genre change detected for {}, updating", source_path.display());
                    release.genres = uniq(tags.genre.clone());
                    release.parent_genres = get_parent_genres(&release.genres);
                    release_dirty = true;
                }

                if tags.secondarygenre != release.secondary_genres {
                    debug!(
                        "Release secondary genre change detected for {}, updating",
                        source_path.display()
                    );
                    release.secondary_genres = uniq(tags.secondarygenre.clone());
                    release.parent_secondary_genres = get_parent_genres(&release.secondary_genres);
                    release_dirty = true;
                }

                if tags.descriptor != release.descriptors {
                    debug!(
                        "Release descriptor change detected for {}, updating",
                        source_path.display()
                    );
                    release.descriptors = uniq(tags.descriptor.clone());
                    release_dirty = true;
                }

                if tags.label != release.labels {
                    debug!("Release label change detected for {}, updating", source_path.display());
                    release.labels = uniq(tags.label.clone());
                    release_dirty = true;
                }

                if tags.releaseartists != release.releaseartists {
                    debug!(
                        "Release artists change detected for {}, updating",
                        source_path.display()
                    );
                    release.releaseartists = tags.releaseartists.clone();
                    release_dirty = true;
                }
            }

            // Here we compute the track ID. We store the track ID on the audio file in order to
            // enable persistence. This does mutate the file!
            //
            // We don't attempt to optimize this write; however, there is not much purpose to doing
            // so, since this occurs once over the lifetime of the track's existence in Music. We
            // optimize this function because it is called repeatedly upon every metadata edit, but
            // in this case, we skip this code path once an ID is generated.
            //
            // We also write the release ID to the tags. This is not needed in normal operations
            // (since we have .rose.{uuid}.toml!), but provides a layer of defense in situations like
            // a directory being written file-by-file and being processed in a half-written state.
            let has_id = tags.id.as_ref().is_some_and(|id| !id.is_empty());
            if !has_id || tags.release_id.as_deref() != Some(&release.id) || release.id.is_empty() {
                // This is our first time reading this track in the system, so no concurrent
                // processes should be reading/writing this file. We can avoid locking. And if we
                // have two concurrent first-time cache updates, other places will have issues too.
                if !has_id {
                    tags.id = Some(uuid::Uuid::now_v7().to_string());
                }
                tags.release_id = Some(release.id.clone());
                let flushed = tags
                    .flush(c.write_parent_genres, true)
                    // And refresh the mtime because we've just written to the file.
                    .map(|written| repr_float(written.mtime));
                match flushed {
                    Ok(mtime) => track_mtime = mtime,
                    Err(_) if !f.exists() => {
                        warn!("Skipping track update for {}: file no longer exists", file_name(f));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                }
                // A flush always leaves the tags in the canonical format.
                file_state.needs_tag_flush = false;
            }
            let tags = &file_state.tags;
            let or_one = |x: &Option<String>| x.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| "1".to_owned());

            // And now create the cached track.
            let track = ScannedTrack {
                id: tags.id.clone().unwrap_or_default(),
                source_path: f.clone(),
                source_mtime: track_mtime,
                tracktitle: tags
                    .tracktitle
                    .clone()
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| "Unknown Title".to_owned()),
                // Remove `.` here because we use `.` to parse out discno/trackno in the virtual
                // filesystem. It should almost never happen, but better to be safe. We set the
                // totals on all tracks the end of the loop.
                tracknumber: or_one(&tags.tracknumber).replace('.', ""),
                tracktotal: tags.tracktotal.filter(|x| *x != 0).unwrap_or(1),
                discnumber: or_one(&tags.discnumber).replace('.', ""),
                duration_seconds: tags.duration_sec as i64,
                trackartists: tags.trackartists.clone(),
                metahash: String::new(),
            };
            cached_reflush_states.insert(
                track.id.clone(),
                (file_state.needs_tag_flush, file_state.has_embedded_art),
            );
            track_paths_by_id.insert(track.id.clone(), f.clone());
            track_ids_to_insert.insert(track.id.clone());
            *totals_ctr.entry(track.discnumber.clone()).or_default() += 1;
            tracks.push(track);
        }

        // Now set the tracktotals and disctotals.
        let disctotal = totals_ctr.len() as i64;
        if release.disctotal != disctotal {
            debug!(
                "Release disctotal change detected for {}, updating",
                release.source_path.display()
            );
            release_dirty = true;
            release.disctotal = disctotal;
        }
        for track in &mut tracks {
            let tracktotal = totals_ctr[&track.discnumber];
            if tracktotal != track.tracktotal {
                debug!(
                    "Track tracktotal change detected for {}, updating",
                    track.source_path.display()
                );
                track.tracktotal = tracktotal;
                track_ids_to_insert.insert(track.id.clone());
            }
        }

        // A track's metahash and templated names include its release's metadata, so when the
        // release changes, tracks whose own files were untouched must be refreshed too.
        if release_dirty {
            track_ids_to_insert.extend(tracks.iter().map(|t| t.id.clone()));
        }

        // Schedule database executions.
        if !unknown_cached_tracks.is_empty() || release_dirty || !track_ids_to_insert.is_empty() {
            info!("Updating cache for release {}", file_name(&release.source_path));
        }

        if !unknown_cached_tracks.is_empty() {
            debug!("Deleting {} unknown tracks from cache", unknown_cached_tracks.len());
            upd_unknown_cached_tracks.push((release.id.clone(), unknown_cached_tracks.into_iter().collect()));
        }

        if release_dirty {
            debug!(
                "Scheduling upsert for dirty release in database: {}",
                release.source_path.display()
            );
            upd_releases.push(ReleaseUpsert {
                metahash: sha256_release(&release),
                search_dirty: force
                    || cached_release
                        .as_ref()
                        .is_none_or(|cached| !release_search_fields_eq(cached, &release)),
                release: release.clone(),
            });
        }

        for track in tracks {
            if !track_ids_to_insert.contains(&track.id) {
                continue;
            }
            debug!(
                "Scheduling upsert for dirty track in database: {}",
                track.source_path.display()
            );
            let (needs_tag_flush, has_embedded_art) = cached_reflush_states[&track.id];
            upd_tracks.push(TrackUpsert {
                metahash: sha256_track(&track, &release),
                search_dirty: force
                    || cached_tracks
                        .get(&path_str(&track.source_path))
                        .is_none_or(|cached| !track_search_fields_eq(cached, &track)),
                release_id: release.id.clone(),
                needs_tag_flush,
                has_embedded_art,
                track,
            });
        }
    }
    debug!("Release update scheduling loop time {:?}", loop_start.elapsed());
    Ok(ReleaseUpdates {
        delete_source_paths: upd_delete_source_paths,
        unknown_cached_tracks: upd_unknown_cached_tracks,
        releases: upd_releases,
        tracks: upd_tracks,
    })
}

enum DatafileSync {
    Unchanged,
    Changed,
    /// The release directory is not ready to be read.
    SkipRelease,
}

/// Create the datafile of a release directory that does not have one, which assigns the release
/// its ID.
fn create_datafile(
    release: &mut Release,
    source_path: &Path,
    first_audio_file: &Path,
    force: bool,
) -> Result<DatafileSync> {
    // However, skip this directory for a special case. Because directory copying/movement is not
    // atomic, we may read a directory in a in-progress creation state. If the directory lacks a
    // `.rose.{uuid}.toml` file, but the files have Music IDs, we consider the directory to be in a
    // in-progress creation state. And so we do not process the directory at this time.
    let release_id_from_first_file = AudioTags::from_file(first_audio_file)
        .ok()
        .and_then(|tags| tags.release_id)
        .filter(|id| !id.is_empty());
    if let Some(release_id) = &release_id_from_first_file
        && !force
    {
        warn!(
            "No-Op: Skipping release at {}: files in release already have release_id {release_id}, but \
             .rose.{{uuid}}.toml is missing, is another tool in the middle of writing the directory? Run with \
             --force to recreate .rose.{{uuid}}.toml",
            source_path.display()
        );
        return Ok(DatafileSync::SkipRelease);
    }

    debug!("Creating new stored data file for release {}", source_path.display());
    let stored_release_data = StoredDataFile::default();
    // Preserve the release ID already present the first file if we can.
    let new_release_id = release_id_from_first_file.unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
    let datafile_path = source_path.join(format!(".rose.{new_release_id}.toml"));
    // No need to lock here, as since the release ID is new, there is no way there is a concurrent
    // writer.
    fs::write(&datafile_path, toml_dumps(&stored_release_data.serialize()))?;
    release.id = new_release_id;
    release.new = stored_release_data.new;
    release.favorite = stored_release_data.favorite;
    release.rating = stored_release_data.rating;
    release.added_at = stored_release_data.added_at;
    release.datafile_mtime = mtime_of(&datafile_path)?;
    Ok(DatafileSync::Changed)
}

/// Read the datafile of a release directory if it changed from what we know.
fn read_datafile(release: &mut Release, source_path: &Path, release_id: &str, force: bool) -> Result<DatafileSync> {
    let datafile_path = source_path.join(format!(".rose.{release_id}.toml"));
    let datafile_mtime = mtime_of(&datafile_path)?;
    if datafile_mtime == release.datafile_mtime && !force {
        return Ok(DatafileSync::Unchanged);
    }
    debug!("Datafile changed for release {}, updating", source_path.display());
    release.datafile_mtime = datafile_mtime;
    let diskdata = parse_toml(&datafile_path)?;
    let datafile = StoredDataFile::parse(&diskdata)?;
    let new_resolved_data = datafile.serialize();
    release.new = datafile.new;
    release.favorite = datafile.favorite;
    release.rating = datafile.rating;
    release.added_at = datafile.added_at;
    debug!(
        "Updating values in stored data file for release {}",
        source_path.display()
    );
    if new_resolved_data != diskdata {
        // And then write the data back to disk if it changed. This allows us to update datafiles
        // to contain newer default values.
        fs::write(&datafile_path, toml_dumps(&new_resolved_data))?;
    }
    Ok(DatafileSync::Changed)
}

fn parse_toml(path: &Path) -> Result<toml::Table> {
    fs::read_to_string(path)?
        .parse::<toml::Table>()
        .map_err(|e| CacheError::Decode(format!("Failed to decode {}: {e}", path.display())))
}

/// Write the updates that the scan of the release directories scheduled. Returns the names of the
/// collages and of the playlists that contain an updated release or track.
/// Write the updates of a scan to the cache, in the transaction that the caller opened. Returns
/// the names of the collages and of the playlists that contain an updated release or track.
fn execute_release_updates(conn: &Connection, updates: ReleaseUpdates) -> Result<(Vec<String>, Vec<String>)> {
    let ReleaseUpdates {
        delete_source_paths: upd_delete_source_paths,
        unknown_cached_tracks: mut upd_unknown_cached_tracks,
        releases: mut upd_releases,
        tracks: mut upd_tracks,
    } = updates;
    // Another directory or file may hold the release and track IDs that we are about to write.
    // We compare against the cache here, in the transaction that upserts, so that the
    // alphanumerically first path wins no matter which one is written first.

    let mut lost_release_ids: HashSet<String> = HashSet::new();
    {
        let new_release_paths: HashMap<&str, &Path> = upd_releases
            .iter()
            .map(|u| (u.release.id.as_str(), u.release.source_path.as_path()))
            .collect();
        let mut stmt = conn.prepare_cached("SELECT id, source_path FROM releases WHERE id IN rarray(?1)")?;
        let cached: Vec<(String, String)> = stmt
            .query_map([array(new_release_paths.keys())], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (release_id, old_path) in cached {
            let new_path = new_release_paths[release_id.as_str()];
            let old_path = PathBuf::from(old_path);
            if old_path == new_path || !release_dir_has_id(&old_path, &release_id) {
                continue;
            }
            if loses_duplicate_id(new_path, &old_path) {
                warn!(
                    "Ignoring release directory {}: its release ID {release_id} is already used by {}",
                    new_path.display(),
                    old_path.display()
                );
                lost_release_ids.insert(release_id);
                continue;
            }
            // We take over the release ID from the other directory, so evict its tracks.
            let mut stmt = conn.prepare_cached("SELECT id, source_path FROM tracks WHERE release_id = ?1")?;
            let tracks: Vec<(String, String)> = stmt
                .query_map([&release_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let stale = tracks
                .iter()
                .filter(|(_, source_path)| !Path::new(source_path).starts_with(new_path))
                .map(|(id, _)| id);
            conn.execute("DELETE FROM tracks WHERE id IN rarray(?1)", [array(stale)])?;
        }
    }
    let mut lost_track_ids: HashSet<String> = upd_tracks
        .iter()
        .filter(|u| lost_release_ids.contains(&u.release_id))
        .map(|u| u.track.id.clone())
        .collect();
    {
        let new_track_paths: HashMap<&str, &Path> = upd_tracks
            .iter()
            .map(|u| (u.track.id.as_str(), u.track.source_path.as_path()))
            .collect();
        let mut stmt = conn.prepare_cached("SELECT id, source_path FROM tracks WHERE id IN rarray(?1)")?;
        let cached: Vec<(String, String)> = stmt
            .query_map([array(new_track_paths.keys())], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (track_id, old_path) in cached {
            if lost_track_ids.contains(&track_id) {
                continue;
            }
            let new_path = new_track_paths[track_id.as_str()];
            let old_path = PathBuf::from(old_path);
            if loses_duplicate_id(new_path, &old_path) && track_file_has_id(&old_path, &track_id) {
                warn!(
                    "Ignoring track {}: its track ID {track_id} is already used by {}",
                    new_path.display(),
                    old_path.display()
                );
                lost_track_ids.insert(track_id);
            }
        }
    }
    upd_unknown_cached_tracks.retain(|(release_id, _)| !lost_release_ids.contains(release_id));
    upd_releases.retain(|u| !lost_release_ids.contains(&u.release.id));
    upd_tracks.retain(|u| !lost_track_ids.contains(&u.track.id));
    let upd_release_ids = array(upd_releases.iter().map(|u| &u.release.id));
    let upd_track_ids = array(upd_tracks.iter().map(|u| &u.track.id));

    conn.execute(
        "DELETE FROM releases WHERE source_path IN rarray(?1)",
        [array(&upd_delete_source_paths)],
    )?;
    for (release_id, source_paths) in &upd_unknown_cached_tracks {
        conn.execute(
            "DELETE FROM tracks WHERE release_id = ?1 AND source_path IN rarray(?2)",
            (release_id, array(source_paths)),
        )?;
    }

    if !upd_releases.is_empty() {
        // A directory that now holds another release's ID (for example, it won a duplicated ID)
        // is still cached under its former ID. Evict that row: the ON CONFLICT update below
        // moves the existing row of the ID to this path, which the former row would block.
        let mut evict = conn.prepare_cached("DELETE FROM releases WHERE source_path = ?1 AND id != ?2")?;
        for u in &upd_releases {
            evict.execute(params![path_str(&u.release.source_path), u.release.id])?;
        }
        // The rows are inserted one by one in the transaction, with a statement that is compiled
        // once. A statement that inserts all of the rows of a large library has more parameters
        // than SQLite allows.
        //
        // The OR REPLACE handles source_path conflicts. The ON CONFLICT handles normal updates.
        let mut upsert = conn.prepare_cached(
            "
            INSERT OR REPLACE INTO releases (
                id
              , source_path
              , cover_image_path
              , added_at
              , datafile_mtime
              , title
              , releasetype
              , releasedate
              , originaldate
              , compositiondate
              , recordingdate
              , edition
              , catalognumber
              , media
              , disctotal
              , new
              , favorite
              , rating
              , metahash
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)
            ON CONFLICT (id) DO UPDATE SET
                source_path      = excluded.source_path
              , cover_image_path = excluded.cover_image_path
              , added_at         = excluded.added_at
              , datafile_mtime   = excluded.datafile_mtime
              , title            = excluded.title
              , releasetype      = excluded.releasetype
              , releasedate      = excluded.releasedate
              , originaldate     = excluded.originaldate
              , compositiondate  = excluded.compositiondate
              , recordingdate    = excluded.recordingdate
              , edition          = excluded.edition
              , catalognumber    = excluded.catalognumber
              , media            = excluded.media
              , disctotal        = excluded.disctotal
              , new              = excluded.new
              , favorite         = excluded.favorite
              , rating           = excluded.rating
              , metahash         = excluded.metahash
            ",
        )?;
        for ReleaseUpsert { release, metahash, .. } in &upd_releases {
            upsert.execute(params![
                release.id,
                path_str(&release.source_path),
                release.cover_image_path.as_deref().map(path_str),
                release.added_at,
                release.datafile_mtime,
                release.releasetitle,
                release.releasetype,
                release.releasedate.map(|d| d.to_string()),
                release.originaldate.map(|d| d.to_string()),
                release.compositiondate.map(|d| d.to_string()),
                release.recordingdate.map(|d| d.to_string()),
                release.edition,
                release.catalognumber,
                release.media,
                release.disctotal,
                release.new,
                release.favorite,
                release.rating,
                metahash,
            ])?;
        }

        for (table, column) in [
            ("releases_genres", "genre"),
            ("releases_secondary_genres", "genre"),
            ("releases_descriptors", "descriptor"),
            ("releases_labels", "label"),
        ] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE release_id IN rarray(?1)"),
                [Rc::clone(&upd_release_ids)],
            )?;
            let mut insert = conn.prepare_cached(&format!(
                "INSERT INTO {table} (release_id, {column}, position) VALUES (?1, ?2, ?3)"
            ))?;
            for ReleaseUpsert { release, .. } in &upd_releases {
                let values = match table {
                    "releases_genres" => &release.genres,
                    "releases_secondary_genres" => &release.secondary_genres,
                    "releases_descriptors" => &release.descriptors,
                    _ => &release.labels,
                };
                for (position, value) in values.iter().enumerate() {
                    insert.execute(params![release.id, value, position as i64])?;
                }
            }
        }
        conn.execute(
            "DELETE FROM releases_artists WHERE release_id IN rarray(?1)",
            [Rc::clone(&upd_release_ids)],
        )?;
        let mut insert = conn.prepare_cached(
            "INSERT INTO releases_artists (release_id, artist, role, position) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for ReleaseUpsert { release, .. } in &upd_releases {
            let mut position = 0;
            for (role, artists) in release.releaseartists.items() {
                for artist in artists {
                    insert.execute(params![release.id, artist.name, role, position])?;
                    position += 1;
                }
            }
        }
    }

    if !upd_tracks.is_empty() {
        // The OR REPLACE handles source_path conflicts. The ON CONFLICT handles normal updates.
        let mut upsert = conn.prepare_cached(
            "
            INSERT OR REPLACE INTO tracks (
                id
              , source_path
              , source_mtime
              , title
              , release_id
              , tracknumber
              , tracktotal
              , discnumber
              , duration_seconds
              , needs_tag_flush
              , has_embedded_art
              , metahash
            )
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
            ON CONFLICT (id) DO UPDATE SET
                source_path                = excluded.source_path
              , source_mtime               = excluded.source_mtime
              , title                      = excluded.title
              , release_id                 = excluded.release_id
              , tracknumber                = excluded.tracknumber
              , tracktotal                 = excluded.tracktotal
              , discnumber                 = excluded.discnumber
              , duration_seconds           = excluded.duration_seconds
              , needs_tag_flush            = excluded.needs_tag_flush
              , has_embedded_art           = excluded.has_embedded_art
              , metahash                   = excluded.metahash
            ",
        )?;
        for u in &upd_tracks {
            upsert.execute(params![
                u.track.id,
                path_str(&u.track.source_path),
                u.track.source_mtime,
                u.track.tracktitle,
                u.release_id,
                u.track.tracknumber,
                u.track.tracktotal,
                u.track.discnumber,
                u.track.duration_seconds,
                u.needs_tag_flush,
                u.has_embedded_art,
                u.metahash,
            ])?;
        }
        conn.execute(
            "DELETE FROM tracks_artists WHERE track_id IN rarray(?1)",
            [Rc::clone(&upd_track_ids)],
        )?;
        let mut insert = conn
            .prepare_cached("INSERT INTO tracks_artists (track_id, artist, role, position) VALUES (?1, ?2, ?3, ?4)")?;
        for u in &upd_tracks {
            let mut position = 0;
            for (role, artists) in u.track.trackartists.items() {
                for artist in artists {
                    insert.execute(params![u.track.id, artist.name, role, position])?;
                    position += 1;
                }
            }
        }
    }

    // And update the full text search engine here for any tracks and releases that have been
    // affected. Note that we do not worry about cleaning out deleted releases and tracks from
    // the full text search engine, since we join against tracks at the use site, which filters
    // out deleted tracks/releases from the full text search engine. Furthermore, the cache is
    // full-nuked often enough that there should not be much space waste.
    //
    // Rewriting the rows of the index is the most expensive part of an update, so we only rewrite
    // the rows of the tracks whose searchable fields changed: those of the track itself, or those
    // of its release.
    let search_release_ids = array(upd_releases.iter().filter(|u| u.search_dirty).map(|u| &u.release.id));
    let search_track_ids = array(upd_tracks.iter().filter(|u| u.search_dirty).map(|u| &u.track.id));
    if !search_release_ids.is_empty() || !search_track_ids.is_empty() {
        conn.prepare_cached(
            "
            DELETE FROM rules_engine_fts WHERE rowid IN (
                SELECT t.rowid
                FROM tracks t
                WHERE t.id IN rarray(?1)
                   OR t.release_id IN rarray(?2)
            )
            ",
        )?
        .execute([Rc::clone(&search_track_ids), Rc::clone(&search_release_ids)])?;
        conn.prepare_cached(
            "
            INSERT INTO rules_engine_fts (
                rowid
              , tracktitle
              , tracknumber
              , tracktotal
              , discnumber
              , disctotal
              , releasetitle
              , releasedate
              , originaldate
              , compositiondate
              , recordingdate
              , edition
              , catalognumber
              , media
              , releasetype
              , genre
              , secondarygenre
              , descriptor
              , label
              , releaseartist
              , trackartist
              , new
              , favorite
              , rating
            )
            SELECT
                t.rowid
              , process_string_for_fts(t.title) AS tracktitle
              , process_string_for_fts(t.tracknumber) AS tracknumber
              , process_string_for_fts(t.tracktotal) AS tracknumber
              , process_string_for_fts(t.discnumber) AS discnumber
              , process_string_for_fts(r.disctotal) AS discnumber
              , process_string_for_fts(r.title) AS releasetitle
              , process_string_for_fts(r.releasedate) AS releasedate
              , process_string_for_fts(r.originaldate) AS originaldate
              , process_string_for_fts(r.compositiondate) AS compositiondate
              , process_string_for_fts(r.recordingdate) AS recordingdate
              , process_string_for_fts(r.edition) AS edition
              , process_string_for_fts(r.catalognumber) AS catalognumber
              , process_string_for_fts(r.media) AS media
              , process_string_for_fts(r.releasetype) AS releasetype
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rg.genre, ' '), '')) AS genre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rs.genre, ' '), '')) AS secondarygenre
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rd.descriptor, ' '), '')) AS descriptor
              , process_string_for_fts(COALESCE(GROUP_CONCAT(rl.label, ' '), '')) AS label
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ra.artist, ' '), '')) AS releaseartist
              , process_string_for_fts(COALESCE(GROUP_CONCAT(ta.artist, ' '), '')) AS trackartist
              , process_string_for_fts(CASE WHEN r.new THEN 'true' ELSE 'false' END) AS new
              , process_string_for_fts(CASE WHEN r.favorite THEN 'true' ELSE 'false' END) AS favorite
              , process_string_for_fts(COALESCE(CAST(r.rating AS TEXT), '')) AS rating
            FROM tracks t
            JOIN releases r ON r.id = t.release_id
            LEFT JOIN releases_genres rg ON rg.release_id = r.id
            LEFT JOIN releases_secondary_genres rs ON rs.release_id = r.id
            LEFT JOIN releases_descriptors rd ON rd.release_id = r.id
            LEFT JOIN releases_labels rl ON rl.release_id = r.id
            LEFT JOIN releases_artists ra ON ra.release_id = r.id
            LEFT JOIN tracks_artists ta ON ta.track_id = t.id
            WHERE t.id IN rarray(?1)
               OR t.release_id IN rarray(?2)
            GROUP BY t.id
            ",
        )?
        .execute([Rc::clone(&search_track_ids), Rc::clone(&search_release_ids)])?;
    }

    // Schedule collage/playlist updates in order to update description_meta. We simply update
    // collages and playlists if any of their members have changed--we do not try to be precise
    // here, as the update is very cheap. The point here is to avoid running the collage/playlist
    // update in the No Op case, not to optimize the invalidation case.
    let names = |query: &str, ids: &Rc<Vec<Value>>| -> Result<Vec<String>> {
        let mut stmt = conn.prepare_cached(query)?;
        let names = stmt
            .query_map([Rc::clone(ids)], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(names)
    };
    let update_collages = names(
        "
        SELECT DISTINCT cr.collage_name
        FROM collages_releases cr
        JOIN releases r ON r.id = cr.release_id
        WHERE cr.release_id IN rarray(?1)
        ORDER BY cr.collage_name
        ",
        &upd_release_ids,
    )?;
    let update_playlists = names(
        "
        SELECT DISTINCT pt.playlist_name
        FROM playlists_tracks pt
        JOIN tracks t ON t.id = pt.track_id
        WHERE pt.track_id IN rarray(?1)
        ORDER BY pt.playlist_name
        ",
        &upd_track_ids,
    )?;
    Ok((update_collages, update_playlists))
}

/// A collage or playlist file: its path, its name, and its path as it was listed.
type NamedFile = (PathBuf, String, PathBuf);

/// List the collage/playlist files in a directory, along with every path in the directory. Pass
/// None to list all of them, or the names to list.
fn list_named_files(dir: &Path, names: Option<&[String]>, entity: &str) -> io::Result<(Vec<NamedFile>, Vec<PathBuf>)> {
    let names: Option<Vec<String>> =
        names.map(|names| names.iter().map(|n| normalize_unicode(n).into_owned()).collect());
    let mut all_files_in_dir: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    // The directory is listed in an arbitrary order. Sort it so that the update is deterministic.
    all_files_in_dir.sort();
    let mut files: Vec<NamedFile> = vec![];
    for path in &all_files_in_dir {
        if path.extension().is_none_or(|ext| ext != "toml") {
            continue;
        }
        if !path.is_file() {
            debug!(
                "Skipping processing {entity} {} because it is not a file",
                file_name(path)
            );
            continue;
        }
        let name = normalize_unicode(&file_stem(path)).into_owned();
        if names.as_ref().is_none_or(|names| names.contains(&name)) {
            files.push((resolve(path), name, path.clone()));
        }
    }
    Ok((drop_duplicate_names(files), all_files_in_dir))
}

fn file_stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Keep one file per collage/playlist name. Names are Unicode normalized, so two files can have the
/// same name on filesystems that do not normalize filenames. Prefer the file whose name is already
/// normalized, because `find_normalized_path` resolves the name to that file.
fn drop_duplicate_names(mut files: Vec<NamedFile>) -> Vec<NamedFile> {
    let mut rval: IndexMap<String, NamedFile> = IndexMap::new();
    files.sort_by_key(|(_, _, listed)| {
        let name = file_name(listed);
        normalize_unicode(&name) != name
    });
    for file in files {
        match rval.get(&file.1) {
            Some(kept) => warn!(
                "Ignoring {}: {} has the same name in a different Unicode form",
                file.2.display(),
                kept.2.display()
            ),
            None => {
                rval.insert(file.1.clone(), file);
            }
        }
    }
    rval.into_values().collect()
}

/// The names of the collage/playlist files in a directory.
fn list_names_on_disk(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "toml") {
            names.push(normalize_unicode(&file_stem(&path)).into_owned());
        }
    }
    Ok(names)
}

fn create_dir_if_missing(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

/// The entries of a collage or playlist file, each of which is a table.
fn toml_entries(data: &toml::Table, key: &str, source_path: &Path) -> Result<Vec<toml::Table>> {
    let invalid = || CacheError::Decode(format!("Invalid `{key}` in {}", source_path.display()));
    match data.get(key) {
        None => Ok(vec![]),
        Some(toml::Value::Array(xs)) => xs.iter().map(|x| x.as_table().cloned().ok_or_else(invalid)).collect(),
        Some(_) => Err(invalid()),
    }
}

fn toml_entry_str<'a>(entry: &'a toml::Table, key: &str, source_path: &Path) -> Result<&'a str> {
    entry
        .get(key)
        .and_then(toml::Value::as_str)
        .ok_or_else(|| CacheError::Decode(format!("Missing `{key}` in an entry of {}", source_path.display())))
}

fn toml_entry_missing(entry: &toml::Table) -> bool {
    entry.get("missing").is_some_and(toml_truthy)
}

/// Mark the entries of a collage or playlist whose release or track no longer exists as missing,
/// and unmark the ones that have reappeared. We flag them instead of removing them so that if they
/// are re-added (maybe it was a temporary disappearance?), they are recovered.
fn mark_missing_entries(
    entries: &mut [toml::Table],
    existing_ids: &HashSet<String>,
    source_path: &Path,
    entity: &str,
    container: &str,
) -> Result<()> {
    for entry in entries {
        let exists = existing_ids.contains(toml_entry_str(entry, "uuid", source_path)?);
        let missing = toml_entry_missing(entry);
        if !missing && !exists {
            let description_meta = toml_entry_str(entry, "description_meta", source_path)?;
            warn!("Marking missing {entity} {description_meta} as missing in {container}");
            entry.insert("missing".to_owned(), true.into());
        } else if missing && exists {
            let description_meta = toml_entry_str(entry, "description_meta", source_path)?;
            info!("Missing {entity} {description_meta} in {container} found: removing missing flag");
            entry.remove("missing");
        }
    }
    Ok(())
}

/// Set the descriptions of the entries of a collage or playlist to the current descriptions of
/// their releases or tracks.
fn update_description_metas(
    entries: &mut [toml::Table],
    desc_map: &HashMap<String, String>,
    source_path: &Path,
) -> Result<()> {
    for entry in entries {
        if let Some(meta) = desc_map.get(toml_entry_str(entry, "uuid", source_path)?) {
            entry.insert("description_meta".to_owned(), meta.clone().into());
        }
        if toml_entry_missing(entry) {
            let description_meta = toml_entry_str(entry, "description_meta", source_path)?;
            if !description_meta.ends_with(" {MISSING}") {
                entry.insert(
                    "description_meta".to_owned(),
                    format!("{description_meta} {{MISSING}}").into(),
                );
            }
        }
    }
    Ok(())
}

/// The date that the descriptions of the entries of collages and playlists start with.
fn description_meta_date(originaldate: Option<String>, releasedate: Option<String>) -> String {
    originaldate
        .filter(|x| !x.is_empty())
        .or(releasedate)
        .and_then(|x| MusicDate::parse(&x))
        .map_or_else(|| "[0000-00-00]".to_owned(), |date| format!("[{date}]"))
}

/// Update the read cache to match the data for all stored collages. Pass None to update all
/// collages.
///
/// This is performance-optimized in a similar way to the update releases function. We:
///
/// 1. Execute one big SQL query at the start to fetch the relevant previous caches.
/// 2. Skip reading a file's data if the mtime has not changed since the previous cache update.
/// 3. Only execute a SQLite upsert if the read data differ from the previous caches.
///
/// However, we do not batch writes to the end of the function, nor do we process the collages in
/// parallel. This is because we should have far fewer collages than releases.
pub fn update_cache_for_collages(c: &Config, collage_names: Option<&[String]>, force: bool) -> Result<()> {
    let _lock = write_lock(c)?;
    let collage_dir = c.music_source_dir.join("!collages");
    create_dir_if_missing(&collage_dir)?;
    let (files, _) = list_named_files(&collage_dir, collage_names, "collage")?;
    debug!("Refreshing the read cache for {} collages", files.len());

    let mut cached_collages: HashMap<String, Collage> = HashMap::new();
    let existing_release_ids: HashSet<String>;
    {
        let conn = connect(c)?;
        let mut stmt = conn.prepare("SELECT name, source_mtime FROM collages")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let collage = Collage {
                name: row.get("name")?,
                source_mtime: row.get("source_mtime")?,
            };
            cached_collages.insert(collage.name.clone(), collage);
        }

        // We want to validate that all release IDs exist before we write them. In order to do
        // that, we need to know which releases exist.
        let mut stmt = conn.prepare("SELECT id FROM releases")?;
        existing_release_ids = stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    }

    let loop_start = Instant::now();
    let conn = connect(c)?;
    for (source_path, name, listed_path) in files {
        let mut cached_collage = cached_collages.remove(&name).unwrap_or_else(|| {
            debug!("First-time unidentified collage found at {}", source_path.display());
            Collage {
                name: name.clone(),
                source_mtime: String::new(),
            }
        });

        let Ok(source_mtime) = mtime_of(&listed_path) else {
            // Collage was deleted... continue without doing anything. It will be cleaned up by
            // the eviction function.
            continue;
        };
        if source_mtime == cached_collage.source_mtime && !force {
            debug!(
                "Collage cache hit (mtime) for {}, reusing cached data",
                source_path.display()
            );
            continue;
        }

        debug!(
            "Collage cache miss (mtime) for {}, reading data from disk",
            source_path.display()
        );
        cached_collage.source_mtime = source_mtime;

        let mut data = parse_toml(&source_path)?;
        let original_releases = toml_entries(&data, "releases", &source_path)?;
        let mut releases = original_releases.clone();

        mark_missing_entries(
            &mut releases,
            &existing_release_ids,
            &source_path,
            "release",
            &format!("collage {}", cached_collage.name),
        )?;

        let release_ids: Vec<&str> = releases
            .iter()
            .map(|rls| toml_entry_str(rls, "uuid", &source_path))
            .collect::<Result<_>>()?;
        debug!(
            "Found {} release(s) (including missing) in {}",
            release_ids.len(),
            source_path.display()
        );

        // Update the description_metas.
        let mut desc_map: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "
                SELECT id, releasetitle, originaldate, releasedate, releaseartist_names, releaseartist_roles
                FROM releases_view
                WHERE id IN rarray(?1)
                ",
            )?;
            let mut rows = stmt.query([array(&release_ids)])?;
            while let Some(row) = rows.next()? {
                let artists = unpack_artists(
                    c,
                    &row.get::<_, String>("releaseartist_names")?,
                    &row.get::<_, String>("releaseartist_roles")?,
                    true,
                );
                let meta = format!(
                    "{} {} - {}",
                    description_meta_date(row.get("originaldate")?, row.get("releasedate")?),
                    artistsfmt(&artists, &[]),
                    row.get::<_, String>("releasetitle")?,
                );
                desc_map.insert(row.get("id")?, meta);
            }
        }
        update_description_metas(&mut releases, &desc_map, &source_path)?;

        // Update the collage on disk if we have changed information.
        if releases != original_releases {
            debug!("Updating release descriptions for {}", cached_collage.name);
            data.insert(
                "releases".to_owned(),
                toml::Value::Array(releases.iter().cloned().map(toml::Value::Table).collect()),
            );
            fs::write(&source_path, toml_dumps(&data))?;
            cached_collage.source_mtime = mtime_of(&source_path)?;
        }

        info!("Updating cache for collage {}", cached_collage.name);
        // The collage and its entries are written together. Were the update interrupted in between,
        // the collage would be cached as up to date with only some of its entries.
        conn.execute_batch("BEGIN IMMEDIATE")?;
        conn.execute(
            "
            INSERT INTO collages (name, source_mtime) VALUES (?1, ?2)
            ON CONFLICT (name) DO UPDATE SET source_mtime = excluded.source_mtime
            ",
            params![cached_collage.name, cached_collage.source_mtime],
        )?;
        conn.execute(
            "DELETE FROM collages_releases WHERE collage_name = ?1",
            [&cached_collage.name],
        )?;
        let mut insert = conn.prepare(
            "INSERT INTO collages_releases (collage_name, release_id, position, missing) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (position, rls) in releases.iter().enumerate() {
            insert.execute(params![
                cached_collage.name,
                toml_entry_str(rls, "uuid", &source_path)?,
                position as i64 + 1,
                toml_entry_missing(rls),
            ])?;
        }
        drop(insert);
        conn.execute_batch("COMMIT")?;
    }

    debug!("Collage update loop time {:?}", loop_start.elapsed());
    Ok(())
}

pub fn update_cache_evict_nonexistent_collages(c: &Config) -> Result<()> {
    let _lock = write_lock(c)?;
    debug!("Evicting cached collages that are not on disk");
    let collage_names = list_names_on_disk(&c.music_source_dir.join("!collages"))?;
    let conn = connect(c)?;
    let mut stmt = conn.prepare(
        "
        DELETE FROM collages
        WHERE name NOT IN rarray(?1)
        RETURNING name
        ",
    )?;
    for name in stmt.query_map([array(collage_names)], |row| row.get::<_, String>(0))? {
        info!("Evicted missing collage {} from cache", name?);
    }
    Ok(())
}

/// Update the read cache to match the data for all stored playlists. Pass None to update all
/// playlists.
///
/// This is performance-optimized in a similar way to the update releases function. We:
///
/// 1. Execute one big SQL query at the start to fetch the relevant previous caches.
/// 2. Skip reading a file's data if the mtime has not changed since the previous cache update.
/// 3. Only execute a SQLite upsert if the read data differ from the previous caches.
///
/// However, we do not batch writes to the end of the function, nor do we process the playlists in
/// parallel. This is because we should have far fewer playlists than releases.
pub fn update_cache_for_playlists(c: &Config, playlist_names: Option<&[String]>, force: bool) -> Result<()> {
    let _lock = write_lock(c)?;
    let playlist_dir = c.music_source_dir.join("!playlists");
    create_dir_if_missing(&playlist_dir)?;
    let (files, all_files_in_dir) = list_named_files(&playlist_dir, playlist_names, "playlist")?;
    debug!("Refreshing the read cache for {} playlists", files.len());

    let mut cached_playlists: HashMap<String, Playlist> = HashMap::new();
    let existing_track_ids: HashSet<String>;
    {
        let conn = connect(c)?;
        let mut stmt = conn.prepare("SELECT name, source_mtime, cover_path FROM playlists")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let playlist = Playlist {
                name: row.get("name")?,
                source_mtime: row.get("source_mtime")?,
                cover_path: optional_path(row, "cover_path")?,
            };
            cached_playlists.insert(playlist.name.clone(), playlist);
        }

        // We want to validate that all track IDs exist before we write them. In order to do that,
        // we need to know which tracks exist.
        let mut stmt = conn.prepare("SELECT id FROM tracks")?;
        existing_track_ids = stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    }

    let loop_start = Instant::now();
    let conn = connect(c)?;
    for (source_path, name, listed_path) in files {
        let mut cached_playlist = cached_playlists.remove(&name).unwrap_or_else(|| {
            debug!("First-time unidentified playlist found at {}", source_path.display());
            Playlist {
                name: name.clone(),
                source_mtime: String::new(),
                cover_path: None,
            }
        });

        // We do a quick scan for the playlist's cover art here. We always do this check, as it
        // amounts to ~4 getattrs. If a change is detected, we ignore the mtime optimization and
        // always update the database.
        let mut dirty = false;
        if cached_playlist.cover_path.as_ref().is_some_and(|p| !p.is_file()) {
            cached_playlist.cover_path = None;
            dirty = true;
        }
        if cached_playlist.cover_path.is_none() {
            let cover = all_files_in_dir.iter().find(|potential_art_file| {
                is_adjacent_file(potential_art_file, &listed_path)
                    && c.valid_art_exts
                        .contains(&suffix_lower(potential_art_file).trim_start_matches('.').to_owned())
            });
            if let Some(cover) = cover {
                cached_playlist.cover_path = Some(resolve(cover));
                dirty = true;
            }
        }

        let Ok(source_mtime) = mtime_of(&listed_path) else {
            // Playlist was deleted... continue without doing anything. It will be cleaned up by
            // the eviction function.
            continue;
        };
        if source_mtime == cached_playlist.source_mtime && !force && !dirty {
            debug!(
                "playlist cache hit (mtime) for {}, reusing cached data",
                source_path.display()
            );
            continue;
        }

        debug!(
            "playlist cache miss (mtime/dirty={dirty}) for {}, reading data from disk",
            source_path.display()
        );
        cached_playlist.source_mtime = source_mtime;

        let mut data = parse_toml(&source_path)?;
        let original_tracks = toml_entries(&data, "tracks", &source_path)?;
        let mut tracks = original_tracks.clone();

        mark_missing_entries(
            &mut tracks,
            &existing_track_ids,
            &source_path,
            "track",
            &format!("playlist {}", cached_playlist.name),
        )?;

        let track_ids: Vec<&str> = tracks
            .iter()
            .map(|trk| toml_entry_str(trk, "uuid", &source_path))
            .collect::<Result<_>>()?;
        debug!(
            "Found {} track(s) (including missing) in {}",
            track_ids.len(),
            source_path.display()
        );

        // Update the description_metas.
        let mut desc_map: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "
                SELECT
                    t.id
                  , t.tracktitle
                  , t.source_path
                  , t.trackartist_names
                  , t.trackartist_roles
                  , r.originaldate
                  , r.releasedate
                FROM tracks_view t
                JOIN releases_view r ON r.id = t.release_id
                WHERE t.id IN rarray(?1)
                ",
            )?;
            let mut rows = stmt.query([array(&track_ids)])?;
            while let Some(row) = rows.next()? {
                let artists = unpack_artists(
                    c,
                    &row.get::<_, String>("trackartist_names")?,
                    &row.get::<_, String>("trackartist_roles")?,
                    true,
                );
                let meta = format!(
                    "{} {} - {}",
                    description_meta_date(row.get("originaldate")?, row.get("releasedate")?),
                    artistsfmt(&artists, &[]),
                    row.get::<_, String>("tracktitle")?,
                );
                desc_map.insert(row.get("id")?, meta);
            }
        }
        update_description_metas(&mut tracks, &desc_map, &source_path)?;

        // Update the playlist on disk if we have changed information.
        if tracks != original_tracks {
            debug!("Updating track descriptions for {}", cached_playlist.name);
            data.insert(
                "tracks".to_owned(),
                toml::Value::Array(tracks.iter().cloned().map(toml::Value::Table).collect()),
            );
            fs::write(&source_path, toml_dumps(&data))?;
            cached_playlist.source_mtime = mtime_of(&source_path)?;
        }

        info!("Updating cache for playlist {}", cached_playlist.name);
        // The playlist and its entries are written together. Were the update interrupted in between,
        // the playlist would be cached as up to date with only some of its entries.
        conn.execute_batch("BEGIN IMMEDIATE")?;
        conn.execute(
            "
            INSERT INTO playlists (name, source_mtime, cover_path) VALUES (?1, ?2, ?3)
            ON CONFLICT (name) DO UPDATE SET
                source_mtime = excluded.source_mtime
              , cover_path = excluded.cover_path
            ",
            params![
                cached_playlist.name,
                cached_playlist.source_mtime,
                cached_playlist.cover_path.as_deref().map(path_str),
            ],
        )?;
        conn.execute(
            "DELETE FROM playlists_tracks WHERE playlist_name = ?1",
            [&cached_playlist.name],
        )?;
        let mut insert = conn.prepare(
            "INSERT INTO playlists_tracks (playlist_name, track_id, position, missing) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (position, trk) in tracks.iter().enumerate() {
            insert.execute(params![
                cached_playlist.name,
                toml_entry_str(trk, "uuid", &source_path)?,
                position as i64 + 1,
                toml_entry_missing(trk),
            ])?;
        }
        drop(insert);
        conn.execute_batch("COMMIT")?;
    }

    debug!("playlist update loop time {:?}", loop_start.elapsed());
    Ok(())
}

pub fn update_cache_evict_nonexistent_playlists(c: &Config) -> Result<()> {
    let _lock = write_lock(c)?;
    debug!("Evicting cached playlists that are not on disk");
    let playlist_names = list_names_on_disk(&c.music_source_dir.join("!playlists"))?;
    let conn = connect(c)?;
    let mut stmt = conn.prepare(
        "
        DELETE FROM playlists
        WHERE name NOT IN rarray(?1)
        RETURNING name
        ",
    )?;
    for name in stmt.query_map([array(playlist_names)], |row| row.get::<_, String>(0))? {
        info!("Evicted missing playlist {} from cache", name?);
    }
    Ok(())
}

/// The filters of `filter_releases`. A release must match all of the filters that are set.
#[derive(Debug, Clone)]
pub struct ReleaseFilter<'a> {
    pub release_artist: Option<&'a str>,
    pub all_artist: Option<&'a str>,
    pub genre: Option<&'a str>,
    pub descriptor: Option<&'a str>,
    pub label: Option<&'a str>,
    pub release_type: Option<&'a str>,
    pub new: Option<bool>,
    pub favorite: Option<bool>,
    pub include_loose_tracks: bool,
}

impl Default for ReleaseFilter<'_> {
    fn default() -> Self {
        Self {
            release_artist: None,
            all_artist: None,
            genre: None,
            descriptor: None,
            label: None,
            release_type: None,
            new: None,
            favorite: None,
            include_loose_tracks: true,
        }
    }
}

/// The filters of `filter_tracks`. A track must match all of the filters that are set.
#[derive(Debug, Clone, Default)]
pub struct TrackFilter<'a> {
    pub track_artist: Option<&'a str>,
    pub release_artist: Option<&'a str>,
    pub all_artist: Option<&'a str>,
    pub genre: Option<&'a str>,
    pub descriptor: Option<&'a str>,
    pub label: Option<&'a str>,
    pub new: Option<bool>,
    pub favorite: Option<bool>,
    pub track_ids: Option<&'a [String]>,
}

/// A filter that is set to an empty string is not set.
fn set_filter(x: Option<&str>) -> Option<&str> {
    x.filter(|x| !x.is_empty())
}

fn genre_and_children(genre: &str) -> Rc<Vec<Value>> {
    array(
        [genre]
            .into_iter()
            .chain(transitive_child_genres(genre).unwrap_or_default().iter().copied()),
    )
}

pub fn filter_releases(c: &Config, filter: &ReleaseFilter<'_>) -> Result<Vec<Release>> {
    let mut query = "SELECT * FROM releases_view rv WHERE 1=1".to_owned();
    let mut args: Vec<Arg> = vec![];
    if !filter.include_loose_tracks {
        query += " AND rv.releasetype <> 'loosetrack'";
    }
    if let Some(artist) = set_filter(filter.release_artist) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_artists ra
                WHERE ra.release_id = rv.id AND ra.artist IN rarray(?)
            )
        ";
        args.push(Arg::from(array(get_all_artist_aliases(c, artist))));
    }
    if let Some(artist) = set_filter(filter.all_artist) {
        query += "
            AND (
                EXISTS (
                    SELECT * FROM releases_artists
                    WHERE release_id = id AND artist IN rarray(?)
                )
                OR EXISTS (
                    SELECT * FROM releases_artists
                    WHERE release_id = id AND artist IN rarray(?)
                )
            )
        ";
        let artists = array(get_all_artist_aliases(c, artist));
        args.push(Arg::from(artists.clone()));
        args.push(Arg::from(artists));
    }
    if let Some(genre) = set_filter(filter.genre) {
        query += "
            AND (
                EXISTS (
                    SELECT * FROM releases_genres
                    WHERE release_id = id AND genre IN rarray(?)
                )
                OR EXISTS (
                    SELECT * FROM releases_secondary_genres
                    WHERE release_id = id AND genre IN rarray(?)
                )
            )
        ";
        let genres = genre_and_children(genre);
        args.push(Arg::from(genres.clone()));
        args.push(Arg::from(genres));
    }
    if let Some(descriptor) = set_filter(filter.descriptor) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_descriptors
                WHERE release_id = id AND descriptor = ?
            )
        ";
        args.push(Arg::from(descriptor.to_owned()));
    }
    if let Some(label) = set_filter(filter.label) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_labels
                WHERE release_id = id AND label IN rarray(?)
            )
        ";
        args.push(Arg::from(array(get_all_label_aliases(c, label))));
    }
    if let Some(release_type) = set_filter(filter.release_type) {
        query += " AND rv.releasetype = ?";
        args.push(Arg::from(release_type.to_owned()));
    }
    if let Some(new) = filter.new {
        query += " AND new = ?";
        args.push(Arg::from(new));
    }
    if let Some(favorite) = filter.favorite {
        query += " AND favorite = ?";
        args.push(Arg::from(favorite));
    }
    query += " ORDER BY source_path";

    let conn = connect(c)?;
    query_releases(c, &conn, &query, &args)
}

pub fn filter_tracks(c: &Config, filter: &TrackFilter<'_>) -> Result<Vec<Track>> {
    let mut query = "SELECT * FROM tracks_view tv WHERE 1=1".to_owned();
    let mut args: Vec<Arg> = vec![];
    if let Some(track_ids) = filter.track_ids {
        query += " AND tv.id IN rarray(?)";
        args.push(Arg::from(array(track_ids)));
    }
    if let Some(artist) = set_filter(filter.track_artist) {
        query += "
            AND EXISTS (
                SELECT * FROM tracks_artists ta
                WHERE ta.track_id = tv.id AND ta.artist IN rarray(?)
            )
        ";
        args.push(Arg::from(array(get_all_artist_aliases(c, artist))));
    }
    if let Some(artist) = set_filter(filter.release_artist) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_artists ra
                WHERE ra.release_id = tv.release_id AND ra.artist IN rarray(?)
            )
        ";
        args.push(Arg::from(array(get_all_artist_aliases(c, artist))));
    }
    if let Some(artist) = set_filter(filter.all_artist) {
        query += "
            AND (
                EXISTS (
                    SELECT * FROM tracks_artists ta
                    WHERE ta.track_id = tv.id AND ta.artist IN rarray(?)
                )
                OR EXISTS (
                    SELECT * FROM releases_artists ra
                    WHERE ra.release_id = tv.release_id AND ra.artist IN rarray(?)
                )
            )
        ";
        let artists = array(get_all_artist_aliases(c, artist));
        args.push(Arg::from(artists.clone()));
        args.push(Arg::from(artists));
    }
    if let Some(genre) = set_filter(filter.genre) {
        query += "
            AND (
                EXISTS (
                    SELECT * FROM releases_genres rg
                    WHERE rg.release_id = tv.release_id AND rg.genre IN rarray(?)
                )
                OR EXISTS (
                    SELECT * FROM releases_secondary_genres rsg
                    WHERE rsg.release_id = tv.release_id AND rsg.genre IN rarray(?)
                )
            )
        ";
        let genres = genre_and_children(genre);
        args.push(Arg::from(genres.clone()));
        args.push(Arg::from(genres));
    }
    if let Some(descriptor) = set_filter(filter.descriptor) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_descriptors rd
                WHERE rd.release_id = tv.release_id AND rd.descriptor = ?
            )
        ";
        args.push(Arg::from(descriptor.to_owned()));
    }
    if let Some(label) = set_filter(filter.label) {
        query += "
            AND EXISTS (
                SELECT * FROM releases_labels rl
                WHERE rl.release_id = tv.release_id AND rl.label IN rarray(?)
            )
        ";
        args.push(Arg::from(array(get_all_label_aliases(c, label))));
    }
    if let Some(new) = filter.new {
        query += " AND new = ?";
        args.push(Arg::from(new));
    }
    if let Some(favorite) = filter.favorite {
        query += " AND favorite = ?";
        args.push(Arg::from(favorite));
    }
    query += " ORDER BY source_path";

    let conn = connect(c)?;
    query_tracks(c, &conn, &query, &args)
}

/// Run a query over the releases view.
fn query_releases(c: &Config, conn: &Connection, query: &str, args: &[Arg]) -> Result<Vec<Release>> {
    let mut stmt = conn.prepare(query)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let mut releases = vec![];
    while let Some(row) = rows.next()? {
        releases.push(cached_release_from_view(c, row, true)?);
    }
    Ok(releases)
}

/// Run a query over the tracks view, and fetch the releases of the tracks that it returns.
fn query_tracks(c: &Config, conn: &Connection, query: &str, args: &[Arg]) -> Result<Vec<Track>> {
    // The tracks cannot be built until their releases are known, so hold on to the rows.
    let mut stmt = conn.prepare(query)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let mut trackrows: Vec<(String, Track)> = vec![];
    let placeholder = Arc::new(placeholder_release());
    while let Some(row) = rows.next()? {
        trackrows.push((
            row.get("release_id")?,
            cached_track_from_view(c, row, placeholder.clone(), true)?,
        ));
    }

    let release_ids = array(uniq(trackrows.iter().map(|(release_id, _)| release_id.as_str())));
    let releases_map: HashMap<String, Arc<Release>> = query_releases(
        c,
        conn,
        "SELECT * FROM releases_view WHERE id IN rarray(?1)",
        &[Arg::from(release_ids)],
    )?
    .into_iter()
    .map(|release| (release.id.clone(), Arc::new(release)))
    .collect();

    Ok(trackrows
        .into_iter()
        .filter_map(|(release_id, mut track)| {
            // The foreign key guarantees that the release exists.
            track.release = releases_map.get(&release_id)?.clone();
            Some(track)
        })
        .collect())
}

/// Stands in for the release of a track until the release is fetched.
fn placeholder_release() -> Release {
    Release {
        id: String::new(),
        source_path: PathBuf::new(),
        cover_image_path: None,
        added_at: String::new(),
        datafile_mtime: String::new(),
        releasetitle: String::new(),
        releasetype: String::new(),
        releasedate: None,
        originaldate: None,
        compositiondate: None,
        recordingdate: None,
        edition: None,
        catalognumber: None,
        media: None,
        new: true,
        favorite: false,
        rating: None,
        disctotal: 0,
        genres: vec![],
        parent_genres: vec![],
        secondary_genres: vec![],
        parent_secondary_genres: vec![],
        descriptors: vec![],
        labels: vec![],
        releaseartists: ArtistMapping::default(),
        metahash: String::new(),
    }
}

/// Fetch data associated with given release IDs. Pass None to fetch all.
pub fn list_releases(c: &Config, release_ids: Option<&[String]>, include_loose_tracks: bool) -> Result<Vec<Release>> {
    let mut query = "SELECT * FROM releases_view WHERE 1=1".to_owned();
    let mut args: Vec<Arg> = vec![];
    if let Some(release_ids) = release_ids {
        query += " AND id IN rarray(?)";
        args.push(Arg::from(array(release_ids)));
    }
    if !include_loose_tracks {
        query += " AND releasetype <> 'loosetrack'";
    }
    query += " ORDER BY source_path";
    let conn = connect(c)?;
    query_releases(c, &conn, &query, &args)
}

pub fn get_release(c: &Config, release_id: &str) -> Result<Option<Release>> {
    let conn = connect(c)?;
    let release = query_releases(
        c,
        &conn,
        "SELECT * FROM releases_view WHERE id = ?1",
        &[Arg::from(release_id.to_owned())],
    )?;
    Ok(release.into_iter().next())
}

/// Get a human-readable identifier for a release suitable for logging.
pub fn get_release_logtext(c: &Config, release_id: &str) -> Result<Option<String>> {
    let conn = connect(c)?;
    let row = conn
        .query_row(
            "SELECT releasetitle, releasedate, releaseartist_names, releaseartist_roles FROM releases_view WHERE id = ?1",
            [release_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(title, releasedate, names, roles)| {
        make_release_logtext(
            &title,
            releasedate.and_then(|x| MusicDate::parse(&x)),
            &unpack_artists(c, &names, &roles, true),
        )
    }))
}

pub fn make_release_logtext(title: &str, releasedate: Option<MusicDate>, artists: &ArtistMapping) -> String {
    let mut logtext = format!("{} - ", artistsfmt(artists, &[]));
    if let Some(releasedate) = releasedate {
        logtext += &format!("{}. ", releasedate.year);
    }
    logtext + title
}

/// Fetch data associated with given track IDs. Pass None to fetch all.
pub fn list_tracks(c: &Config, track_ids: Option<&[String]>) -> Result<Vec<Track>> {
    let mut query = "SELECT * FROM tracks_view".to_owned();
    let mut args: Vec<Arg> = vec![];
    if let Some(track_ids) = track_ids {
        query += " WHERE id IN rarray(?)";
        args.push(Arg::from(array(track_ids)));
    }
    query += " ORDER BY source_path";
    let conn = connect(c)?;
    query_tracks(c, &conn, &query, &args)
}

pub fn get_track(c: &Config, uuid: &str) -> Result<Option<Track>> {
    let conn = connect(c)?;
    let track = query_tracks(
        c,
        &conn,
        "SELECT * FROM tracks_view WHERE id = ?1",
        &[Arg::from(uuid.to_owned())],
    )?;
    Ok(track.into_iter().next())
}

const TRACKS_OF_RELEASE_ORDER: &str = "ORDER BY release_id, FORMAT('%4d.%4d', discnumber, tracknumber)";

pub fn get_tracks_of_release(c: &Config, release: &Arc<Release>) -> Result<Vec<Track>> {
    Ok(get_tracks_of_releases(c, std::slice::from_ref(release))?
        .into_iter()
        .flat_map(|(_, tracks)| tracks)
        .collect())
}

pub fn get_tracks_of_releases(c: &Config, releases: &[Arc<Release>]) -> Result<Vec<(Arc<Release>, Vec<Track>)>> {
    let releases_map: HashMap<&str, &Arc<Release>> = releases.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut tracks_map: HashMap<String, Vec<Track>> = HashMap::new();
    {
        let conn = connect(c)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM tracks_view WHERE release_id IN rarray(?1) {TRACKS_OF_RELEASE_ORDER}"
        ))?;
        let mut rows = stmt.query([array(releases.iter().map(|r| &r.id))])?;
        while let Some(row) = rows.next()? {
            let release_id: String = row.get("release_id")?;
            let release = releases_map[release_id.as_str()];
            let track = cached_track_from_view(c, row, release.clone(), true)?;
            tracks_map.entry(release_id).or_default().push(track);
        }
    }
    Ok(releases
        .iter()
        .map(|release| {
            (
                release.clone(),
                tracks_map.get(&release.id).cloned().unwrap_or_default(),
            )
        })
        .collect())
}

/// A release that some tracks belong to, with all of its tracks, as returned by
/// `list_releases_of_tracks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseOfTracks {
    pub release_id: String,
    pub source_path: PathBuf,
    pub disctotal: i64,
    /// All of the tracks of the release, as a map of track ID to source path, ordered by path.
    pub tracks: IndexMap<String, PathBuf>,
}

/// Fetch the releases that the given tracks belong to.
pub fn list_releases_of_tracks(c: &Config, track_ids: &[String]) -> Result<Vec<ReleaseOfTracks>> {
    // The source path, the disc total, and the (path, ID) of each track of a release.
    type Found = (PathBuf, i64, Vec<(PathBuf, String)>);
    let mut releases: IndexMap<String, Found> = IndexMap::new();
    {
        let conn = connect(c)?;
        let mut stmt = conn.prepare(
            "
            SELECT
                t.id AS track_id
              , t.source_path AS track_path
              , r.id AS release_id
              , r.source_path AS release_path
              , r.disctotal
            FROM tracks t
            JOIN releases r ON r.id = t.release_id
            WHERE t.release_id IN (
                SELECT release_id FROM tracks WHERE id IN rarray(?1)
            )
            ",
        )?;
        let mut rows = stmt.query([array(track_ids)])?;
        while let Some(row) = rows.next()? {
            let release_path: String = row.get("release_path")?;
            let track_path: String = row.get("track_path")?;
            let disctotal: i64 = row.get("disctotal")?;
            releases
                .entry(row.get("release_id")?)
                .or_insert_with(|| (PathBuf::from(release_path), disctotal, vec![]))
                .2
                .push((PathBuf::from(track_path), row.get("track_id")?));
        }
    }
    Ok(releases
        .into_iter()
        .map(|(release_id, (source_path, disctotal, mut tracks))| {
            // Sort as paths, like the cache update does, so that we agree with it on the first
            // track.
            tracks.sort();
            ReleaseOfTracks {
                release_id,
                source_path,
                disctotal,
                tracks: tracks.into_iter().map(|(path, track_id)| (track_id, path)).collect(),
            }
        })
        .collect())
}

/// Fetch the tracks that a reflush has work to do on: the IDs of the tracks whose tags a flush
/// would change, and the IDs of the tracks that have an embedded image.
pub fn list_reflushable_track_ids(c: &Config) -> Result<(HashSet<String>, HashSet<String>)> {
    let mut needing_tag_flush = HashSet::new();
    let mut with_embedded_art = HashSet::new();
    let conn = connect(c)?;
    let mut stmt = conn.prepare(
        "SELECT id, needs_tag_flush, has_embedded_art FROM tracks WHERE needs_tag_flush OR has_embedded_art",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if row.get(1)? {
            needing_tag_flush.insert(id.clone());
        }
        if row.get(2)? {
            with_embedded_art.insert(id);
        }
    }
    Ok((needing_tag_flush, with_embedded_art))
}

/// Whether a query returns a row.
fn row_exists(c: &Config, query: &str, args: &[Arg]) -> Result<bool> {
    let conn = connect(c)?;
    Ok(conn.prepare(query)?.exists(rusqlite::params_from_iter(args))?)
}

pub fn track_within_release(c: &Config, track_id: &str, release_id: &str) -> Result<bool> {
    row_exists(
        c,
        "SELECT 1 FROM tracks WHERE id = ?1 AND release_id = ?2",
        &[Arg::from(track_id.to_owned()), Arg::from(release_id.to_owned())],
    )
}

pub fn track_within_playlist(c: &Config, track_id: &str, playlist_name: &str) -> Result<bool> {
    row_exists(
        c,
        "
        SELECT 1
        FROM tracks t
        JOIN playlists_tracks pt ON pt.track_id = t.id AND pt.playlist_name = ?1
        WHERE t.id = ?2
        ",
        &[Arg::from(playlist_name.to_owned()), Arg::from(track_id.to_owned())],
    )
}

pub fn release_within_collage(c: &Config, release_id: &str, collage_name: &str) -> Result<bool> {
    row_exists(
        c,
        "
        SELECT 1
        FROM releases t
        JOIN collages_releases pt ON pt.release_id = t.id AND pt.collage_name = ?1
        WHERE t.id = ?2
        ",
        &[Arg::from(collage_name.to_owned()), Arg::from(release_id.to_owned())],
    )
}

/// Get a human-readable identifier for a track suitable for logging.
pub fn get_track_logtext(c: &Config, track_id: &str) -> Result<Option<String>> {
    let conn = connect(c)?;
    let row = conn
        .query_row(
            "
            SELECT
                t.tracktitle
              , t.source_path
              , t.trackartist_names
              , t.trackartist_roles
              , r.releasedate
            FROM tracks_view t
            JOIN releases_view r ON r.id = t.release_id
            WHERE t.id = ?1
            ",
            [track_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(title, source_path, names, roles, releasedate)| {
        make_track_logtext(
            &title,
            &unpack_artists(c, &names, &roles, true),
            releasedate.and_then(|x| MusicDate::parse(&x)),
            &path_suffix(Path::new(&source_path)),
        )
    }))
}

/// The file extension with its leading dot.
fn path_suffix(p: &Path) -> String {
    p.extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default()
}

pub fn make_track_logtext(
    title: &str,
    artists: &ArtistMapping,
    releasedate: Option<MusicDate>,
    suffix: &str,
) -> String {
    let title = if title.is_empty() { "Unknown Title" } else { title };
    let mut rval = format!("{} - {title}", artistsfmt(artists, &[]));
    if let Some(releasedate) = releasedate {
        rval += &format!(" [{}]", releasedate.year);
    }
    rval + suffix
}

/// Fetch the first column of the rows of a query.
fn query_strings(c: &Config, query: &str, args: &[Arg]) -> Result<Vec<String>> {
    let conn = connect(c)?;
    let mut stmt = conn.prepare(query)?;
    let values = stmt
        .query_map(rusqlite::params_from_iter(args), |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(values)
}

pub fn list_playlists(c: &Config) -> Result<Vec<String>> {
    query_strings(c, "SELECT DISTINCT name FROM playlists", &[])
}

pub fn get_playlist(c: &Config, playlist_name: &str) -> Result<Option<Playlist>> {
    let conn = connect(c)?;
    let playlist = conn
        .query_row(
            "SELECT name, source_mtime, cover_path FROM playlists WHERE name = ?1",
            [playlist_name],
            |row| {
                Ok(Playlist {
                    name: row.get("name")?,
                    source_mtime: row.get("source_mtime")?,
                    cover_path: optional_path(row, "cover_path")?,
                })
            },
        )
        .optional()?;
    Ok(playlist)
}

pub fn get_playlist_tracks(c: &Config, playlist_name: &str) -> Result<Vec<Track>> {
    let conn = connect(c)?;
    query_tracks(
        c,
        &conn,
        "
        SELECT t.*
        FROM tracks_view t
        JOIN playlists_tracks pt ON pt.track_id = t.id
        WHERE pt.playlist_name = ?1 AND NOT pt.missing
        ORDER BY pt.position ASC
        ",
        &[Arg::from(playlist_name.to_owned())],
    )
}

pub fn list_collages(c: &Config) -> Result<Vec<String>> {
    query_strings(c, "SELECT DISTINCT name FROM collages", &[])
}

pub fn get_collage(c: &Config, collage_name: &str) -> Result<Option<Collage>> {
    let conn = connect(c)?;
    let collage = conn
        .query_row(
            "SELECT name, source_mtime FROM collages WHERE name = ?1",
            [collage_name],
            |row| {
                Ok(Collage {
                    name: row.get("name")?,
                    source_mtime: row.get("source_mtime")?,
                })
            },
        )
        .optional()?;
    Ok(collage)
}

pub fn get_collage_releases(c: &Config, collage_name: &str) -> Result<Vec<Release>> {
    let conn = connect(c)?;
    query_releases(
        c,
        &conn,
        "
        SELECT r.*
        FROM releases_view r
        JOIN collages_releases cr ON cr.release_id = r.id
        WHERE cr.collage_name = ?1 AND NOT cr.missing
        ORDER BY cr.position ASC
        ",
        &[Arg::from(collage_name.to_owned())],
    )
}

/// List the releases that are in any of the collages. Pass None for `release_ids` to list all of
/// them, or the releases to look for.
pub fn list_release_ids_in_collages(
    c: &Config,
    collage_names: &[String],
    release_ids: Option<&[String]>,
) -> Result<HashSet<String>> {
    let mut query = "
        SELECT DISTINCT release_id
        FROM collages_releases
        WHERE missing = false AND collage_name IN rarray(?1)
    "
    .to_owned();
    let mut args = vec![Arg::from(array(collage_names))];
    if let Some(release_ids) = release_ids {
        query += " AND release_id IN rarray(?2)";
        args.push(Arg::from(array(release_ids)));
    }
    Ok(query_strings(c, &query, &args)?.into_iter().collect())
}

/// List the tracks that are in any of the playlists. Pass None for `track_ids` to list all of
/// them, or the tracks to look for.
pub fn list_track_ids_in_playlists(
    c: &Config,
    playlist_names: &[String],
    track_ids: Option<&[String]>,
) -> Result<HashSet<String>> {
    let mut query = "
        SELECT DISTINCT track_id
        FROM playlists_tracks
        WHERE missing = false AND playlist_name IN rarray(?1)
    "
    .to_owned();
    let mut args = vec![Arg::from(array(playlist_names))];
    if let Some(track_ids) = track_ids {
        query += " AND track_id IN rarray(?2)";
        args.push(Arg::from(array(track_ids)));
    }
    Ok(query_strings(c, &query, &args)?.into_iter().collect())
}

pub fn list_artists(c: &Config) -> Result<Vec<String>> {
    query_strings(c, "SELECT DISTINCT artist FROM releases_artists", &[])
}

pub fn artist_exists(c: &Config, artist: &str) -> Result<bool> {
    row_exists(
        c,
        "SELECT 1 FROM releases_artists WHERE artist IN rarray(?1)",
        &[Arg::from(array(get_all_artist_aliases(c, artist)))],
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GenreEntry {
    pub genre: String,
    pub only_new_releases: bool,
}

/// Fetch the first column of a query, and whether its second column is null.
fn query_only_new_releases(c: &Config, query: &str) -> Result<Vec<(String, bool)>> {
    let conn = connect(c)?;
    let mut stmt = conn.prepare(query)?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?.is_none())))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// List the genres of the releases and their parent genres. The genres are in alphabetical order,
/// and each parent genre is listed where its first child genre is.
pub fn list_genres(c: &Config) -> Result<Vec<GenreEntry>> {
    let rows = query_only_new_releases(
        c,
        "
        SELECT rg.genre, MIN(r.id) AS has_non_new_release
        FROM releases_genres rg
        LEFT JOIN releases r ON r.id = rg.release_id AND NOT r.new
        GROUP BY rg.genre
        ORDER BY rg.genre
        ",
    )?;
    let mut rval: IndexMap<String, bool> = IndexMap::new();
    for (genre, only_new_releases) in rows {
        rval.insert(genre.clone(), only_new_releases);
        for g in transitive_parent_genres(&genre).unwrap_or_default() {
            // We are accumulating here whether any release of this genre is not-new. Thus, if a
            // past iteration had a not-new release, make sure the accumulator stays false. And
            // if we have a not-new release this time, set it false. Otherwise, keep it true.
            let had_non_new_release = rval.get(*g) == Some(&false);
            rval.insert((*g).to_owned(), !had_non_new_release && only_new_releases);
        }
    }
    Ok(rval
        .into_iter()
        .map(|(genre, only_new_releases)| GenreEntry {
            genre,
            only_new_releases,
        })
        .collect())
}

pub fn genre_exists(c: &Config, genre: &str) -> Result<bool> {
    row_exists(
        c,
        "SELECT 1 FROM releases_genres WHERE genre IN rarray(?1)",
        &[Arg::from(genre_and_children(genre))],
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DescriptorEntry {
    pub descriptor: String,
    pub only_new_releases: bool,
}

pub fn list_descriptors(c: &Config) -> Result<Vec<DescriptorEntry>> {
    let rows = query_only_new_releases(
        c,
        "
        SELECT rd.descriptor, MIN(r.id) AS has_non_new_release
        FROM releases_descriptors rd
        LEFT JOIN releases r ON r.id = rd.release_id AND NOT r.new
        GROUP BY rd.descriptor
        ",
    )?;
    Ok(rows
        .into_iter()
        .map(|(descriptor, only_new_releases)| DescriptorEntry {
            descriptor,
            only_new_releases,
        })
        .collect())
}

pub fn descriptor_exists(c: &Config, descriptor: &str) -> Result<bool> {
    row_exists(
        c,
        "SELECT 1 FROM releases_descriptors WHERE descriptor = ?1",
        &[Arg::from(descriptor.to_owned())],
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LabelEntry {
    pub label: String,
    pub only_new_releases: bool,
}

pub fn list_labels(c: &Config) -> Result<Vec<LabelEntry>> {
    let rows = query_only_new_releases(
        c,
        "
        SELECT rl.label, MIN(r.id) AS has_non_new_release
        FROM releases_labels rl
        LEFT JOIN releases r ON r.id = rl.release_id AND NOT r.new
        GROUP BY rl.label
        ",
    )?;
    Ok(rows
        .into_iter()
        .map(|(label, only_new_releases)| LabelEntry {
            label,
            only_new_releases,
        })
        .collect())
}

pub fn label_exists(c: &Config, label: &str) -> Result<bool> {
    row_exists(
        c,
        "SELECT 1 FROM releases_labels WHERE label IN rarray(?1)",
        &[Arg::from(array(get_all_label_aliases(c, label)))],
    )
}

/// The entities whose names `list_case_variants` compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseVariantEntity {
    Artist,
    Genre,
    Label,
}

/// List the artists, genres, or labels whose name equals the passed in name when ignoring case.
/// This includes the main names of aliases and parent genres, which may not be tagged on any
/// release.
pub fn list_case_variants(c: &Config, entity: CaseVariantEntity, name: &str) -> Result<Vec<String>> {
    let (query, mut names): (&str, HashSet<String>) = match entity {
        CaseVariantEntity::Artist => (
            "SELECT artist FROM releases_artists UNION SELECT artist FROM tracks_artists",
            c.artist_aliases_map.keys().cloned().collect(),
        ),
        CaseVariantEntity::Genre => (
            "SELECT genre FROM releases_genres UNION SELECT genre FROM releases_secondary_genres",
            TRANSITIVE_CHILD_GENRES
                .iter()
                .map(|(genre, _)| (*genre).to_owned())
                .collect(),
        ),
        CaseVariantEntity::Label => (
            "SELECT DISTINCT label FROM releases_labels",
            c.label_aliases_map.keys().cloned().collect(),
        ),
    };
    names.extend(query_strings(c, query, &[])?);
    let lowered = name.to_lowercase();
    let mut variants: Vec<String> = names.into_iter().filter(|x| x.to_lowercase() == lowered).collect();
    variants.sort();
    Ok(variants)
}

/// Split the stringly-encoded arrays from the database by the sentinel character.
fn split(xs: &str) -> Vec<String> {
    if xs.is_empty() {
        return vec![];
    }
    xs.split(" ¬ ").map(str::to_owned).collect()
}

/// Unpack the artists of a release or track from the two " ¬ "-delimited lists that the views
/// return them as: the names, and the role of each name.
///
/// With `aliases`, the artists that each artist is an alias of are added to its role, in the order
/// that the configuration lists them in.
fn unpack_artists(c: &Config, names: &str, roles: &str, aliases: bool) -> ArtistMapping {
    let mut mapping = ArtistMapping::default();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (name, role) in split(names).into_iter().zip(split(roles)) {
        let role_artists = match role.as_str() {
            "main" => &mut mapping.main,
            "guest" => &mut mapping.guest,
            "remixer" => &mut mapping.remixer,
            "producer" => &mut mapping.producer,
            "composer" => &mut mapping.composer,
            "conductor" => &mut mapping.conductor,
            "djmixer" => &mut mapping.djmixer,
            // The schema only allows the roles above.
            _ => continue,
        };
        role_artists.push(Artist::new(name.clone()));
        seen.insert((name.clone(), role.clone()));
        if !aliases {
            continue;
        }

        // Get all immediate and transitive artist aliases.
        let mut unvisited: VecDeque<String> = VecDeque::from([name]);
        while let Some(cur) = unvisited.pop_front() {
            for alias in c.artist_aliases_parents_map.get(&cur).into_iter().flatten() {
                if seen.insert((alias.clone(), role.clone())) {
                    role_artists.push(Artist {
                        name: alias.clone(),
                        alias: true,
                    });
                    unvisited.push_back(alias.clone());
                }
            }
        }
    }
    mapping
}

/// Walk an alias map from a name. The name itself is returned first; its immediate and transitive
/// aliases follow.
fn get_all_aliases(aliases_map: &IndexMap<String, Vec<String>>, x: &str) -> Vec<String> {
    let mut aliases: Vec<String> = vec![];
    let mut unvisited: VecDeque<&str> = VecDeque::from([x]);
    while let Some(cur) = unvisited.pop_front() {
        if aliases.iter().any(|a| a == cur) {
            continue;
        }
        aliases.push(cur.to_owned());
        unvisited.extend(aliases_map.get(cur).into_iter().flatten().map(String::as_str));
    }
    aliases
}

/// Includes transitive aliases.
fn get_all_artist_aliases(c: &Config, x: &str) -> Vec<String> {
    get_all_aliases(&c.artist_aliases_map, x)
}

/// Includes transitive aliases.
fn get_all_label_aliases(c: &Config, x: &str) -> Vec<String> {
    get_all_aliases(&c.label_aliases_map, x)
}

fn get_parent_genres(genres: &[String]) -> Vec<String> {
    let mut rval: Vec<String> = uniq(
        genres
            .iter()
            .flat_map(|g| transitive_parent_genres(g).unwrap_or_default())
            .map(|g| (*g).to_owned()),
    );
    rval.sort();
    rval
}

/// In order to have performant substring search, we use FTS and hack it such that every character
/// is a token. We use "¬" as our separator character, hoping that it is not used in any metadata.
pub fn process_string_for_fts(x: &str) -> String {
    let mut out = String::with_capacity(x.len() * 3);
    for (i, c) in x.chars().enumerate() {
        if i > 0 {
            out.push('¬');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A directory for one test, which holds its configuration file, source directory, and cache.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "music-cache-test-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let dir = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("source")).unwrap();
            fs::create_dir_all(dir.join("cache")).unwrap();
            Self(dir)
        }

        fn config(&self) -> Config {
            let path = self.0.join("config.toml");
            let text = format!(
                "music_source_dir = \"{0}/source\"\ncache_dir = \"{0}/cache\"\nvfs.mount_dir = \"{0}/mount\"\n\
                 max_proc = 4\n",
                self.0.display()
            );
            fs::write(&path, text).unwrap();
            Config::parse(Some(&path)).unwrap()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn testdata(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)
    }

    fn count(c: &Config, table: &str) -> i64 {
        connect(c)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))
            .unwrap()
    }

    fn release_ids(c: &Config) -> Vec<String> {
        list_releases(c, None, true)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    fn track_ids(c: &Config) -> Vec<String> {
        list_tracks(c, None).unwrap().into_iter().map(|t| t.id).collect()
    }

    /// The largest number of parameters that a SQLite statement takes. A statement with one
    /// parameter per ID fails with "too many SQL variables" on a list that is longer than this.
    const SQLITE_MAX_VARIABLE_NUMBER: usize = 32766;

    #[test]
    fn test_unpack_artists() {
        let dir = TestDir::new();
        let c = dir.config();
        let names = |artists: &[Artist]| artists.iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        let m = unpack_artists(
            &c,
            "Rose ¬ Lisa ¬ Jisoo ¬ Jennie",
            "main ¬ guest ¬ producer ¬ main",
            false,
        );
        assert_eq!(names(&m.main), ["Rose", "Jennie"]);
        assert_eq!(names(&m.guest), ["Lisa"]);
        assert_eq!(names(&m.producer), ["Jisoo"]);
        assert_eq!(unpack_artists(&c, "", "", false), ArtistMapping::default());
    }

    #[test]
    fn test_update_cache_of_ten_thousand_releases() {
        let dir = TestDir::new();
        let c = dir.config();
        maybe_invalidate_cache_database(&c).unwrap();
        let track = testdata("Tagger/track5.opus.ogg");
        for i in 0..10_000 {
            let release = c.music_source_dir.join(format!("Release {i:05}"));
            fs::create_dir(&release).unwrap();
            fs::copy(&track, release.join("01.opus")).unwrap();
        }
        // A collage of every release, so that the update of the releases updates a collage whose
        // list of releases is as long as the library.
        fs::create_dir_all(c.music_source_dir.join("!collages")).unwrap();

        update_cache(&c, false, false).unwrap();
        let releases = list_releases(&c, None, true).unwrap();
        assert_eq!(releases.len(), 10_000);
        let tracks = list_tracks(&c, None).unwrap();
        assert_eq!(tracks.len(), 10_000);
        assert_eq!(count(&c, "releases_genres"), 20_000);
        assert_eq!(count(&c, "tracks_artists"), 140_000);
        assert_eq!(count(&c, "rules_engine_fts"), 10_000);

        let entries: String = releases
            .iter()
            .map(|r| format!("[[releases]]\nuuid = \"{}\"\ndescription_meta = \"stale\"\n\n", r.id))
            .collect();
        fs::write(c.music_source_dir.join("!collages/Everything.toml"), entries).unwrap();
        fs::create_dir_all(c.music_source_dir.join("!playlists")).unwrap();
        let entries: String = tracks
            .iter()
            .map(|t| format!("[[tracks]]\nuuid = \"{}\"\ndescription_meta = \"stale\"\n\n", t.id))
            .collect();
        fs::write(c.music_source_dir.join("!playlists/Everything.toml"), entries).unwrap();

        // A forced update rewrites every row and every relation of the library at once.
        update_cache(&c, true, true).unwrap();
        // The releases and the tracks keep their IDs. A comparison of lists this long must not
        // print them when it fails.
        let all_release_ids: Vec<String> = releases.iter().map(|r| r.id.clone()).collect();
        let all_track_ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
        assert!(release_ids(&c) == all_release_ids);
        assert!(track_ids(&c) == all_track_ids);
        assert_eq!(get_collage_releases(&c, "Everything").unwrap().len(), 10_000);
        assert_eq!(get_playlist_tracks(&c, "Everything").unwrap().len(), 10_000);
        assert_eq!(count(&c, "tracks_artists"), 140_000);
        assert_eq!(count(&c, "rules_engine_fts"), 10_000);

        // Every release but one is evicted when its directory is gone.
        let kept = c.music_source_dir.join("kept");
        fs::create_dir(&kept).unwrap();
        for r in &releases[1..] {
            fs::rename(&r.source_path, kept.join(r.source_path.file_name().unwrap())).unwrap();
        }
        fs::rename(&kept, dir.0.join("kept")).unwrap();
        update_cache(&c, false, false).unwrap();
        assert_eq!(release_ids(&c), vec![releases[0].id.clone()]);
        assert_eq!(count(&c, "tracks"), 1);
        assert_eq!(get_collage_releases(&c, "Everything").unwrap().len(), 1);
        assert_eq!(get_playlist_tracks(&c, "Everything").unwrap().len(), 1);
    }

    #[test]
    fn test_reads_of_more_ids_than_sqlite_binds() {
        let dir = TestDir::new();
        let c = dir.config();
        maybe_invalidate_cache_database(&c).unwrap();
        let n = SQLITE_MAX_VARIABLE_NUMBER + 1234;
        {
            let mut conn = connect(&c).unwrap();
            let tx = conn.transaction().unwrap();
            for i in 0..n {
                tx.execute(
                    "
                    INSERT INTO releases
                        (id, source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
                    VALUES (?1, ?2, '0000-01-01T00:00:00+00:00', '999', ?1, 'album', 1, ?1)
                    ",
                    params![format!("r{i:05}"), format!("{}/r{i:05}", c.music_source_dir.display())],
                )
                .unwrap();
                tx.execute(
                    "
                    INSERT INTO tracks
                        (id, source_path, source_mtime, title, release_id, tracknumber, tracktotal, discnumber,
                         duration_seconds, needs_tag_flush, has_embedded_art, metahash)
                    VALUES (?1, ?2, '999', ?1, ?3, '1', 1, '1', 120, false, false, ?1)
                    ",
                    params![
                        format!("t{i:05}"),
                        format!("{}/r{i:05}/01.m4a", c.music_source_dir.display()),
                        format!("r{i:05}"),
                    ],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO releases_artists (release_id, artist, role, position) VALUES (?1, ?2, 'main', 1)",
                    params![format!("r{i:05}"), format!("Artist {i:05}")],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO releases_genres (release_id, genre, position) VALUES (?1, ?2, 1)",
                    params![format!("r{i:05}"), format!("Genre {i:05}")],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO releases_labels (release_id, label, position) VALUES (?1, ?2, 1)",
                    params![format!("r{i:05}"), format!("Label {i:05}")],
                )
                .unwrap();
            }
            tx.execute("INSERT INTO collages (name, source_mtime) VALUES ('All', '999')", [])
                .unwrap();
            tx.execute(
                "
                INSERT INTO collages_releases (collage_name, release_id, position, missing)
                SELECT 'All', id, rowid, false FROM releases
                ",
                [],
            )
            .unwrap();
            tx.execute("INSERT INTO playlists (name, source_mtime) VALUES ('All', '999')", [])
                .unwrap();
            tx.execute(
                "
                INSERT INTO playlists_tracks (playlist_name, track_id, position, missing)
                SELECT 'All', id, rowid, false FROM tracks
                ",
                [],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let release_ids: Vec<String> = (0..n).map(|i| format!("r{i:05}")).collect();
        let track_ids: Vec<String> = (0..n).map(|i| format!("t{i:05}")).collect();
        let ids = |releases: &[Release]| releases.iter().map(|r| r.id.clone()).collect::<Vec<_>>();

        let releases = list_releases(&c, Some(&release_ids), true).unwrap();
        assert_eq!(ids(&releases), release_ids);
        let tracks = list_tracks(&c, Some(&track_ids)).unwrap();
        assert_eq!(tracks.iter().map(|t| t.id.clone()).collect::<Vec<_>>(), track_ids);

        let releases: Vec<Arc<Release>> = releases.into_iter().map(Arc::new).collect();
        let tracks_of_releases = get_tracks_of_releases(&c, &releases).unwrap();
        assert_eq!(tracks_of_releases.len(), n);
        assert!(tracks_of_releases.iter().all(|(_, tracks)| tracks.len() == 1));
        assert_eq!(list_releases_of_tracks(&c, &track_ids).unwrap().len(), n);

        let in_collages = list_release_ids_in_collages(&c, &["All".to_owned()], Some(&release_ids)).unwrap();
        assert_eq!(in_collages, release_ids.iter().cloned().collect());
        let in_playlists = list_track_ids_in_playlists(&c, &["All".to_owned()], Some(&track_ids)).unwrap();
        assert_eq!(in_playlists, track_ids.iter().cloned().collect());

        // No release directory exists, so every release is evicted, by a list of every path.
        update_cache_evict_nonexistent_releases(&c).unwrap();
        assert_eq!(count(&c, "releases"), 0);
        assert_eq!(count(&c, "tracks"), 0);
    }

    use crate::testing::TestLibrary;

    /// The rows of a query, with every value as text.
    fn query(c: &Config, sql: &str) -> Vec<Vec<String>> {
        let conn = connect(c).unwrap();
        let mut stmt = conn.prepare(sql).unwrap();
        let columns = stmt.column_count();
        stmt.query_map([], |row| {
            (0..columns)
                .map(|i| {
                    Ok(match row.get::<_, rusqlite::types::Value>(i)? {
                        rusqlite::types::Value::Null => "NULL".to_owned(),
                        rusqlite::types::Value::Integer(x) => x.to_string(),
                        rusqlite::types::Value::Real(x) => x.to_string(),
                        rusqlite::types::Value::Text(x) => x,
                        rusqlite::types::Value::Blob(x) => format!("{x:?}"),
                    })
                })
                .collect()
        })
        .unwrap()
        .map(|row| row.unwrap())
        .collect()
    }

    /// A list of rows, written out as string literals.
    fn rows(expected: &[&[&str]]) -> Vec<Vec<String>> {
        expected
            .iter()
            .map(|row| row.iter().map(|value| (*value).to_owned()).collect())
            .collect()
    }

    fn execute_batch(c: &Config, sql: &str) {
        connect(c).unwrap().execute_batch(sql).unwrap();
    }

    const STALE_SCHEMA_HASH: &str = "
        CREATE TABLE _schema_hash (
            schema_hash TEXT
          , config_hash TEXT
          , version TEXT
          , PRIMARY KEY (schema_hash, config_hash, version)
        );
        INSERT INTO _schema_hash (schema_hash, config_hash, version) VALUES ('haha', 'lala', 'blabla');
    ";

    /// The cache is created with the current schema, and a cache of another schema, configuration,
    /// or version is dropped and created again.
    #[test]
    fn test_maybe_invalidate_cache_database() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let current = rows(&[&[&sha256_hex(CACHE_SCHEMA.as_bytes()), &config_hash(c), VERSION]]);
        let schema_hash = "SELECT schema_hash, config_hash, version FROM _schema_hash";
        assert_eq!(query(c, schema_hash), current);

        fs::remove_file(c.cache_database_path()).unwrap();
        execute_batch(c, STALE_SCHEMA_HASH);
        maybe_invalidate_cache_database(c).unwrap();
        assert_eq!(query(c, schema_hash), current);

        // A cache that was created with an older definition of the views is rebuilt with the
        // current ones: the stale rows are gone, and the views have the current columns.
        fs::remove_file(c.cache_database_path()).unwrap();
        execute_batch(
            c,
            &format!(
                "
                CREATE TABLE releases (id TEXT PRIMARY KEY);
                INSERT INTO releases (id) VALUES ('stale');
                CREATE VIEW releases_view AS SELECT id AS stale_id FROM releases;
                CREATE VIEW tracks_view AS SELECT id AS stale_id FROM releases;
                {STALE_SCHEMA_HASH}
                "
            ),
        );
        maybe_invalidate_cache_database(c).unwrap();
        let none: Vec<Vec<String>> = vec![];
        assert_eq!(
            query(
                c,
                "SELECT id, genres, releaseartist_names, releaseartist_roles FROM releases_view"
            ),
            none
        );
        assert_eq!(
            query(
                c,
                "SELECT id, release_id, trackartist_names, trackartist_roles FROM tracks_view"
            ),
            none
        );
    }

    /// The releases view joins each relation of a release into one delimited column.
    #[test]
    fn test_releases_view_aggregates_relations() {
        let library = TestLibrary::empty();
        let c = &library.config;
        // Positions are inserted out of order and have gaps, and differ from the alphabetical order.
        // `full` and `other` share values, to check that the relations of one release do not leak
        // into another. `bare` has no relations at all.
        execute_batch(
            c,
            "
            INSERT INTO releases
                   (id     , source_path, added_at, datafile_mtime, title  , releasetype, disctotal, metahash)
            VALUES ('bare' , '/bare'    , '0000'  , '999'         , 'Bare' , 'album'    , 1        , '1')
                 , ('full' , '/full'    , '0000'  , '999'         , 'Full' , 'album'    , 1        , '2')
                 , ('other', '/other'   , '0000'  , '999'         , 'Other', 'album'    , 1        , '3');
            INSERT INTO releases_genres (release_id, genre, position)
            VALUES ('full', 'Techno', 7), ('other', 'Techno', 1), ('full', 'Ambient, Dub', 9), ('full', 'K-Pop', 2);
            INSERT INTO releases_secondary_genres (release_id, genre, position)
            VALUES ('full', 'Electronic', 3), ('other', 'Dance', 1), ('full', 'Pop', 1);
            INSERT INTO releases_descriptors (release_id, descriptor, position)
            VALUES ('full', 'warm', 2), ('other', 'cold', 1), ('full', 'lush', 1);
            INSERT INTO releases_labels (release_id, label, position)
            VALUES ('full', 'Warp', 2), ('other', 'Warp', 1), ('full', 'A Label', 4), ('full', 'Zzz', 1);
            -- An artist can have multiple roles. The names and the roles must stay aligned.
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('full' , 'Zed'   , 'producer', 4)
                 , ('other', 'Zed'   , 'main'    , 1)
                 , ('full' , 'Abel'  , 'guest'   , 6)
                 , ('full' , 'Zed'   , 'main'    , 1)
                 , ('full' , 'Middle', 'main'    , 2);
            ",
        );
        assert_eq!(
            query(
                c,
                "
                SELECT id, genres, secondary_genres, descriptors, labels, releaseartist_names, releaseartist_roles
                FROM releases_view
                ORDER BY id
                "
            ),
            rows(&[
                &["bare", "", "", "", "", "", ""],
                &[
                    "full",
                    "K-Pop ¬ Techno ¬ Ambient, Dub",
                    "Pop ¬ Electronic",
                    "lush ¬ warm",
                    "Zzz ¬ Warp ¬ A Label",
                    "Zed ¬ Middle ¬ Zed ¬ Abel",
                    "main ¬ main ¬ producer ¬ guest",
                ],
                &["other", "Techno", "Dance", "cold", "Warp", "Zed", "main"],
            ])
        );
        // A lookup of one release returns the same row as the listing.
        assert_eq!(
            query(
                c,
                "SELECT id, genres, releaseartist_names FROM releases_view WHERE id = 'full'"
            ),
            rows(&[&["full", "K-Pop ¬ Techno ¬ Ambient, Dub", "Zed ¬ Middle ¬ Zed ¬ Abel"]])
        );
        // The aggregated columns are filterable.
        assert_eq!(
            query(
                c,
                "SELECT id FROM releases_view WHERE genres = '' OR labels = 'Warp' ORDER BY id"
            ),
            rows(&[&["bare"], &["other"]])
        );
    }

    /// The tracks view joins the artists of a track into delimited columns.
    #[test]
    fn test_tracks_view_aggregates_artists() {
        let library = TestLibrary::empty();
        let c = &library.config;
        execute_batch(
            c,
            "
            INSERT INTO releases
                   (id  , source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('r1', '/r1'      , '0000'  , '999'         , 'R1' , 'album'    , 1        , '1')
                 , ('r2', '/r2'      , '0000'  , '999'         , 'R2' , 'album'    , 1        , '2');
            INSERT INTO tracks
                   (id     , source_path, source_mtime, title  , release_id, tracknumber, tracktotal, discnumber, duration_seconds, needs_tag_flush, has_embedded_art, metahash)
            VALUES ('bare' , '/r1/1'    , '999'       , 'Bare' , 'r1'      , '1'        , 2         , '1'       , 1               , false          , false           , '1')
                 , ('full' , '/r1/2'    , '999'       , 'Full' , 'r1'      , '2'        , 2         , '1'       , 1               , false          , false           , '2')
                 , ('other', '/r2/1'    , '999'       , 'Other', 'r2'      , '1'        , 1         , '1'       , 1               , false          , false           , '3');
            -- The release artists must not show up on the tracks.
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('r1', 'Release Artist', 'main', 1);
            INSERT INTO tracks_artists (track_id, artist, role, position)
            VALUES ('full' , 'Zed'   , 'remixer', 5)
                 , ('other', 'Zed'   , 'main'   , 1)
                 , ('full' , 'Abel'  , 'guest'  , 8)
                 , ('full' , 'Zed'   , 'main'   , 1)
                 , ('full' , 'Middle', 'main'   , 3);
            ",
        );
        let expected = rows(&[
            &["bare", "r1", "", ""],
            &[
                "full",
                "r1",
                "Zed ¬ Middle ¬ Zed ¬ Abel",
                "main ¬ main ¬ remixer ¬ guest",
            ],
            &["other", "r2", "Zed", "main"],
        ]);
        let select = "SELECT id, release_id, trackartist_names, trackartist_roles FROM tracks_view";
        assert_eq!(query(c, &format!("{select} ORDER BY id")), expected);
        // Lookups of one track and of the tracks of one release return the same rows as the
        // listing.
        assert_eq!(query(c, &format!("{select} WHERE id = 'full'")), expected[1..2]);
        assert_eq!(
            query(c, &format!("{select} WHERE release_id = 'r1' ORDER BY id")),
            expected[..2]
        );
        // The two views can be joined.
        assert_eq!(
            query(
                c,
                "
                SELECT t.id, t.trackartist_names, r.releaseartist_names
                FROM tracks_view t
                JOIN releases_view r ON r.id = t.release_id
                WHERE t.id IN ('full', 'other')
                ORDER BY t.id
                "
            ),
            rows(&[
                &["full", "Zed ¬ Middle ¬ Zed ¬ Abel", "Release Artist"],
                &["other", "Zed", ""]
            ])
        );
    }

    /// A lookup of specific releases or tracks seeks into indexes, instead of reading or
    /// aggregating the tables of the whole library.
    #[test]
    fn test_views_lookups_do_not_scan_library() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let library_tables = [
            "releases",
            "releases_genres",
            "releases_secondary_genres",
            "releases_descriptors",
            "releases_labels",
            "releases_artists",
            "tracks",
            "tracks_artists",
        ];
        for sql in [
            "SELECT * FROM releases_view WHERE id = 'r1'",
            "SELECT * FROM releases_view WHERE id IN ('r1', 'r2')",
            "SELECT * FROM releases_view WHERE source_path = '/r1'",
            "SELECT * FROM tracks_view WHERE id = 't1'",
            "SELECT * FROM tracks_view WHERE id IN ('t1', 't2')",
            "SELECT * FROM tracks_view WHERE release_id = 'r1'",
            "SELECT * FROM tracks_view WHERE release_id IN ('r1', 'r2')",
            "SELECT * FROM tracks_view WHERE source_path = '/r1/1'",
            "SELECT t.*, r.* FROM tracks_view t JOIN releases_view r ON r.id = t.release_id WHERE t.id = 't1'",
            "SELECT r.* FROM releases_view r
             JOIN collages_releases cr ON cr.release_id = r.id
             WHERE cr.collage_name = 'c' AND NOT cr.missing",
            "SELECT t.* FROM tracks_view t
             JOIN playlists_tracks pt ON pt.track_id = t.id
             WHERE pt.playlist_name = 'p' AND NOT pt.missing",
        ] {
            let plan: Vec<String> = query(c, &format!("EXPLAIN QUERY PLAN {sql}"))
                .into_iter()
                .map(|mut row| row.pop().unwrap())
                .collect();
            let accesses: Vec<(&str, &str)> = plan
                .iter()
                .filter_map(|step| {
                    let mut words = step.split_whitespace();
                    let (kind, table) = (words.next()?, words.next()?);
                    (library_tables.contains(&table) || table == "r" || table == "t").then_some((kind, table))
                })
                .collect();
            // Every relation is read, and every read is an index seek.
            assert!(!accesses.is_empty(), "{sql}: {plan:?}");
            assert!(accesses.iter().all(|(kind, _)| *kind == "SEARCH"), "{sql}: {plan:?}");
            // Nothing is aggregated up front and then joined against.
            assert!(
                !plan
                    .iter()
                    .any(|step| step.contains("MATERIALIZE") || step.contains("AUTOMATIC")),
                "{sql}: {plan:?}"
            );
            let mut relations: Vec<&str> = vec![];
            if sql.contains("releases_view") {
                relations.extend(&library_tables[1..6]);
            }
            if sql.contains("tracks_view") {
                relations.push("tracks_artists");
            }
            for relation in relations {
                assert!(accesses.iter().any(|(_, table)| *table == relation), "{sql}: {plan:?}");
            }
        }
    }

    /// Start a thread that takes the write lock, and tells when it has it.
    fn start_waiter(c: &Config) -> (thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
        let (acquired, has_acquired) = std::sync::mpsc::channel();
        let c = c.clone();
        let handle = thread::spawn(move || {
            let _lock = write_lock(&c).unwrap();
            acquired.send(()).unwrap();
        });
        (handle, has_acquired)
    }

    const HOLD_WRITE_LOCK_ENV: &str = "MUSIC_TEST_HOLD_WRITE_LOCK_OF";

    /// Not a test of its own: `test_write_lock` runs this in another process, which takes the write
    /// lock of the given cache directory and holds it until it is killed.
    #[test]
    fn hold_write_lock_in_another_process() {
        let Some(cache_dir) = std::env::var_os(HOLD_WRITE_LOCK_ENV) else {
            return;
        };
        let mut library = TestLibrary::empty();
        library.config.cache_dir = PathBuf::from(cache_dir);
        let _lock = write_lock(&library.config).unwrap();
        println!("held");
        thread::sleep(std::time::Duration::from_secs(600));
    }

    /// The write lock excludes the other threads and processes until it is released.
    #[test]
    fn test_write_lock() {
        use std::io::BufRead;
        use std::time::Duration;
        let library = TestLibrary::empty();
        let c = &library.config;
        let short = Duration::from_millis(300);
        let long = Duration::from_secs(30);

        // The thread that holds the lock can take it again. Another thread waits until the holder
        // has released every one of its acquisitions.
        let outer = write_lock(c).unwrap();
        let inner = write_lock(c).unwrap();
        let (waiter, acquired) = start_waiter(c);
        assert!(acquired.recv_timeout(short).is_err());
        drop(inner);
        assert!(acquired.recv_timeout(short).is_err());
        drop(outer);
        acquired.recv_timeout(long).unwrap();
        waiter.join().unwrap();

        // Another process excludes us too. The lock of a process that is killed is released: no one
        // is locked out by a crash.
        let mut process = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cache::tests::hold_write_lock_in_another_process",
                "--nocapture",
            ])
            .env(HOLD_WRITE_LOCK_ENV, &c.cache_dir)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = std::io::BufReader::new(process.stdout.take().unwrap()).lines();
        let held = output.any(|line| line.unwrap().contains("held"));
        // A frontend that does not want to wait gives up on the lock.
        let gave_up = try_write_lock(c, short).unwrap().is_none();
        let (waiter, acquired) = start_waiter(c);
        let excluded = acquired.recv_timeout(short).is_err();
        process.kill().unwrap();
        process.wait().unwrap();
        assert!(held);
        assert!(excluded);
        assert!(gave_up);
        acquired.recv_timeout(long).unwrap();
        waiter.join().unwrap();

        // And a released lock is free to take.
        drop(write_lock(c).unwrap());
    }

    /// Copy a release of `testdata` into the source directory, without updating the cache.
    fn copy_release(library: &TestLibrary, name: &str) -> PathBuf {
        let release_dir = library.source_dir().join(name);
        crate::testing::copy_dir(&testdata(name), &release_dir);
        release_dir
    }

    /// The IDs of the datafiles of a release directory.
    fn datafile_ids(release_dir: &Path) -> Vec<String> {
        let mut ids: Vec<String> = fs::read_dir(release_dir)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                Some(STORED_DATA_FILE_REGEX.captures(&name)?[1].to_owned())
            })
            .collect();
        ids.sort();
        ids
    }

    fn update_release(c: &Config, release_dir: &Path) {
        update_cache_for_releases(c, Some(&[release_dir.to_path_buf()]), false, false).unwrap();
    }

    #[test]
    fn test_update_cache_all() {
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_release(&library, "Test Release 1");
        copy_release(&library, "Test Release 2");
        // The update prunes the releases that no longer exist too.
        execute_batch(
            c,
            "
            INSERT INTO releases (id, source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('aaaaaa', '0000-01-01T00:00:00+00:00', '999', 'nonexistent', 'aa', 'unknown', false, '0')
            ",
        );
        update_cache(c, false, false).unwrap();
        assert_eq!((count(c, "releases"), count(c, "tracks")), (2, 4));

        // An update that is forced to scan in parallel reads the same library.
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_release(&library, "Test Release 1");
        copy_release(&library, "Test Release 2");
        update_cache_for_releases(c, None, false, true).unwrap();
        assert_eq!((count(c, "releases"), count(c, "tracks")), (2, 4));
    }

    #[test]
    fn test_update_cache_releases() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        // A second update of a release that is fully cached changes nothing.
        for _ in 0..2 {
            update_release(c, &release_dir);
            // The release directory was given an ID.
            let ids = datafile_ids(&release_dir);
            assert_eq!(ids.len(), 1);
            let id = &ids[0];

            let dir = release_dir.to_str().unwrap();
            assert_eq!(
                query(
                    c,
                    "
                    SELECT id, source_path, title, releasetype, releasedate, compositiondate, recordingdate,
                           catalognumber, new
                    FROM releases
                    "
                ),
                rows(&[&[
                    id,
                    dir,
                    "I Love Blackpink",
                    "album",
                    "1990-02-05",
                    "NULL",
                    "NULL",
                    "NULL",
                    "1"
                ]])
            );
            assert_eq!(
                query(c, "SELECT release_id, genre FROM releases_genres ORDER BY genre"),
                rows(&[&[id, "K-Pop"], &[id, "Pop"]])
            );
            assert_eq!(
                query(c, "SELECT release_id, label FROM releases_labels"),
                rows(&[&[id, "A Cool Label"]])
            );
            assert_eq!(
                query(c, "SELECT release_id, artist, role FROM releases_artists"),
                rows(&[&[id, "BLACKPINK", "main"]])
            );
            assert_eq!(
                query(
                    c,
                    "
                    SELECT source_path, title, release_id, tracknumber, discnumber, duration_seconds
                    FROM tracks
                    ORDER BY source_path
                    "
                ),
                rows(&[
                    &[&format!("{dir}/01.m4a"), "Track 1", id, "1", "1", "2"],
                    &[&format!("{dir}/02.m4a"), "Track 2", id, "2", "1", "2"],
                ])
            );
            assert_eq!(
                query(
                    c,
                    "
                    SELECT t.title, ta.artist, ta.role
                    FROM tracks_artists ta JOIN tracks t ON t.id = ta.track_id
                    ORDER BY t.title
                    "
                ),
                rows(&[&["Track 1", "BLACKPINK", "main"], &["Track 2", "BLACKPINK", "main"]])
            );
        }
    }

    #[test]
    fn test_update_cache_releases_ids() {
        // The ID of a datafile is read and preserved.
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 2");
        update_release(c, &release_dir);
        assert_eq!(datafile_ids(&release_dir), ["ilovecarly"]);

        // The IDs of a track and of its release are written to the files that do not have them.
        let release_dir = copy_release(&library, "Test Release 3");
        for tags in library.tags("Test Release 3") {
            assert_eq!((tags.id, tags.release_id), (None, None));
        }
        update_release(c, &release_dir);
        let release_id = datafile_ids(&release_dir).pop().unwrap();
        let mut first_track_ids = vec![];
        for tags in library.tags("Test Release 3") {
            assert_eq!(tags.release_id, Some(release_id.clone()));
            first_track_ids.push(tags.id.unwrap());
        }
        first_track_ids.sort();
        let cached_ids = "SELECT id FROM tracks WHERE release_id != 'ilovecarly' ORDER BY id";
        let first_track_ids: Vec<Vec<String>> = first_track_ids.into_iter().map(|id| vec![id]).collect();
        assert_eq!(query(c, cached_ids), first_track_ids);

        // So that they are the same after the cache is deleted and built again.
        fs::remove_file(c.cache_database_path()).unwrap();
        maybe_invalidate_cache_database(c).unwrap();
        update_release(c, &release_dir);
        assert_eq!(query(c, cached_ids), first_track_ids);
    }

    /// The relations of a release are emptied when a tag goes from some values to none.
    #[test]
    fn test_update_cache_releases_to_empty_multi_value_tag() {
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_release(&library, "Test Release 1");
        update_cache(c, false, false).unwrap();
        assert_eq!(count(c, "releases_labels"), 1);
        for mut tags in library.tags("Test Release 1") {
            tags.label = vec![];
            tags.flush(false, true).unwrap();
        }
        update_cache(c, false, false).unwrap();
        assert_eq!(count(c, "releases_labels"), 0);
    }

    /// Advance the modification time of a file, as an edit of it would.
    fn touch(path: &Path) {
        let file = File::options().write(true).open(path).unwrap();
        let mtime = file.metadata().unwrap().modified().unwrap();
        file.set_modified(mtime + std::time::Duration::from_secs(1)).unwrap();
    }

    /// The ID and the path of every cached release, sorted by ID.
    fn release_rows(c: &Config) -> Vec<(String, PathBuf)> {
        query(c, "SELECT id, source_path FROM releases ORDER BY id")
            .into_iter()
            .map(|row| (row[0].clone(), PathBuf::from(&row[1])))
            .collect()
    }

    /// The ID and the path of every cached track, sorted by ID.
    fn track_rows(c: &Config) -> Vec<(String, PathBuf)> {
        query(c, "SELECT id, source_path FROM tracks ORDER BY id")
            .into_iter()
            .map(|row| (row[0].clone(), PathBuf::from(&row[1])))
            .collect()
    }

    /// The paths of the cached tracks, sorted.
    fn track_paths(c: &Config) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = track_rows(c).into_iter().map(|(_, path)| path).collect();
        paths.sort();
        paths
    }

    /// The names of the entries of a directory, sorted.
    fn entry_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const RELEASE_SUMMARY: &str = "SELECT source_path, title, releasetype, releasedate, new FROM releases";

    fn release_summary(release_dir: &Path) -> Vec<Vec<String>> {
        rows(&[&[
            release_dir.to_str().unwrap(),
            "I Love Blackpink",
            "album",
            "1990-02-05",
            "1",
        ]])
    }

    /// A cached release is read again when a track, the datafile, or the path of it changes.
    #[test]
    fn test_update_cache_releases_disk_updates() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_release(c, &release_dir);

        // Change the cache instead of the tags of the track, and then touch the track so that it
        // looks modified.
        execute_batch(c, "UPDATE releases SET title = 'An Uncool Album'");
        touch(&release_dir.join("01.m4a"));
        update_release(c, &release_dir);
        assert_eq!(query(c, RELEASE_SUMMARY), release_summary(&release_dir));

        // A datafile that is newer than the cache knows.
        let added_at = query(c, "SELECT added_at FROM releases");
        execute_batch(
            c,
            "UPDATE releases SET datafile_mtime = '0', new = false, added_at = ''",
        );
        update_release(c, &release_dir);
        assert_eq!(query(c, "SELECT new FROM releases"), rows(&[&["1"]]));
        assert_eq!(query(c, "SELECT added_at FROM releases"), added_at);

        // A renamed directory.
        let moved_release_dir = library.source_dir().join("moved lol");
        fs::rename(&release_dir, &moved_release_dir).unwrap();
        update_release(c, &moved_release_dir);
        assert_eq!(query(c, RELEASE_SUMMARY), release_summary(&moved_release_dir));
    }

    #[test]
    fn test_update_cache_releases_datafile_values() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");

        // A datafile of an older version, which is empty, is upgraded when it is read.
        let datafile = release_dir.join(".rose.lalala.toml");
        fs::write(&datafile, "").unwrap();
        update_release(c, &release_dir);
        let row = query(c, "SELECT id, new, added_at FROM releases").pop().unwrap();
        assert_eq!(row[..2], ["lalala", "1"]);
        assert!(!row[2].is_empty());
        let data = fs::read_to_string(&datafile).unwrap();
        assert!(data.contains("new = true"), "{data}");
        assert!(data.contains(&format!("added_at = \"{}\"", row[2])), "{data}");

        // Values that were written by hand, which TOML reads as other types than the ones that we
        // write: a rating that is a boolean is a number, and a date that is not in quotes is a
        // string.
        fs::write(
            &datafile,
            "new = 0\nfavorite = 1\nrating = true\nadded_at = 2023-10-23T01:02:03-04:00\n",
        )
        .unwrap();
        update_cache_for_releases(c, Some(std::slice::from_ref(&release_dir)), true, false).unwrap();
        assert_eq!(
            query(c, "SELECT new, favorite, rating, added_at FROM releases"),
            rows(&[&["0", "1", "1", "2023-10-23 01:02:03-04:00"]])
        );
    }

    /// A release can move to a path that the cache still has for another release.
    #[test]
    fn test_update_cache_releases_source_path_taken_over() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let [dir_a, dir_b, dir_c] = ["a", "b", "c"].map(|name| library.source_dir().join(name));
        crate::testing::copy_dir(&testdata("Test Release 1"), &dir_a);
        crate::testing::copy_dir(&testdata("Test Release 3"), &dir_b);
        update_cache(c, false, false).unwrap();
        let id_of = |dir: &Path| -> String {
            let releases = release_rows(c);
            releases.iter().find(|(_, path)| path == dir).unwrap().0.clone()
        };
        let (id_a, id_b) = (id_of(&dir_a), id_of(&dir_b));
        // The ID and the filename of the tracks of a directory.
        let tracks_of = |dir: &Path| -> Vec<(String, String)> {
            track_rows(c)
                .into_iter()
                .filter(|(_, path)| path.parent() == Some(dir))
                .map(|(id, path)| (id, path.file_name().unwrap().to_string_lossy().into_owned()))
                .collect()
        };
        let (tracks_a, tracks_b) = (tracks_of(&dir_a), tracks_of(&dir_b));
        assert_eq!((tracks_a.len(), tracks_b.len()), (2, 2));
        let expected_tracks = |dirs: &[(&Path, &[(String, String)])]| -> Vec<(String, PathBuf)> {
            let mut expected: Vec<(String, PathBuf)> = dirs
                .iter()
                .flat_map(|(dir, tracks)| tracks.iter().map(|(id, name)| (id.clone(), dir.join(name))))
                .collect();
            expected.sort();
            expected
        };
        let expected_releases = |releases: &[(&String, &Path)]| -> Vec<(String, PathBuf)> {
            let mut expected: Vec<(String, PathBuf)> = releases
                .iter()
                .map(|(id, dir)| ((*id).clone(), dir.to_path_buf()))
                .collect();
            expected.sort();
            expected
        };

        // The first release moves away and the second release takes its path. Only the second
        // release is updated, so the cache still has the first release at that path. The second
        // release evicts it.
        fs::rename(&dir_a, &dir_c).unwrap();
        fs::rename(&dir_b, &dir_a).unwrap();
        update_release(c, &dir_a);
        assert_eq!(release_rows(c), expected_releases(&[(&id_b, &dir_a)]));
        assert_eq!(track_rows(c), expected_tracks(&[(&dir_a, &tracks_b)]));

        // And the first release comes back once its new path is updated.
        update_release(c, &dir_c);
        assert_eq!(release_rows(c), expected_releases(&[(&id_a, &dir_c), (&id_b, &dir_a)]));
        assert_eq!(
            track_rows(c),
            expected_tracks(&[(&dir_c, &tracks_a), (&dir_a, &tracks_b)])
        );

        // The two releases swap paths, so that each one moves to the cached path of the other.
        fs::rename(&dir_a, &dir_b).unwrap();
        fs::rename(&dir_c, &dir_a).unwrap();
        fs::rename(&dir_b, &dir_c).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(release_rows(c), expected_releases(&[(&id_a, &dir_a), (&id_b, &dir_c)]));
        assert_eq!(
            track_rows(c),
            expected_tracks(&[(&dir_a, &tracks_a), (&dir_c, &tracks_b)])
        );
    }

    /// The alphanumerically first datafile wins and the other ones are ignored.
    #[test]
    fn test_update_cache_releases_multiple_datafiles() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_release(c, &release_dir);
        let release_id = release_rows(c)[0].0.clone();

        // Write datafiles that sort after and before the existing one.
        let datafile = "new = false\nadded_at = \"2020-01-01T00:00:00+00:00\"\n";
        fs::write(release_dir.join(".rose.zzzz.toml"), datafile).unwrap();
        update_release(c, &release_dir);
        assert_eq!(release_rows(c), [(release_id.clone(), release_dir.clone())]);
        assert!(get_release(c, &release_id).unwrap().unwrap().new);

        fs::write(release_dir.join(".rose.0000.toml"), datafile).unwrap();
        update_release(c, &release_dir);
        assert_eq!(release_rows(c), [("0000".to_owned(), release_dir.clone())]);
        let release = Arc::new(get_release(c, "0000").unwrap().unwrap());
        assert!(!release.new);
        assert_eq!(get_tracks_of_release(c, &release).unwrap().len(), 2);
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.release_id.as_deref(), Some("0000"));
        }
        // Nothing is deleted.
        let mut expected = vec!["0000".to_owned(), release_id, "zzzz".to_owned()];
        expected.sort();
        assert_eq!(datafile_ids(&release_dir), expected);
    }

    /// The alphanumerically first directory wins when two directories share a release ID.
    #[test]
    fn test_update_cache_releases_duplicate_release_id() {
        for winner_first in [true, false] {
            let library = TestLibrary::empty();
            let c = &library.config;
            let winner = library.source_dir().join("a");
            let loser = library.source_dir().join("b");
            let (first, second) = if winner_first {
                (&winner, &loser)
            } else {
                (&loser, &winner)
            };
            crate::testing::copy_dir(&testdata("Test Release 1"), first);
            update_release(c, first);
            let release_id = release_rows(c)[0].0.clone();
            // Copying the directory duplicates the release ID and the track IDs.
            crate::testing::copy_dir(first, second);
            // And give the loser an extra track with its own ID, which must not leak into the
            // winner.
            fs::copy(testdata("Test Release 2").join("01.m4a"), loser.join("03.m4a")).unwrap();
            let updates: [Option<Vec<PathBuf>>; 5] = [
                Some(vec![second.clone()]),
                Some(vec![first.clone()]),
                None,
                Some(vec![loser.clone(), winner.clone()]),
                Some(vec![winner.clone(), loser.clone()]),
            ];
            for release_dirs in updates {
                update_cache_for_releases(c, release_dirs.as_deref(), false, false).unwrap();
                assert_eq!(
                    release_rows(c),
                    [(release_id.clone(), winner.clone())],
                    "{release_dirs:?}"
                );
                assert_eq!(
                    track_paths(c),
                    [winner.join("01.m4a"), winner.join("02.m4a")],
                    "{release_dirs:?}"
                );
            }
            // The loser is untouched on disk.
            let mut expected = entry_names(&winner);
            expected.push("03.m4a".to_owned());
            expected.sort();
            assert_eq!(entry_names(&loser), expected);

            // Once the winner is gone, the loser takes over the release ID.
            fs::remove_dir_all(&winner).unwrap();
            update_cache(c, false, false).unwrap();
            assert_eq!(release_rows(c), [(release_id, loser.clone())]);
            assert_eq!(track_rows(c).len(), 3);
        }

        // Duplicate release IDs resolve the same way when nothing is cached yet.
        let library = TestLibrary::empty();
        let c = &library.config;
        let [dir_a, dir_b] = ["a", "b"].map(|name| library.source_dir().join(name));
        crate::testing::copy_dir(&testdata("Test Release 2"), &dir_b);
        update_release(c, &dir_b);
        crate::testing::copy_dir(&dir_b, &dir_a);
        for release_dirs in [[dir_a.clone(), dir_b.clone()], [dir_b.clone(), dir_a.clone()]] {
            fs::remove_file(c.cache_database_path()).unwrap();
            maybe_invalidate_cache_database(c).unwrap();
            update_cache_for_releases(c, Some(&release_dirs), false, false).unwrap();
            assert_eq!(release_rows(c), [("ilovecarly".to_owned(), dir_a.clone())]);
            assert_eq!(track_paths(c), [dir_a.join("01.m4a"), dir_a.join("02.m4a")]);
        }
    }

    fn reset_cache(c: &Config) {
        fs::remove_file(c.cache_database_path()).unwrap();
        maybe_invalidate_cache_database(c).unwrap();
    }

    fn track_id_of(path: &Path) -> String {
        AudioTags::from_file(path).unwrap().id.unwrap()
    }

    const OLD_DATAFILE: &str = "new = false\nadded_at = \"2020-01-01T00:00:00+00:00\"\n";

    /// Duplicate IDs resolve deterministically when the directories are scanned in different
    /// batches of a parallel update.
    #[test]
    fn test_update_cache_releases_duplicate_ids_across_batches() {
        for winner_first in [true, false] {
            let library = TestLibrary::empty();
            let c = &library.config;
            let [winner, loser, track_winner, track_loser] =
                ["a", "b", "c", "d"].map(|name| library.source_dir().join(name));
            crate::testing::copy_dir(&testdata("Test Release 1"), &winner);
            update_release(c, &winner);
            let release_id = release_rows(c)[0].0.clone();
            crate::testing::copy_dir(&winner, &loser);
            // Two other releases, in different batches, share a track ID.
            crate::testing::copy_dir(&testdata("Test Release 2"), &track_winner);
            crate::testing::copy_dir(&testdata("Test Release 3"), &track_loser);
            update_release(c, &track_winner);
            fs::copy(track_winner.join("01.m4a"), track_loser.join("01.m4a")).unwrap();
            let track_id = track_id_of(&track_winner.join("01.m4a"));
            let fillers: Vec<PathBuf> = (0..98)
                .map(|i| {
                    let filler = library.source_dir().join(format!("filler {i}"));
                    crate::testing::copy_dir(&testdata("Test Release 1"), &filler);
                    filler
                })
                .collect();

            // 102 directories, with the winners and the losers 52 directories apart.
            let (mut first, mut second) = (
                vec![winner.clone(), track_winner.clone()],
                vec![loser.clone(), track_loser.clone()],
            );
            if !winner_first {
                std::mem::swap(&mut first, &mut second);
            }
            let mut release_dirs = first;
            release_dirs.extend_from_slice(&fillers[..50]);
            release_dirs.extend(second);
            release_dirs.extend_from_slice(&fillers[50..]);
            reset_cache(c);
            update_cache_for_releases(c, Some(&release_dirs), false, true).unwrap();

            let releases = release_rows(c);
            assert!(releases.contains(&(release_id, winner.clone())));
            assert_eq!(releases.len(), 101);
            let tracks = track_rows(c);
            assert!(tracks.contains(&(track_id, track_winner.join("01.m4a"))));
            assert!(!tracks.iter().any(|(_, path)| path.starts_with(&loser)));
            assert!(!tracks.iter().any(|(_, path)| *path == track_loser.join("01.m4a")));
            assert_eq!(tracks.len(), 2 + 2 + 1 + 98 * 2);
        }
    }

    /// The alphanumerically first file wins when two files of a release share a track ID.
    #[test]
    fn test_update_cache_releases_duplicate_track_id_same_release() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_release(c, &release_dir);
        let track_id = track_id_of(&release_dir.join("02.m4a"));

        // A copy that sorts after the original is ignored.
        fs::copy(release_dir.join("02.m4a"), release_dir.join("03.m4a")).unwrap();
        update_release(c, &release_dir);
        assert!(track_rows(c).contains(&(track_id.clone(), release_dir.join("02.m4a"))));
        assert_eq!(track_paths(c), [release_dir.join("01.m4a"), release_dir.join("02.m4a")]);
        assert_eq!(get_track(c, &track_id).unwrap().unwrap().tracktotal, 2);

        // A copy that sorts before the original takes over the ID.
        fs::copy(release_dir.join("02.m4a"), release_dir.join("00.m4a")).unwrap();
        update_release(c, &release_dir);
        let expected = [release_dir.join("00.m4a"), release_dir.join("01.m4a")];
        assert!(track_rows(c).contains(&(track_id.clone(), release_dir.join("00.m4a"))));
        assert_eq!(track_paths(c), expected);

        // And the result is the same when rebuilding from scratch.
        for force in [true, false] {
            if !force {
                reset_cache(c);
            }
            update_cache_for_releases(c, Some(std::slice::from_ref(&release_dir)), force, false).unwrap();
            assert!(track_rows(c).contains(&(track_id.clone(), release_dir.join("00.m4a"))));
            assert_eq!(track_paths(c), expected, "force={force}");
        }
        // Nothing is deleted.
        let audio: Vec<String> = entry_names(&release_dir)
            .into_iter()
            .filter(|name| name.ends_with(".m4a"))
            .collect();
        assert_eq!(audio, ["00.m4a", "01.m4a", "02.m4a", "03.m4a"]);
    }

    /// The alphanumerically first file wins when files of two releases share a track ID.
    #[test]
    fn test_update_cache_releases_duplicate_track_id_across_releases() {
        for winner_first in [true, false] {
            let library = TestLibrary::empty();
            let c = &library.config;
            let winner_dir = library.source_dir().join("a");
            let loser_dir = library.source_dir().join("b");
            let (first, second) = if winner_first {
                (&winner_dir, &loser_dir)
            } else {
                (&loser_dir, &winner_dir)
            };
            crate::testing::copy_dir(&testdata("Test Release 1"), first);
            crate::testing::copy_dir(&testdata("Test Release 3"), second);
            update_cache_for_releases(c, Some(&[first.clone(), second.clone()]), false, false).unwrap();
            let track_id = track_id_of(&first.join("01.m4a"));
            // 09.m4a is a new file in the second release with the track ID of a track in the first
            // release.
            fs::copy(first.join("01.m4a"), second.join("09.m4a")).unwrap();
            let winner = winner_dir.join(if winner_first { "01.m4a" } else { "09.m4a" });
            let loser = loser_dir.join(if winner_first { "09.m4a" } else { "01.m4a" });

            let check = |loser_rescanned: bool, context: &str| {
                let tracks = track_rows(c);
                assert!(tracks.contains(&(track_id.clone(), winner.clone())), "{context}");
                assert!(!tracks.iter().any(|(_, path)| *path == loser), "{context}");
                assert_eq!(tracks.len(), 4, "{context}");
                // The ignored track does not count towards the track total of its release. The
                // track total is only recomputed once the release that lost the track is rescanned.
                if !loser_rescanned {
                    return;
                }
                let (winner_total, loser_total) = if winner_first { (2, 2) } else { (3, 1) };
                for track in list_tracks(c, None).unwrap() {
                    let expected = if track.release.source_path == winner_dir {
                        winner_total
                    } else {
                        loser_total
                    };
                    assert_eq!(track.tracktotal, expected, "{context}: {:?}", track.source_path);
                }
            };
            let updates: [Option<Vec<PathBuf>>; 5] = [
                Some(vec![second.clone()]),
                Some(vec![first.clone()]),
                None,
                Some(vec![loser_dir.clone(), winner_dir.clone()]),
                Some(vec![winner_dir.clone(), loser_dir.clone()]),
            ];
            for release_dirs in updates {
                update_cache_for_releases(c, release_dirs.as_deref(), false, false).unwrap();
                let only_winner = release_dirs.as_deref() == Some(std::slice::from_ref(&winner_dir));
                check(!only_winner, &format!("{release_dirs:?}"));
            }
            for release_dirs in [
                [loser_dir.clone(), winner_dir.clone()],
                [winner_dir.clone(), loser_dir.clone()],
            ] {
                reset_cache(c);
                update_cache_for_releases(c, Some(&release_dirs), false, false).unwrap();
                check(true, &format!("from scratch {release_dirs:?}"));
            }
            assert!(loser.is_file());
        }
    }

    /// A directory or a file that no longer selects an ID does not keep the others off of it, and
    /// one that is cached under another ID can win a duplicated ID.
    #[test]
    fn test_update_cache_releases_duplicate_id_holder_changes_id() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let [holder, other] = ["a", "b"].map(|name| library.source_dir().join(name));
        crate::testing::copy_dir(&testdata("Test Release 2"), &holder);
        crate::testing::copy_dir(&testdata("Test Release 3"), &other);
        fs::write(other.join(".rose.ilovecarly.toml"), OLD_DATAFILE).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(release_rows(c), [("ilovecarly".to_owned(), holder.clone())]);
        // The holder gains a datafile that sorts before its old one, so it moves to a new release
        // ID. The old datafile is still on disk, but ignored, so the other directory takes the old
        // ID.
        fs::write(holder.join(".rose.0000.toml"), OLD_DATAFILE).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            release_rows(c),
            [("0000".to_owned(), holder.clone()), ("ilovecarly".to_owned(), other)]
        );
        assert!(holder.join(".rose.ilovecarly.toml").is_file());

        // A directory that is cached under another release ID wins a duplicated release ID.
        let library = TestLibrary::empty();
        let c = &library.config;
        let [winner, loser] = ["a", "b"].map(|name| library.source_dir().join(name));
        crate::testing::copy_dir(&testdata("Test Release 3"), &winner);
        crate::testing::copy_dir(&testdata("Test Release 2"), &loser);
        fs::write(winner.join(".rose.0000.toml"), OLD_DATAFILE).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            release_rows(c),
            [("0000".to_owned(), winner.clone()), ("ilovecarly".to_owned(), loser)]
        );
        // The datafile of the first directory is replaced with one that has the ID of the second
        // directory.
        fs::rename(winner.join(".rose.0000.toml"), winner.join(".rose.ilovecarly.toml")).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(release_rows(c), [("ilovecarly".to_owned(), winner)]);

        // A file that no longer has a track ID: 03.m4a keeps the track ID, while 01.m4a is given
        // a new one.
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_release(c, &release_dir);
        let track_id = track_id_of(&release_dir.join("01.m4a"));
        fs::copy(release_dir.join("01.m4a"), release_dir.join("03.m4a")).unwrap();
        let mut tags = AudioTags::from_file(&release_dir.join("01.m4a")).unwrap();
        tags.id = Some("0000".to_owned());
        tags.flush(false, true).unwrap();
        update_release(c, &release_dir);
        let tracks = track_rows(c);
        assert!(tracks.contains(&("0000".to_owned(), release_dir.join("01.m4a"))));
        assert!(tracks.contains(&(track_id, release_dir.join("03.m4a"))));
        assert_eq!(tracks.len(), 3);
    }

    /// Releases that are no longer on disk, or that no longer have an audio file, leave the cache.
    #[test]
    fn test_update_cache_releases_without_audio_files() {
        let library = TestLibrary::empty();
        let c = &library.config;
        execute_batch(
            c,
            "
            INSERT INTO releases (id, source_path, added_at, datafile_mtime, title, releasetype, disctotal, metahash)
            VALUES ('aaaaaa', '0000-01-01T00:00:00+00:00', '999', 'nonexistent', 'aa', 'unknown', false, '0')
            ",
        );
        update_cache_evict_nonexistent_releases(c).unwrap();
        assert_eq!(count(c, "releases"), 0);

        // A directory with no audio files is skipped.
        let empty_dir = library.source_dir().join("lalala");
        fs::create_dir(&empty_dir).unwrap();
        fs::write(empty_dir.join("ignoreme.file"), "").unwrap();
        update_release(c, &empty_dir);
        assert_eq!(count(c, "releases"), 0);

        // A cached directory which no longer has audio files is removed from the cache.
        let release_dir = copy_release(&library, "Test Release 1");
        update_release(c, &release_dir);
        assert_eq!(count(c, "releases"), 1);
        fs::remove_dir_all(&release_dir).unwrap();
        fs::create_dir(&release_dir).unwrap();
        update_release(c, &release_dir);
        assert_eq!(count(c, "releases"), 0);
    }

    /// Artists, genres, and labels that are no longer in the tags leave the cache on an update.
    #[test]
    fn test_update_cache_releases_evicts_relations() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 2");
        update_release(c, &release_dir);
        // Pretend that the cache has more relations than the tags.
        execute_batch(
            c,
            "
            INSERT INTO releases_genres (release_id, genre, position) VALUES ('ilovecarly', 'lalala', 2);
            INSERT INTO releases_labels (release_id, label, position) VALUES ('ilovecarly', 'lalala', 1);
            INSERT INTO releases_artists (release_id, artist, role, position)
            VALUES ('ilovecarly', 'lalala', 'main', 1);
            INSERT INTO tracks_artists (track_id, artist, role, position)
            SELECT id, 'lalala', 'main', 1 FROM tracks;
            ",
        );
        let stale = "
            SELECT genre FROM releases_genres WHERE genre = 'lalala'
            UNION ALL SELECT label FROM releases_labels WHERE label = 'lalala'
            UNION ALL SELECT artist FROM releases_artists WHERE artist = 'lalala'
            UNION ALL SELECT artist FROM tracks_artists WHERE artist = 'lalala'
        ";
        assert_eq!(query(c, stale).len(), 5);
        update_cache_for_releases(c, Some(std::slice::from_ref(&release_dir)), true, false).unwrap();
        assert_eq!(query(c, stale).len(), 0);
    }

    #[test]
    fn test_update_cache_releases_ignored_and_deleted_files() {
        // The directories of `ignore_release_directories` are not read, whether or not the update
        // names them.
        let mut library = TestLibrary::empty();
        library.config.ignore_release_directories = vec!["lalala".to_owned()];
        let c = &library.config;
        let release_dir = library.source_dir().join("lalala");
        crate::testing::copy_dir(&testdata("Test Release 1"), &release_dir);
        update_cache_for_releases(c, None, false, false).unwrap();
        assert_eq!(count(c, "releases"), 0);
        update_release(c, &release_dir);
        assert_eq!(count(c, "releases"), 0);

        // A deleted track leaves the cache.
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_cache(c, false, false).unwrap();
        fs::remove_file(release_dir.join("02.m4a")).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(track_paths(c), [release_dir.join("01.m4a")]);

        // A release that is replaced by another release at the same path does not conflict on
        // the path.
        fs::remove_dir_all(&release_dir).unwrap();
        crate::testing::copy_dir(&testdata("Test Release 2"), &release_dir);
        update_cache(c, false, false).unwrap();
        assert_eq!(release_rows(c), [("ilovecarly".to_owned(), release_dir)]);
    }

    /// A directory whose tracks have IDs but which has no datafile is taken to be partially written,
    /// and is not read.
    #[test]
    fn test_update_cache_releases_ignores_partially_written_directory() {
        let library = TestLibrary::empty();
        let c = &library.config;
        // 1. Write the directory and update the cache, which gives it its IDs.
        let release_dir = copy_release(&library, "Test Release 1");
        update_cache(c, false, false).unwrap();
        // 2. Move the directory and take the datafile away.
        let renamed_release_dir = library.source_dir().join("lalala");
        fs::rename(&release_dir, &renamed_release_dir).unwrap();
        let datafile_name = format!(".rose.{}.toml", datafile_ids(&renamed_release_dir)[0]);
        let datafile = renamed_release_dir.join(&datafile_name);
        fs::rename(&datafile, renamed_release_dir.join("tmp")).unwrap();
        // 3. The cache is now empty.
        update_cache(c, false, false).unwrap();
        assert_eq!(count(c, "releases"), 0);
        // 4. Put the datafile back, and the release is cached again.
        fs::rename(renamed_release_dir.join("tmp"), &datafile).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(release_rows(c).len(), 1);
        // 5. Rename the directory and remove the datafile again. The cache is empty again.
        let release_dir = renamed_release_dir;
        let renamed_release_dir = library.source_dir().join("bahaha");
        fs::rename(&release_dir, &renamed_release_dir).unwrap();
        fs::remove_file(renamed_release_dir.join(&datafile_name)).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(count(c, "releases"), 0);
        // 6. A forced update reads the directory and writes a new datafile.
        update_cache(c, true, false).unwrap();
        assert!(renamed_release_dir.join(&datafile_name).is_file());
        assert_eq!(release_rows(c).len(), 1);
    }

    #[test]
    fn test_update_cache_leaves_source_files() {
        // The cache update never renames source files, even if `rename_source_files` is on.
        let mut library = TestLibrary::empty();
        library.config.rename_source_files = true;
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        update_cache(c, false, false).unwrap();
        update_cache(c, true, false).unwrap();
        let dirs: Vec<String> = entry_names(&library.source_dir())
            .into_iter()
            .filter(|name| !name.starts_with('!'))
            .collect();
        assert_eq!(dirs, ["Test Release 1"]);
        let tracks = [release_dir.join("01.m4a"), release_dir.join("02.m4a")];
        assert!(tracks.iter().all(|track| track.is_file()));
        assert_eq!(track_paths(c), tracks);

        // A new cover art, which changes the release and not its tracks, does not affect the
        // tracks.
        fs::write(release_dir.join("cover.jpg"), "").unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(c, "SELECT source_path, cover_image_path FROM releases"),
            rows(&[&[
                release_dir.to_str().unwrap(),
                release_dir.join("cover.jpg").to_str().unwrap()
            ]])
        );
        assert_eq!(track_paths(c), tracks);
    }

    #[test]
    fn test_update_cache_releases_updates_full_text_search() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = copy_release(&library, "Test Release 1");
        let search = "
            SELECT t.source_path
            FROM rules_engine_fts s
            JOIN tracks t ON t.rowid = s.rowid
            WHERE s.tracktitle MATCH 'r a c k'
            ORDER BY t.source_path
        ";
        let expected: Vec<Vec<String>> = ["01.m4a", "02.m4a"]
            .iter()
            .map(|track| vec![release_dir.join(track).to_str().unwrap().to_owned()])
            .collect();
        update_release(c, &release_dir);
        assert_eq!(query(c, search), expected);
        // The search still works after an update which deletes the rows and inserts them again.
        update_cache_for_releases(c, Some(std::slice::from_ref(&release_dir)), true, false).unwrap();
        assert_eq!(query(c, search), expected);
    }

    /// The entries of a collage or playlist file (`releases` or `tracks`), and how many of them are
    /// flagged as missing.
    fn file_entries(path: &Path, key: &str) -> (usize, usize) {
        let data: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
        let entries = data[key].as_array().unwrap();
        let missing = entries
            .iter()
            .filter(|entry| entry.get("missing").and_then(toml::Value::as_bool) == Some(true))
            .count();
        (entries.len(), missing)
    }

    #[test]
    fn test_update_cache_collages() {
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_release(&library, "Test Release 2");
        crate::testing::copy_dir(&testdata("Collage 1"), &library.source_dir().join("!collages"));
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(c, "SELECT name, source_mtime != '' FROM collages"),
            rows(&[&["Rose Gold", "1"]])
        );
        assert_eq!(
            query(
                c,
                "SELECT collage_name, release_id, position FROM collages_releases WHERE NOT missing"
            ),
            rows(&[&["Rose Gold", "ilovecarly", "1"]])
        );
    }

    /// The releases of a collage that are not in the library are flagged as missing in the cache
    /// and in the file of the collage, until they are in the library.
    #[test]
    fn test_update_cache_collages_missing_release_id() {
        for force_parallel in [false, true] {
            let library = TestLibrary::empty();
            let c = &library.config;
            crate::testing::copy_dir(&testdata("Collage 1"), &library.source_dir().join("!collages"));
            let collage = library.source_dir().join("!collages/Rose Gold.toml");
            update_cache(c, false, false).unwrap();
            assert_eq!(
                query(c, "SELECT COUNT(*) FROM collages_releases WHERE missing"),
                rows(&[&["2"]])
            );
            assert_eq!(file_entries(&collage, "releases"), (2, 2));

            copy_release(&library, "Test Release 2");
            copy_release(&library, "Test Release 3");
            update_cache(c, false, force_parallel).unwrap();
            assert_eq!(
                query(c, "SELECT COUNT(*) FROM collages_releases WHERE NOT missing"),
                rows(&[&["2"]])
            );
            assert_eq!(file_entries(&collage, "releases"), (2, 0));
        }
    }

    /// A renamed release directory, which the cache deletes and then creates, stays in its collages.
    #[test]
    fn test_update_cache_collages_on_release_rename() {
        let library = TestLibrary::empty();
        let c = &library.config;
        crate::testing::copy_dir(&testdata("Collage 1"), &library.source_dir().join("!collages"));
        let release_dir = copy_release(&library, "Test Release 2");
        copy_release(&library, "Test Release 3");
        update_cache(c, false, false).unwrap();
        fs::rename(&release_dir, library.source_dir().join("lalala")).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(
                c,
                "SELECT collage_name, release_id, position, missing FROM collages_releases ORDER BY position"
            ),
            rows(&[
                &["Rose Gold", "ilovecarly", "1", "0"],
                &["Rose Gold", "ilovenewjeans", "2", "0"]
            ])
        );
        // The file of the collage still has both releases.
        let collage = library.source_dir().join("!collages/Rose Gold.toml");
        assert_eq!(file_entries(&collage, "releases"), (2, 0));
    }

    #[test]
    fn test_update_cache_playlists() {
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_release(&library, "Test Release 2");
        crate::testing::copy_dir(&testdata("Playlist 1"), &library.source_dir().join("!playlists"));
        update_cache(c, false, false).unwrap();
        let cover = library.source_dir().join("!playlists/Lala Lisa.jpg");
        assert_eq!(
            query(c, "SELECT name, source_mtime != '', cover_path FROM playlists"),
            rows(&[&["Lala Lisa", "1", cover.to_str().unwrap()]])
        );
        assert_eq!(
            query(
                c,
                "SELECT playlist_name, track_id, position FROM playlists_tracks ORDER BY position"
            ),
            rows(&[&["Lala Lisa", "iloveloona", "1"], &["Lala Lisa", "ilovetwice", "2"]])
        );
    }

    /// The tracks of a playlist that are not in the library are flagged as missing in the cache and
    /// in the file of the playlist, until they are in the library.
    #[test]
    fn test_update_cache_playlists_missing_track_id() {
        let library = TestLibrary::empty();
        let c = &library.config;
        crate::testing::copy_dir(&testdata("Playlist 1"), &library.source_dir().join("!playlists"));
        let playlist = library.source_dir().join("!playlists/Lala Lisa.toml");
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(c, "SELECT COUNT(*) FROM playlists_tracks WHERE missing"),
            rows(&[&["2"]])
        );
        assert_eq!(file_entries(&playlist, "tracks"), (2, 2));

        copy_release(&library, "Test Release 2");
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(c, "SELECT COUNT(*) FROM playlists_tracks WHERE NOT missing"),
            rows(&[&["2"]])
        );
        assert_eq!(file_entries(&playlist, "tracks"), (2, 0));
    }

    /// An update of the releases rewrites the descriptions of the collage and playlist files that
    /// refer to them, whether or not the files are new to the cache.
    #[test]
    fn test_update_cache_releases_updates_description_meta() {
        const COLLAGE: &str = "\
releases = [
    { uuid = \"ilovecarly\", description_meta = \"[1990-02-05] Carly Rae Jepsen - I Love Carly\" },
    { uuid = \"ilovenewjeans\", description_meta = \"[1990-02-05] NewJeans - I Love NewJeans\" },
]
";
        const PLAYLIST: &str = "\
tracks = [
    { uuid = \"iloveloona\", description_meta = \"[1990-02-05] Carly Rae Jepsen - Track 1\" },
    { uuid = \"ilovetwice\", description_meta = \"[1990-02-05] Carly Rae Jepsen - Track 2\" },
]
";
        for force_parallel in [true, false] {
            // `TestLibrary::new` runs the first update: the releases and the files are new.
            let library = TestLibrary::new();
            let c = &library.config;
            let collage = library.source_dir().join("!collages/Rose Gold.toml");
            let playlist = library.source_dir().join("!playlists/Lala Lisa.toml");
            assert_eq!(fs::read_to_string(&collage).unwrap(), COLLAGE);
            assert_eq!(fs::read_to_string(&playlist).unwrap(), PLAYLIST);

            // Write garbage descriptions, and update the releases, which the cache already has.
            fs::write(
                &collage,
                "[[releases]]\nuuid = \"ilovecarly\"\ndescription_meta = \"lalala\"\n\
                 [[releases]]\nuuid = \"ilovenewjeans\"\ndescription_meta = \"hahaha\"\n",
            )
            .unwrap();
            fs::write(
                &playlist,
                "[[tracks]]\nuuid = \"iloveloona\"\ndescription_meta = \"lalala\"\n\
                 [[tracks]]\nuuid = \"ilovetwice\"\ndescription_meta = \"hahaha\"\n",
            )
            .unwrap();
            update_cache_for_releases(c, None, true, force_parallel).unwrap();
            assert_eq!(fs::read_to_string(&collage).unwrap(), COLLAGE);
            assert_eq!(fs::read_to_string(&playlist).unwrap(), PLAYLIST);
        }
    }

    /// The tracks of a renamed release directory, which the cache deletes and then inserts, stay in
    /// their playlists.
    #[test]
    fn test_update_cache_playlists_on_release_rename() {
        let library = TestLibrary::empty();
        let c = &library.config;
        crate::testing::copy_dir(&testdata("Playlist 1"), &library.source_dir().join("!playlists"));
        let release_dir = copy_release(&library, "Test Release 2");
        update_cache(c, false, false).unwrap();
        fs::rename(&release_dir, library.source_dir().join("lalala")).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            query(
                c,
                "SELECT playlist_name, track_id, position, missing FROM playlists_tracks ORDER BY position"
            ),
            rows(&[
                &["Lala Lisa", "iloveloona", "1", "0"],
                &["Lala Lisa", "ilovetwice", "2", "0"]
            ])
        );
        // The file of the playlist still has both tracks.
        let playlist = library.source_dir().join("!playlists/Lala Lisa.toml");
        assert_eq!(file_entries(&playlist, "tracks"), (2, 0));
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn artists(names: &[&str]) -> Vec<Artist> {
        names.iter().map(|name| Artist::new(*name)).collect()
    }

    /// A release of the seeded cache which only has the tags that every seeded release has.
    fn seeded_release(library: &TestLibrary, id: &str, title: &str) -> Release {
        Release {
            id: id.to_owned(),
            source_path: library.source_dir().join(id),
            cover_image_path: None,
            added_at: "0000-01-01T00:00:00+00:00".to_owned(),
            datafile_mtime: "999".to_owned(),
            releasetitle: title.to_owned(),
            releasetype: "album".to_owned(),
            releasedate: None,
            originaldate: None,
            compositiondate: None,
            recordingdate: None,
            edition: None,
            catalognumber: None,
            media: None,
            new: false,
            favorite: false,
            rating: None,
            disctotal: 1,
            genres: vec![],
            parent_genres: vec![],
            secondary_genres: vec![],
            parent_secondary_genres: vec![],
            descriptors: vec![],
            labels: vec![],
            releaseartists: ArtistMapping::default(),
            metahash: id[1..].to_owned(),
        }
    }

    /// The releases of the seeded cache.
    fn seeded_releases(library: &TestLibrary) -> Vec<Release> {
        let date = |year: i32, month: Option<u8>, day: Option<u8>| MusicDate::new(year, month, day);
        vec![
            Release {
                releasedate: Some(date(2023, None, None)),
                favorite: true,
                genres: strings(&["Techno", "Deep House"]),
                parent_genres: strings(&["Dance", "Electronic", "Electronic Dance Music", "House"]),
                secondary_genres: strings(&["Rominimal", "Ambient"]),
                parent_secondary_genres: strings(&[
                    "Dance",
                    "Electronic",
                    "Electronic Dance Music",
                    "House",
                    "Tech House",
                ]),
                descriptors: strings(&["Warm", "Hot"]),
                labels: strings(&["Silk Music"]),
                releaseartists: ArtistMapping {
                    main: artists(&["Techno Man", "Bass Man"]),
                    ..ArtistMapping::default()
                },
                ..seeded_release(library, "r1", "Release 1")
            },
            Release {
                cover_image_path: Some(library.source_dir().join("r2/cover.jpg")),
                releasedate: Some(date(2021, None, None)),
                originaldate: Some(date(2019, None, None)),
                edition: Some("Deluxe".to_owned()),
                catalognumber: Some("DG-001".to_owned()),
                media: Some("CD".to_owned()),
                new: true,
                genres: strings(&["Modern Classical"]),
                parent_genres: strings(&["Classical Music", "Western Classical Music"]),
                secondary_genres: strings(&["Orchestral Music"]),
                parent_secondary_genres: strings(&["Classical Music", "Western Classical Music"]),
                descriptors: strings(&["Wet"]),
                labels: strings(&["Native State"]),
                releaseartists: ArtistMapping {
                    main: artists(&["Violin Woman"]),
                    guest: artists(&["Conductor Woman"]),
                    ..ArtistMapping::default()
                },
                ..seeded_release(library, "r2", "Release 2")
            },
            Release {
                releasedate: Some(date(2021, Some(4), Some(20))),
                compositiondate: Some(MusicDateOrRange::Date(date(1780, None, None))),
                recordingdate: Some(MusicDateOrRange::Range(MusicDateRange {
                    start: date(1955, Some(6), Some(10)),
                    end: date(1955, Some(6), Some(16)),
                })),
                catalognumber: Some("DG-002".to_owned()),
                ..seeded_release(library, "r3", "Release 3")
            },
            Release {
                releasetype: "loosetrack".to_owned(),
                releasedate: Some(date(2021, Some(4), Some(20))),
                compositiondate: Some(MusicDateOrRange::Date(date(1780, None, None))),
                catalognumber: Some("DG-002".to_owned()),
                ..seeded_release(library, "r4", "Release 4")
            },
        ]
    }

    #[test]
    fn test_list_releases() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let expected = seeded_releases(&library);
        assert_eq!(list_releases(c, None, true).unwrap(), expected);
        assert_eq!(list_releases(c, Some(&["r1".to_owned()]), true).unwrap(), expected[..1]);
    }

    /// The tracks of the seeded cache.
    fn seeded_tracks(library: &TestLibrary) -> Vec<Track> {
        let releases: Vec<Arc<Release>> = seeded_releases(library).into_iter().map(Arc::new).collect();
        let track = |id: &str, release: usize, filename: &str, title: &str, tracktotal: i64, duration: i64| Track {
            id: id.to_owned(),
            source_path: releases[release].source_path.join(filename),
            source_mtime: "999".to_owned(),
            tracktitle: title.to_owned(),
            tracknumber: filename[..2].to_owned(),
            tracktotal,
            discnumber: "01".to_owned(),
            duration_seconds: duration,
            trackartists: releases[release].releaseartists.clone(),
            metahash: id[1..].to_owned(),
            release: Arc::clone(&releases[release]),
        };
        vec![
            track("t1", 0, "01.m4a", "Track 1", 2, 120),
            track("t2", 0, "02.m4a", "Track 2", 2, 240),
            track("t3", 1, "01.m4a", "Track 1", 1, 120),
            track("t4", 2, "01.m4a", "Track 1", 1, 120),
            track("t5", 3, "01.m4a", "Track 1", 1, 120),
        ]
    }

    #[test]
    fn test_list_tracks() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let expected = seeded_tracks(&library);
        // The artists of the seeded tracks are the artists of their releases.
        assert_eq!(
            expected[2].trackartists,
            ArtistMapping {
                main: artists(&["Violin Woman"]),
                guest: artists(&["Conductor Woman"]),
                ..ArtistMapping::default()
            }
        );
        assert_eq!(list_tracks(c, None).unwrap(), expected);
        assert_eq!(list_tracks(c, Some(&strings(&["t1", "t2"]))).unwrap(), expected[..2]);
        assert_eq!(get_track(c, "t1").unwrap().as_ref(), Some(&expected[0]));
        assert_eq!(get_track(c, "lalala").unwrap(), None);
    }

    #[test]
    fn test_get_release_and_associated_tracks() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let release = Arc::new(get_release(c, "r1").unwrap().unwrap());
        assert_eq!(*release, seeded_releases(&library)[0]);
        assert_eq!(get_release(c, "lalala").unwrap(), None);
        let expected_tracks = seeded_tracks(&library)[..2].to_vec();
        assert_eq!(get_tracks_of_release(c, &release).unwrap(), expected_tracks);
        assert_eq!(
            get_tracks_of_releases(c, std::slice::from_ref(&release)).unwrap(),
            [(Arc::clone(&release), expected_tracks)]
        );
        assert_eq!(
            get_release_logtext(c, "r1").unwrap().as_deref(),
            Some("Techno Man & Bass Man - 2023. Release 1")
        );
    }

    /// The artists of a release and of its tracks are followed by the artists that they are an
    /// alias of, transitively.
    #[test]
    fn test_get_release_applies_artist_aliases() {
        let mut library = TestLibrary::seeded();
        let aliases = |pairs: &[(&str, &str)]| -> IndexMap<String, Vec<String>> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), vec![(*value).to_owned()]))
                .collect()
        };
        library.config.artist_aliases_map = aliases(&[("Hype Boy", "Bass Man"), ("Bubble Gum", "Hype Boy")]);
        library.config.artist_aliases_parents_map = aliases(&[("Bass Man", "Hype Boy"), ("Hype Boy", "Bubble Gum")]);
        let c = &library.config;
        let alias = |name: &str| Artist {
            name: name.to_owned(),
            alias: true,
        };
        let expected = ArtistMapping {
            main: vec![
                Artist::new("Techno Man"),
                Artist::new("Bass Man"),
                alias("Hype Boy"),
                alias("Bubble Gum"),
            ],
            ..ArtistMapping::default()
        };
        let release = Arc::new(get_release(c, "r1").unwrap().unwrap());
        assert_eq!(release.releaseartists, expected);
        let tracks = get_tracks_of_release(c, &release).unwrap();
        assert_eq!(tracks.len(), 2);
        for track in tracks {
            assert_eq!(track.trackartists, expected);
        }
    }

    fn sorted<T: Ord>(mut values: Vec<T>) -> Vec<T> {
        values.sort();
        values
    }

    /// Aliases where each name is an alias of the name after it.
    fn alias_chain(config: &mut Config, entity: CaseVariantEntity, chain: &[&str]) {
        let (aliases, parents) = match entity {
            CaseVariantEntity::Artist => (&mut config.artist_aliases_map, &mut config.artist_aliases_parents_map),
            CaseVariantEntity::Label => (&mut config.label_aliases_map, &mut config.label_aliases_parents_map),
            CaseVariantEntity::Genre => unreachable!("genres have a hierarchy rather than aliases"),
        };
        aliases.clear();
        parents.clear();
        for pair in chain.windows(2) {
            aliases.insert(pair[1].to_owned(), vec![pair[0].to_owned()]);
            parents.insert(pair[0].to_owned(), vec![pair[1].to_owned()]);
        }
    }

    #[test]
    fn test_within_and_logtext() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        for (track_id, release_id, expected) in [
            ("t1", "r1", true),
            ("t3", "r1", false),
            ("lalala", "r1", false),
            ("t1", "lalala", false),
        ] {
            assert_eq!(
                track_within_release(c, track_id, release_id).unwrap(),
                expected,
                "{track_id} {release_id}"
            );
        }
        for (track_id, playlist, expected) in [
            ("t1", "Lala Lisa", true),
            ("t2", "Lala Lisa", false),
            ("lalala", "Lala Lisa", false),
            ("t1", "lalala", false),
        ] {
            assert_eq!(
                track_within_playlist(c, track_id, playlist).unwrap(),
                expected,
                "{track_id} {playlist}"
            );
        }
        for (release_id, collage, expected) in [
            ("r1", "Rose Gold", true),
            ("r1", "Ruby Red", false),
            ("lalala", "Rose Gold", false),
            ("r1", "lalala", false),
        ] {
            assert_eq!(
                release_within_collage(c, release_id, collage).unwrap(),
                expected,
                "{release_id} {collage}"
            );
        }
        assert_eq!(
            get_track_logtext(c, "t1").unwrap().as_deref(),
            Some("Techno Man & Bass Man - Track 1 [2023].m4a")
        );
    }

    #[test]
    fn test_list_tag_entities() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        assert_eq!(
            sorted(list_artists(c).unwrap()),
            ["Bass Man", "Conductor Woman", "Techno Man", "Violin Woman"]
        );
        // A parent genre of a release that is new and of one that is not is not only of new
        // releases.
        execute_batch(
            c,
            "INSERT INTO releases_genres (release_id, genre, position) VALUES ('r3', 'Classical Music', 1)",
        );
        let genres: Vec<(String, bool)> = list_genres(c)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.genre, entry.only_new_releases))
            .collect();
        let expected = [
            ("Classical Music", false),
            ("Dance", false),
            ("Deep House", false),
            ("Electronic", false),
            ("Electronic Dance Music", false),
            ("House", false),
            ("Modern Classical", true),
            ("Techno", false),
            ("Western Classical Music", true),
        ];
        assert_eq!(sorted(genres), expected.map(|(genre, new)| (genre.to_owned(), new)));
        let descriptors: Vec<(String, bool)> = list_descriptors(c)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.descriptor, entry.only_new_releases))
            .collect();
        assert_eq!(
            sorted(descriptors),
            [
                ("Hot".to_owned(), false),
                ("Warm".to_owned(), false),
                ("Wet".to_owned(), true)
            ]
        );
        let labels: Vec<(String, bool)> = list_labels(c)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.label, entry.only_new_releases))
            .collect();
        assert_eq!(
            sorted(labels),
            [("Native State".to_owned(), true), ("Silk Music".to_owned(), false)]
        );
    }

    #[test]
    fn test_collages_and_playlists() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        assert_eq!(sorted(list_collages(c).unwrap()), ["Rose Gold", "Ruby Red"]);
        for name in ["Rose Gold", "Ruby Red"] {
            assert_eq!(
                get_collage(c, name).unwrap(),
                Some(Collage {
                    name: name.to_owned(),
                    source_mtime: "999".to_owned()
                })
            );
        }
        assert_eq!(get_collage(c, "lalala").unwrap(), None);
        assert_eq!(
            get_collage_releases(c, "Rose Gold").unwrap(),
            seeded_releases(&library)[..2]
        );
        assert_eq!(get_collage_releases(c, "Ruby Red").unwrap(), []);

        assert_eq!(sorted(list_playlists(c).unwrap()), ["Lala Lisa", "Turtle Rabbit"]);
        assert_eq!(
            get_playlist(c, "Lala Lisa").unwrap(),
            Some(Playlist {
                name: "Lala Lisa".to_owned(),
                source_mtime: "999".to_owned(),
                cover_path: Some(library.source_dir().join("!playlists/Lala Lisa.jpg")),
            })
        );
        assert_eq!(get_playlist(c, "lalala").unwrap(), None);
        let tracks = seeded_tracks(&library);
        assert_eq!(
            get_playlist_tracks(c, "Lala Lisa").unwrap(),
            [tracks[0].clone(), tracks[2].clone()]
        );
    }

    #[test]
    fn test_tag_entity_exists() {
        let mut library = TestLibrary::seeded();
        let c = &library.config;
        assert!(artist_exists(c, "Bass Man").unwrap());
        assert!(!artist_exists(c, "lalala").unwrap());
        assert!(!artist_exists(c, "Hype Boy").unwrap());
        assert!(genre_exists(c, "Deep House").unwrap());
        assert!(!genre_exists(c, "lalala").unwrap());
        // A parent genre of a genre in the library exists, and a child genre of one does not.
        assert!(genre_exists(c, "Electronic").unwrap());
        assert!(!genre_exists(c, "Lo-Fi House").unwrap());
        assert!(descriptor_exists(c, "Warm").unwrap());
        assert!(!descriptor_exists(c, "Icy").unwrap());
        assert!(label_exists(c, "Silk Music").unwrap());
        assert!(!label_exists(c, "Cotton Music").unwrap());
        assert!(!label_exists(c, "Modern Silk").unwrap());
        let label_filter = |c: &Config, label: &str| -> Vec<String> {
            let filter = ReleaseFilter {
                label: Some(label),
                ..ReleaseFilter::default()
            };
            filter_releases(c, &filter)
                .unwrap()
                .into_iter()
                .map(|release| release.id)
                .collect()
        };
        assert_eq!(label_filter(c, "Silk Music"), ["r1"]);
        assert_eq!(label_filter(c, "Silk Group"), [] as [&str; 0]);

        // The name that an artist or a label in the library is an alias of exists.
        alias_chain(
            &mut library.config,
            CaseVariantEntity::Artist,
            &["Bass Man", "Hype Boy"],
        );
        alias_chain(
            &mut library.config,
            CaseVariantEntity::Label,
            &["Silk Music", "Modern Silk"],
        );
        assert!(artist_exists(&library.config, "Hype Boy").unwrap());
        assert!(label_exists(&library.config, "Modern Silk").unwrap());
        // And so does the name that it is in turn an alias of.
        alias_chain(
            &mut library.config,
            CaseVariantEntity::Artist,
            &["Bass Man", "Hype Boy", "Bubble Gum"],
        );
        alias_chain(
            &mut library.config,
            CaseVariantEntity::Label,
            &["Silk Music", "Modern Silk", "Silk Group"],
        );
        let c = &library.config;
        assert!(artist_exists(c, "Bubble Gum").unwrap());
        assert!(label_exists(c, "Silk Group").unwrap());
        // A filter on a label matches the releases of the labels that are an alias of it.
        assert_eq!(label_filter(c, "Silk Group"), ["r1"]);
    }

    /// A composition date and a recording date, which can be a range, are cached, searchable, and
    /// follow the changes of the tags.
    #[test]
    fn test_update_cache_releases_composition_and_recording_dates() {
        type Field = fn(&mut AudioTags) -> &mut Option<MusicDateOrRange>;
        type Cached = fn(&Release) -> Option<MusicDateOrRange>;
        let date = |year: i32, month: Option<u8>, day: Option<u8>| MusicDate::new(year, month, day);
        let range = |start: MusicDate, end: MusicDate| MusicDateOrRange::Range(MusicDateRange { start, end });
        let cases: [(&str, i32, i32, &str, Field, Cached, Cached); 2] = [
            (
                "compositiondate",
                1804,
                1808,
                "8¬0¬4¬-¬1¬8¬0",
                |tags| &mut tags.compositiondate,
                |release| release.compositiondate,
                |release| release.recordingdate,
            ),
            (
                "recordingdate",
                1955,
                1959,
                "9¬5¬5¬-¬1¬9¬5",
                |tags| &mut tags.recordingdate,
                |release| release.recordingdate,
                |release| release.compositiondate,
            ),
        ];
        for (column, start, end, search, field, cached, other) in cases {
            let library = TestLibrary::empty();
            let c = &library.config;
            let release_dir = copy_release(&library, "Test Release 1");
            let write = |value: Option<MusicDateOrRange>| {
                for filename in ["01.m4a", "02.m4a"] {
                    let mut tags = AudioTags::from_file(&release_dir.join(filename)).unwrap();
                    *field(&mut tags) = value;
                    tags.flush(false, true).unwrap();
                }
                update_release(c, &release_dir);
            };
            let initial = range(date(start, None, None), date(end, None, None));
            write(Some(initial));

            // The range is stored in its string format, and is searchable as such.
            let release_id = release_rows(c)[0].0.clone();
            assert_eq!(
                query(c, &format!("SELECT id, {column} FROM releases")),
                rows(&[&[&release_id, &format!("{start}-{end}")]])
            );
            assert_eq!(
                query(
                    c,
                    &format!(
                        "SELECT DISTINCT t.release_id
                         FROM rules_engine_fts s JOIN tracks t ON t.rowid = s.rowid
                         WHERE s.{column} MATCH 'NEAR(\"{search}\", 5)'"
                    )
                ),
                rows(&[&[&release_id]])
            );
            let release = Arc::new(get_release(c, &release_id).unwrap().unwrap());
            assert_eq!(cached(&release), Some(initial));
            // The two dates are separate.
            assert_eq!(other(&release), None);
            let of_tracks: Vec<Option<MusicDateOrRange>> = get_tracks_of_release(c, &release)
                .unwrap()
                .iter()
                .map(|track| cached(&track.release))
                .collect();
            assert_eq!(of_tracks, [Some(initial), Some(initial)]);

            // A change of the range, a change to a single date, and the removal of the date are
            // all picked up by the next cache update.
            for new in [
                Some(range(date(start, Some(3), Some(1)), date(end, None, None))),
                Some(MusicDateOrRange::Date(date(end, None, None))),
                None,
            ] {
                write(new);
                assert_eq!(cached(&get_release(c, &release_id).unwrap().unwrap()), new, "{column}");
            }
        }
    }
}
