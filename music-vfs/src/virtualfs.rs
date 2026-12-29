//! The virtualfs module renders a virtual filesystem from the read cache. It is written in an
//! Object-Oriented style, because that's how the FUSE libraries tend to be implemented.
//!
//! Since this is a pretty hefty module, we'll cover the organization. This module contains 9
//! structs:
//!
//! 1. TTLCache: A wrapper around a map that expires key/value pairs after a given TTL.
//!
//! 2. VirtualPath: A semantic representation of a path in the virtual filesystem along with a
//!    parser. All virtual filesystem paths are parsed by this struct into a far more ergonomic
//!    form.
//!
//! 3. VirtualNameGenerator: Generates virtual directory and filenames given releases and tracks,
//!    and maintains inverse mappings for resolving release IDs from virtual paths.
//!
//! 4. Sanitizer: Converts artist/genre/descriptor/label names into virtual directory names
//!    (sanitized, and prefixed with `vfs.pinned_prefix` if pinned) and maintains the inverse
//!    mapping for core library calls.
//!
//! 5. "CanShow"er: An abstraction that encapsulates the logic of whether an artist, genre, or label
//!    should be shown in their respective virtual views, based on the whitelist/blacklist
//!    configuration parameters.
//!
//! 6. FileHandleManager: Generates new file handles, and keeps the files of the host filesystem
//!    that they stand for.
//!
//! 7. MusicLogicalCore: A logical representation of Music's filesystem logic, freed from the
//!    annoying implementation details that a low-level library like `fuser` comes with.
//!
//! 8. INodeMapper: Tracks the INode <-> Path mappings. It is used to convert inodes to paths in
//!    VirtualFS.
//!
//! 9. VirtualFS: The main Virtual Filesystem struct, which manages the annoying implementation
//!    details of a low-level virtual filesystem, and delegates logic to the above structs. It uses
//!    INodeMapper and VirtualPath to translate inodes into semantically useful values, and then
//!    passes them into MusicLogicalCore.
//!
//! The virtual filesystem reads the SQLite read cache on every request instead of keeping a tree
//! of the library in memory: the views of the read cache answer a directory listing in a few
//! milliseconds, and the process stays small.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo, LockOwner, MountOption,
    Notifier, OpenFlags, RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyStatfs, ReplyWrite, ReplyXattr, Request, Session, SetAttr, WriteFlags,
};
use log::{debug, error, info, warn};
use music_core::audiotags::{AudioTags, AudioTagsError, SUPPORTED_AUDIO_EXTENSIONS};
use music_core::cache::{
    CacheError, Release, Track, artist_exists, descriptor_exists, genre_exists, get_collage, get_collage_releases,
    get_playlist, get_playlist_tracks, get_release, get_track, get_tracks_of_release, get_tracks_of_releases,
    label_exists, list_artists, list_collages, list_descriptors, list_genres, list_labels, list_playlists,
    list_releases, list_tracks, maybe_invalidate_cache_database, release_within_collage, track_within_playlist,
    track_within_release, update_cache, update_cache_for_releases, write_lock,
};
use music_core::collages::{
    CollagesError, add_release_to_collage, create_collage, delete_collage, remove_release_from_collage, rename_collage,
};
use music_core::common::{normalize_unicode, sanitize_dirname, sanitize_filename};
use music_core::config::{Config, ConfigError, VirtualViewConfig, VirtualViewEntity};
use music_core::playlists::{
    PlaylistsError, add_track_to_playlist, create_playlist, delete_playlist, delete_playlist_cover_art,
    remove_track_from_playlist, rename_playlist, set_playlist_cover_art,
};
use music_core::releases::{
    ReleasesError, TagEntity, delete_release, find_releases_matching_rule, find_releases_with_matching_track,
    list_tag_entities_of_releases, set_release_cover_art,
};
use music_core::rule_parser::{Matcher, MatcherExpression, Pattern, Tag, resolve_tags};
use music_core::rules::{RulesError, matches_pattern};
use music_core::templates::{
    InvalidPathTemplateError, PathContext, PathTemplate, evaluate_release_template, evaluate_track_template,
};
use music_core::tracks::{TracksError, find_tracks_matching_rule};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Gid, Pid, Uid};
use signal_hook::consts::{SIGINT, SIGTERM, SIGUSR2};
use signal_hook::iterator::Signals;

/// The error of a filesystem operation: the errno that the operation fails with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsError(pub i32);

impl FsError {
    pub const ENOENT: FsError = FsError(libc::ENOENT);
    pub const EACCES: FsError = FsError(libc::EACCES);
    pub const EBADF: FsError = FsError(libc::EBADF);
    pub const EINVAL: FsError = FsError(libc::EINVAL);
    pub const EIO: FsError = FsError(libc::EIO);
}

impl From<io::Error> for FsError {
    fn from(e: io::Error) -> Self {
        FsError(e.raw_os_error().unwrap_or(libc::EIO))
    }
}

/// The library fails for reasons that have no errno, such as a collage that already exists. The
/// operation fails with EIO, and the reason goes to the logs.
macro_rules! library_error {
    ($($error:ty),*) => {$(
        impl From<$error> for FsError {
            fn from(e: $error) -> Self {
                warn!("Failed virtual filesystem operation: {e}");
                FsError::EIO
            }
        }
    )*};
}
library_error!(
    CacheError,
    CollagesError,
    PlaylistsError,
    ReleasesError,
    RulesError,
    TracksError,
    InvalidPathTemplateError,
    AudioTagsError
);

pub type Result<T> = std::result::Result<T, FsError>;

/// The name of a release's datafile, which is `.rose.{uuid}.toml`. Returns the ID of the release.
fn match_stored_data_file(name: &str) -> Option<&str> {
    let id = name.strip_prefix(".rose.")?;
    let end = id.find(".toml")?;
    let id = &id[..end];
    (!id.is_empty() && !id.contains('.')).then_some(id)
}

/// The file extension of a name, with its dot. A name that only starts or ends with a dot has none.
fn suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if 0 < i && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

fn path_suffix(path: &Path) -> String {
    path.file_name()
        .map(|n| suffix(&n.to_string_lossy()).to_owned())
        .unwrap_or_default()
}

/// The name that a cover art is served as: `cover`, with the extension of the file.
fn cover_name(path: &Path) -> String {
    format!("cover{}", path_suffix(path))
}

/// TTLCache is a map with a time-to-live (TTL) for each key/value pair. After the TTL passes, the
/// key/value pair is no longer accessible.
///
/// We do not currently free entries in this cache, because we expect little churn to occur in
/// entries in normal operation.
#[derive(Debug)]
pub struct TTLCache<K, V> {
    ttl: Duration,
    backing: HashMap<K, (V, Instant)>,
}

impl<K: Hash + Eq, V: Clone> TTLCache<K, V> {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            backing: HashMap::new(),
        }
    }

    pub fn contains(&self, key: &K) -> bool {
        self.backing.get(key).is_some_and(|(_, at)| at.elapsed() <= self.ttl)
    }

    /// Get the value of a key, which renews its TTL.
    pub fn get(&mut self, key: &K) -> Option<V> {
        let (value, at) = self.backing.get_mut(key)?;
        if at.elapsed() > self.ttl {
            return None;
        }
        *at = Instant::now();
        Some(value.clone())
    }

    pub fn insert(&mut self, key: K, value: V) {
        self.backing.insert(key, (value, Instant::now()));
    }

    pub fn remove(&mut self, key: &K) {
        self.backing.remove(key);
    }
}

pub const ALL_TRACKS: &str = "!All Tracks";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Artist,
    Genre,
    Descriptor,
    Label,
    Collage,
    Playlist,
    Release,
    File,
}

/// The levels of the directory tree inside of a view, as fields on VirtualPath.
fn view_levels(entity: VirtualViewEntity) -> &'static [Level] {
    match entity {
        VirtualViewEntity::Release => &[Level::Release, Level::File],
        VirtualViewEntity::Track => &[Level::File],
        VirtualViewEntity::Artist => &[Level::Artist, Level::Release, Level::File],
        VirtualViewEntity::Genre => &[Level::Genre, Level::Release, Level::File],
        VirtualViewEntity::Descriptor => &[Level::Descriptor, Level::Release, Level::File],
        VirtualViewEntity::Label => &[Level::Label, Level::Release, Level::File],
        VirtualViewEntity::Collage => &[Level::Collage, Level::Release, Level::File],
        VirtualViewEntity::Playlist => &[Level::Playlist, Level::File],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VirtualPath {
    /// The view that the path is in. None is the root directory, which lists the views.
    pub view: Option<Arc<VirtualViewConfig>>,
    pub artist: Option<String>,
    pub genre: Option<String>,
    pub descriptor: Option<String>,
    pub label: Option<String>,
    pub collage: Option<String>,
    pub playlist: Option<String>,
    /// Release may be set to `ALL_TRACKS`, in which case it is never attempted to be resolved to a
    /// release. Instead, it is treated as a special directory. There may be name conflicts; I
    /// don't care.
    pub release: Option<String>,
    pub file: Option<String>,
}

// The views of a configuration have distinct names, so the name stands for the view.
impl Hash for VirtualPath {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.view.as_ref().map(|v| &v.name).hash(state);
        self.artist.hash(state);
        self.genre.hash(state);
        self.descriptor.hash(state);
        self.label.hash(state);
        self.collage.hash(state);
        self.playlist.hash(state);
        self.release.hash(state);
        self.file.hash(state);
    }
}

impl VirtualPath {
    /// Parent path of a release: Used as an input to the VirtualNameGenerator.
    pub fn release_parent(&self) -> VirtualPath {
        VirtualPath {
            playlist: None,
            release: None,
            file: None,
            ..self.clone()
        }
    }

    /// Parent path of a track: Used as an input to the VirtualNameGenerator.
    pub fn track_parent(&self) -> VirtualPath {
        VirtualPath {
            file: None,
            ..self.clone()
        }
    }

    /// Parent path of an artist, genre, descriptor, or label: Used as an input to the Sanitizer.
    pub fn entity_parent(&self) -> VirtualPath {
        VirtualPath {
            view: self.view.clone(),
            ..VirtualPath::default()
        }
    }

    fn is_all_tracks(&self) -> bool {
        self.release.as_deref() == Some(ALL_TRACKS)
    }

    /// Parse a normalized absolute path in the virtual filesystem, such as `/1. Releases/x`.
    pub fn parse(views: &[Arc<VirtualViewConfig>], path: &str) -> Result<VirtualPath> {
        // These are paths in the virtual filesystem, so they must not follow the symlinks of the
        // host filesystem (e.g. for a view named `bin`).
        let parts: Vec<&str> = path.split('/').filter(|x| !x.is_empty()).collect();
        let Some(view_name) = parts.first() else {
            return Ok(VirtualPath::default());
        };
        let Some(view) = views.iter().find(|v| v.name == *view_name) else {
            return Err(FsError::ENOENT);
        };

        // Let's abort early if we recognize a path that we _know_ is not valid. This is because
        // invalid file accesses trigger a recalculation of virtual file paths, which we decided to
        // do under the assumption that invalid file accesses would be _rare_. That's not true if we
        // keep getting requests for these stupid paths from shell plugins.
        let last = parts[parts.len() - 1];
        if parts.len() > 1 && [".git", ".DS_Store", ".Trash", ".Trash-1000", "HEAD", ".envrc"].contains(&last) {
            debug!("Raising ENOENT early in the VirtualPath parser because last path part {last} in blacklist.");
            return Err(FsError::ENOENT);
        }

        let levels = view_levels(view.entity);
        if parts.len() - 1 > levels.len() {
            return Err(FsError::ENOENT);
        }
        let mut p = VirtualPath {
            view: Some(view.clone()),
            ..VirtualPath::default()
        };
        for (level, part) in levels.iter().zip(&parts[1..]) {
            let part = Some((*part).to_owned());
            match level {
                Level::Artist => p.artist = part,
                Level::Genre => p.genre = part,
                Level::Descriptor => p.descriptor = part,
                Level::Label => p.label = part,
                Level::Collage => p.collage = part,
                Level::Playlist => p.playlist = part,
                Level::Release => p.release = part,
                Level::File => p.file = part,
            }
        }
        Ok(p)
    }
}

type TemplateEvalKey = (VirtualPath, PathTemplate, String, Option<String>);

/// Generates virtual dirnames and filenames for releases and tracks, and maintains an inverse
/// mapping for looking up release/track UUIDs from their virtual paths.
///
/// This object's data has the following lifecycle:
///
/// 1. MusicLogicalCore calls `list_x_paths` to generate all paths in a directory.
/// 2. Once generated, path->ID can be looked up.
///
/// This means that MusicLogicalCore is responsible for invoking `list_x_paths` upon cache misses /
/// missing file accesses. We end up invoking `list_x_paths` whenever a non-existent path is
/// getattr'ed, which is somewhat excessive, however, we can decouple the virtual templates from
/// the cache this way, and the lookup _miss_ case should be rather rare in normal operations.
///
/// The VirtualNameGenerator also remembers all previous path mappings for 2 hours since last use.
/// This allows Music to continue to serving accesses to old paths, even after the file metadata
/// changed. This is useful, for example, if a directory or file is renamed (due to a metadata
/// change) while its tracks are in a mpv playlist. mpv's requests to the old paths will still
/// resolve, but the old paths will not show up in a readdir call. If old paths collide with new
/// paths, new paths will take precedence.
pub struct VirtualNameGenerator {
    // These are the stateful maps that we use to remember path mappings. They are maps from the
    // (parent_path, virtual path) -> entity ID.
    //
    // Entries expire after 2 hours, which implements the "serve accesses to previous paths"
    // behavior as specified in the struct documentation.
    release_store: TTLCache<(VirtualPath, String), String>,
    track_store: TTLCache<(VirtualPath, String), String>,
    // Cache template evaluations because they're expensive.
    release_template_eval_cache: HashMap<TemplateEvalKey, String>,
    track_template_eval_cache: HashMap<TemplateEvalKey, String>,
}

impl VirtualNameGenerator {
    fn new() -> Self {
        let ttl = Duration::from_secs(60 * 60 * 2);
        Self {
            release_store: TTLCache::new(ttl),
            track_store: TTLCache::new(ttl),
            release_template_eval_cache: HashMap::new(),
            track_template_eval_cache: HashMap::new(),
        }
    }

    /// Given a parent directory and a list of releases, calculates the virtual directory names for
    /// those releases, in the order of the releases. The context is the path context of the
    /// parent directory, with its unsanitized names.
    fn list_release_paths(
        &mut self,
        c: &Config,
        release_parent: &VirtualPath,
        releases: &[Release],
        context: &PathContext,
    ) -> Result<Vec<String>> {
        let Some(view) = &release_parent.view else {
            return Err(FsError::ENOENT);
        };
        let template = &view.path_templates.release;
        // For collision number generation.
        let mut seen: HashSet<String> = HashSet::from([ALL_TRACKS.to_owned()]);
        let prefix_pad_size = releases.len().to_string().len();
        let mut vnames = Vec::with_capacity(releases.len());
        for (idx, release) in releases.iter().enumerate() {
            // Generate a position if we're in a collage.
            let position = release_parent
                .collage
                .as_ref()
                .map(|_| format!("{:0>prefix_pad_size$}", idx + 1));

            // Generate the virtual name.
            let cachekey = (
                release_parent.clone(),
                template.clone(),
                release.metahash.clone(),
                position.clone(),
            );
            let original_vname = match self.release_template_eval_cache.get(&cachekey) {
                Some(vname) => vname.clone(),
                None => {
                    let vname = evaluate_release_template(template, release, Some(context), position.as_deref())?;
                    let vname = sanitize_dirname(c, &vname, false, false);
                    self.release_template_eval_cache.insert(cachekey, vname.clone());
                    vname
                }
            };

            // Handle name collisions by appending a unique discriminator to the end.
            let mut vname = original_vname.clone();
            let mut collision_no = 2;
            while seen.contains(&vname) {
                vname = format!("{original_vname} [{collision_no}]");
                collision_no += 1;
            }

            // Store the generated release name in the cache.
            self.release_store
                .insert((release_parent.clone(), vname.clone()), release.id.clone());
            seen.insert(vname.clone());
            vnames.push(vname);
        }
        Ok(vnames)
    }

    /// Given a parent directory and a list of tracks, calculates the virtual filenames for those
    /// tracks, in the order of the tracks.
    fn list_track_paths(
        &mut self,
        c: &Config,
        track_parent: &VirtualPath,
        tracks: &[Track],
        context: &PathContext,
    ) -> Result<Vec<String>> {
        let Some(view) = &track_parent.view else {
            return Err(FsError::ENOENT);
        };
        let template = if track_parent.is_all_tracks() {
            &view.path_templates.all_tracks
        } else {
            &view.path_templates.track
        };
        // For collision number generation.
        let mut seen: HashSet<String> = HashSet::new();
        let prefix_pad_size = tracks.len().to_string().len();
        let mut vnames = Vec::with_capacity(tracks.len());
        for (idx, track) in tracks.iter().enumerate() {
            // Generate a position if we're in a playlist.
            let position = track_parent
                .playlist
                .as_ref()
                .map(|_| format!("{:0>prefix_pad_size$}", idx + 1));
            // Generate the virtual filename.
            let cachekey = (
                track_parent.clone(),
                template.clone(),
                track.metahash.clone(),
                position.clone(),
            );
            let original_vname = match self.track_template_eval_cache.get(&cachekey) {
                Some(vname) => vname.clone(),
                None => {
                    let vname = evaluate_track_template(template, track, Some(context), position.as_deref())?;
                    let vname = sanitize_filename(c, &vname, false, false);
                    self.track_template_eval_cache.insert(cachekey, vname.clone());
                    vname
                }
            };

            // And in case of a name collision, add an extra number at the end. Iterate to find the
            // first unused number.
            let mut vname = original_vname.clone();
            let mut collision_no = 2;
            while seen.contains(&vname) {
                // Write the collision number before the file extension.
                let ext = suffix(&original_vname);
                let stem = &original_vname[..original_vname.len() - ext.len()];
                vname = format!("{stem} [{collision_no}]{ext}");
                collision_no += 1;
            }

            // Store the generated track name in the cache.
            self.track_store
                .insert((track_parent.clone(), vname.clone()), track.id.clone());
            seen.insert(vname.clone());
            vnames.push(vname);
        }
        Ok(vnames)
    }

    /// Given a release path, return the associated release ID.
    fn lookup_release(&mut self, p: &VirtualPath) -> Option<String> {
        let release = p.release.clone()?;
        // Renews the expiration time.
        self.release_store.get(&(p.release_parent(), release))
    }

    /// Given a track path, return the associated track ID.
    fn lookup_track(&mut self, p: &VirtualPath) -> Option<String> {
        let file = p.file.clone()?;
        // Renews the expiration time.
        self.track_store.get(&(p.track_parent(), file))
    }
}

/// Converts artist/genre/descriptor/label names into their virtual directory names and back. The
/// virtual directory name is the sanitized name, prefixed with `vfs.pinned_prefix` if the name is
/// pinned in the configuration so that it sorts to the top of its view. The mappings are kept per
/// entity type, as the same name may be pinned as an artist but not as a label. The inverse mapping
/// is also kept per view, as names that are the same once sanitized may each be listed in a
/// different view.
///
/// A name that has no inverse mapping yet gets one from a listing of its view, which
/// `MusicLogicalCore::unsanitize` runs.
pub struct Sanitizer {
    pinned: HashMap<TagEntity, HashSet<String>>,
    to_sanitized: HashMap<(TagEntity, String), String>,
    to_unsanitized: HashMap<(VirtualPath, TagEntity, String), String>,
}

impl Sanitizer {
    fn new(c: &Config) -> Self {
        let set = |xs: &[String]| xs.iter().cloned().collect::<HashSet<String>>();
        Self {
            pinned: HashMap::from([
                (TagEntity::Artist, set(&c.vfs.artists_pinned)),
                (TagEntity::Genre, set(&c.vfs.genres_pinned)),
                (TagEntity::Descriptor, set(&c.vfs.descriptors_pinned)),
                (TagEntity::Label, set(&c.vfs.labels_pinned)),
            ]),
            to_sanitized: HashMap::new(),
            to_unsanitized: HashMap::new(),
        }
    }

    fn sanitize(&mut self, c: &Config, entity: TagEntity, unsanitized: &str, parent: &VirtualPath) -> String {
        let key = (entity, unsanitized.to_owned());
        let sanitized = match self.to_sanitized.get(&key) {
            Some(sanitized) => sanitized.clone(),
            None => {
                let mut sanitized = sanitize_dirname(c, unsanitized, true, false);
                if self.pinned[&entity].contains(unsanitized) {
                    // Normalize again, as the prefix may combine with the start of the name.
                    sanitized = normalize_unicode(&format!("{}{sanitized}", c.vfs.pinned_prefix)).into_owned();
                }
                self.to_sanitized.insert(key, sanitized.clone());
                sanitized
            }
        };
        self.to_unsanitized
            .insert((parent.clone(), entity, sanitized.clone()), unsanitized.to_owned());
        sanitized
    }

    fn lookup(&self, entity: TagEntity, sanitized: &str, parent: &VirtualPath) -> Option<String> {
        self.to_unsanitized
            .get(&(parent.clone(), entity, sanitized.to_owned()))
            .cloned()
    }
}

/// I'm great at naming things. This is "can show"-er, determining whether we can show an
/// artist/genre/label based on the configured whitelists and blacklists.
pub struct CanShower {
    artist_w: Option<HashSet<String>>,
    artist_b: Option<HashSet<String>>,
    genre_w: Option<HashSet<String>>,
    genre_b: Option<HashSet<String>>,
    descriptor_w: Option<HashSet<String>>,
    descriptor_b: Option<HashSet<String>>,
    label_w: Option<HashSet<String>>,
    label_b: Option<HashSet<String>>,
}

impl CanShower {
    fn new(c: &Config) -> Self {
        // An empty list is the same as no list.
        let set = |xs: &Option<Vec<String>>| {
            xs.as_ref()
                .filter(|xs| !xs.is_empty())
                .map(|xs| xs.iter().cloned().collect::<HashSet<String>>())
        };
        Self {
            artist_w: set(&c.vfs.artists_whitelist),
            artist_b: set(&c.vfs.artists_blacklist),
            genre_w: set(&c.vfs.genres_whitelist),
            genre_b: set(&c.vfs.genres_blacklist),
            descriptor_w: set(&c.vfs.descriptors_whitelist),
            descriptor_b: set(&c.vfs.descriptors_blacklist),
            label_w: set(&c.vfs.labels_whitelist),
            label_b: set(&c.vfs.labels_blacklist),
        }
    }

    fn check(whitelist: &Option<HashSet<String>>, blacklist: &Option<HashSet<String>>, name: &str) -> bool {
        match (whitelist, blacklist) {
            (Some(w), _) => w.contains(name),
            (None, Some(b)) => !b.contains(name),
            (None, None) => true,
        }
    }

    fn show(&self, entity: TagEntity, name: &str) -> bool {
        match entity {
            TagEntity::Artist => Self::check(&self.artist_w, &self.artist_b, name),
            TagEntity::Genre => Self::check(&self.genre_w, &self.genre_b, name),
            TagEntity::Descriptor => Self::check(&self.descriptor_w, &self.descriptor_b, name),
            TagEntity::Label => Self::check(&self.label_w, &self.label_b, name),
        }
    }
}

/// Fake sentinel for file handler. The VirtualFS struct implements this file handle as a black
/// hole.
pub const DEV_NULL: u64 = 9;

/// FileHandleManager generates file handles and keeps the open files of the host filesystem.
///
/// We translate Music's Virtual Filesystem file handles to the host machine files. This means
/// that every open file of the host system has a corresponding "wrapper" file handle in Music, and
/// we only return Music's file handles from the virtual fs.
///
/// When we receive a Music file handle that maps to a host filesystem operation, we "unwrap" the
/// file handle back to the host file, and then use it.
#[derive(Debug)]
pub struct FileHandleManager {
    state: u64,
    music_to_host_map: HashMap<u64, File>,
}

impl FileHandleManager {
    fn new() -> Self {
        Self {
            state: 10,
            music_to_host_map: HashMap::new(),
        }
    }

    pub fn next_handle(&mut self) -> u64 {
        self.state += 1;
        self.state
    }

    fn wrap_host(&mut self, host: File) -> u64 {
        let fh = self.next_handle();
        self.music_to_host_map.insert(fh, host);
        fh
    }

    fn unwrap_host(&self, music_fh: u64) -> Result<&File> {
        self.music_to_host_map.get(&music_fh).ok_or(FsError::EBADF)
    }
}

/// Open a file of the host filesystem with the flags of an `open` syscall.
fn open_host(path: &Path, flags: i32) -> io::Result<File> {
    let access = flags & libc::O_ACCMODE;
    OpenOptions::new()
        .read(access == libc::O_RDONLY || access == libc::O_RDWR)
        .write(access == libc::O_WRONLY || access == libc::O_RDWR)
        .custom_flags(flags & !libc::O_ACCMODE)
        .open(path)
}

fn is_write(flags: i32) -> bool {
    let access = flags & libc::O_ACCMODE;
    access == libc::O_WRONLY || access == libc::O_RDWR
}

fn is_create(flags: i32) -> bool {
    flags & libc::O_CREAT == libc::O_CREAT
}

/// A directory for the file of a file creation special op, which is deleted when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> io::Result<TempDir> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let name = format!(
            "music-vfs-{}-{}-{nanos}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        // Only the owner may read the files staged here, as with the mount itself.
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileCreationSpecialOp {
    AddTrackToPlaylist { playlist: String },
    NewReleaseCoverArt { release_id: String },
    NewPlaylistCoverArt { playlist: String },
}

#[derive(Debug)]
struct FileCreationState {
    operation: FileCreationSpecialOp,
    ext: String,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stat {
    pub is_dir: bool,
    pub size: u64,
    pub atime: SystemTime,
    pub mtime: SystemTime,
    pub ctime: SystemTime,
}

impl Stat {
    pub fn dir() -> Stat {
        Stat {
            is_dir: true,
            size: 4096,
            atime: SystemTime::UNIX_EPOCH,
            mtime: SystemTime::UNIX_EPOCH,
            ctime: SystemTime::UNIX_EPOCH,
        }
    }

    pub fn file() -> Stat {
        Stat {
            is_dir: false,
            // A file that we make up has nothing to read. macFUSE fails the read of a file that is
            // shorter than its size.
            size: 0,
            ..Stat::dir()
        }
    }

    /// Take the size and the times of a file in the host filesystem, if it exists.
    fn of(mut self, realpath: &Path) -> Stat {
        if let Ok(m) = fs::metadata(realpath) {
            self.size = m.len();
            self.atime = m.accessed().unwrap_or(SystemTime::UNIX_EPOCH);
            self.mtime = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            // The time of the last change is not portable, and the modification time is the closest.
            self.ctime = self.mtime;
        }
        self
    }
}

fn view_tag_entity(entity: VirtualViewEntity) -> Option<TagEntity> {
    match entity {
        VirtualViewEntity::Artist => Some(TagEntity::Artist),
        VirtualViewEntity::Genre => Some(TagEntity::Genre),
        VirtualViewEntity::Descriptor => Some(TagEntity::Descriptor),
        VirtualViewEntity::Label => Some(TagEntity::Label),
        _ => None,
    }
}

/// A matcher for the releases or tracks that are exactly of an artist, genre, descriptor, or label.
fn strict_matcher(tags: Vec<Tag>, name: &str) -> MatcherExpression {
    MatcherExpression::Matcher(Matcher::new(
        tags,
        Pattern {
            needle: name.to_owned(),
            strict_start: true,
            strict_end: true,
            case_insensitive: false,
        },
    ))
}

fn entity_tags(tag: TagEntity, release_artists_only: bool) -> Vec<Tag> {
    match tag {
        TagEntity::Artist if release_artists_only => resolve_tags(&["releaseartist"]).unwrap_or_default(),
        TagEntity::Artist => resolve_tags(&["artist"]).unwrap_or_default(),
        TagEntity::Genre => vec![Tag::Genre],
        TagEntity::Descriptor => vec![Tag::Descriptor],
        TagEntity::Label => vec![Tag::Label],
    }
}

pub struct MusicLogicalCore {
    pub config: Arc<Config>,
    views: Vec<Arc<VirtualViewConfig>>,
    sanitizer: Sanitizer,
    vnames: VirtualNameGenerator,
    can_show: CanShower,
    pub fhandler: FileHandleManager,
    // This map stores the state for "file creation" operations. We currently have two file
    // creation operations:
    //
    // 1. Add Track to Playlist: Because track filenames are not globally unique, the best way to
    //    figure out the track ID is to record the data written, and then parse the written bytes
    //    to find the track ID.
    // 2. New Cover Art: When replacing the cover art of a release or playlist, the new cover art
    //    may have a different "filename" from the virtual `cover.{ext}` filename. We accept any of
    //    the supported filenames as configured by the user. When a new file matching the cover art
    //    filenames is written, it replaces the existing cover art.
    //
    // In order to be able to inspect the written bytes, we must store state across several
    // syscalls (open, write, release). So the process goes:
    //
    // 1. Upon file open, if the syscall matches one of the supported file creation operations,
    //    store the file handle in this map instead.
    // 2. On subsequent write requests to the same path and sentinel file handle, take the
    //    bytes-to-write and store them in the map.
    // 3. On release, process the written bytes and execute the real operation against the music
    //    library.
    file_creation_special_ops: HashMap<u64, FileCreationState>,
    // We want to trigger a cache update whenever we notice that a file has been updated through
    // the virtual filesystem. To do this, we insert the file handle and release ID on open, and
    // then trigger the cache update on release. We use this variable to transport that state
    // between the two syscalls.
    update_release_on_fh_close: HashMap<u64, String>,
}

impl MusicLogicalCore {
    pub fn new(config: Arc<Config>) -> Self {
        Self {
            views: config.vfs.views.iter().cloned().map(Arc::new).collect(),
            sanitizer: Sanitizer::new(&config),
            vnames: VirtualNameGenerator::new(),
            can_show: CanShower::new(&config),
            config,
            fhandler: FileHandleManager::new(),
            file_creation_special_ops: HashMap::new(),
            update_release_on_fh_close: HashMap::new(),
        }
    }

    /// Swap in a new configuration. Everything derived from the configuration is rebuilt: virtual
    /// names, sanitized names, and the whitelists and blacklists. The state of open file handles
    /// is kept, so that a write that started under the old configuration still completes.
    pub fn reload(&mut self, config: Arc<Config>) {
        self.views = config.vfs.views.iter().cloned().map(Arc::new).collect();
        self.sanitizer = Sanitizer::new(&config);
        self.vnames = VirtualNameGenerator::new();
        self.can_show = CanShower::new(&config);
        self.config = config;
    }

    pub fn parse(&self, path: &str) -> Result<VirtualPath> {
        VirtualPath::parse(&self.views, path)
    }

    /// Convert the virtual directory name of an artist, genre, descriptor, or label back to its
    /// name. A name that was not listed yet is looked for in a listing of its view.
    fn unsanitize(&mut self, entity: TagEntity, sanitized: &str, parent: &VirtualPath) -> Result<String> {
        if let Some(x) = self.sanitizer.lookup(entity, sanitized, parent) {
            return Ok(x);
        }
        // This should never happen for a valid path.
        debug!("SANITIZER: Invoking readdir before retrying unsanitized resolution on {sanitized}");
        self.readdir(parent)?;
        self.sanitizer.lookup(entity, sanitized, parent).ok_or(FsError::ENOENT)
    }

    /// Get the kind and unsanitized name of the artist, genre, descriptor, or label that a path is
    /// in.
    fn get_tag_entity(&mut self, p: &VirtualPath) -> Result<Option<(TagEntity, String)>> {
        let entities = [
            (TagEntity::Artist, &p.artist),
            (TagEntity::Genre, &p.genre),
            (TagEntity::Descriptor, &p.descriptor),
            (TagEntity::Label, &p.label),
        ];
        for (tag, sanitized) in entities {
            if let Some(sanitized) = sanitized {
                return Ok(Some((tag, self.unsanitize(tag, sanitized, &p.entity_parent())?)));
            }
        }
        Ok(None)
    }

    /// The path context of a directory, which the path templates of its releases and tracks see.
    fn path_context(&mut self, parent: &VirtualPath) -> Result<PathContext> {
        let mut context = PathContext {
            collage: parent.collage.clone(),
            playlist: parent.playlist.clone(),
            ..PathContext::default()
        };
        match self.get_tag_entity(parent)? {
            Some((TagEntity::Artist, name)) => context.artist = Some(name),
            Some((TagEntity::Genre, name)) => context.genre = Some(name),
            Some((TagEntity::Descriptor, name)) => context.descriptor = Some(name),
            Some((TagEntity::Label, name)) => context.label = Some(name),
            None => {}
        }
        Ok(context)
    }

    fn list_release_paths(&mut self, parent: &VirtualPath, releases: &[Release]) -> Result<Vec<String>> {
        let context = self.path_context(parent)?;
        self.vnames.list_release_paths(&self.config, parent, releases, &context)
    }

    fn list_track_paths(&mut self, parent: &VirtualPath, tracks: &[Track]) -> Result<Vec<String>> {
        let context = self.path_context(parent)?;
        self.vnames.list_track_paths(&self.config, parent, tracks, &context)
    }

    /// Common logic that gets called for each track.
    fn get_track_id(&mut self, p: &VirtualPath) -> Result<String> {
        if let Some(track_id) = self.vnames.lookup_track(p) {
            return Ok(track_id);
        }
        debug!("LOGICAL: Invoking readdir before retrying file virtual name resolution on {p:?}");
        self.readdir(&p.track_parent())?;
        self.vnames.lookup_track(p).ok_or(FsError::ENOENT)
    }

    /// Common logic that gets called for each release.
    fn getattr_release(&mut self, p: &VirtualPath) -> Result<Stat> {
        let release_id = match self.vnames.lookup_release(p) {
            Some(release_id) => release_id,
            None => {
                debug!("LOGICAL: Invoking readdir before retrying release virtual name resolution on {p:?}");
                self.readdir(&p.release_parent())?;
                self.vnames.lookup_release(p).ok_or(FsError::ENOENT)?
            }
        };
        // Handle a potential release deletion here.
        let Some(release) = get_release(&self.config, &release_id)? else {
            debug!("LOGICAL: Resolved release_id does not exist in cache");
            return Err(FsError::ENOENT);
        };

        // If no file, return stat for the release dir.
        let Some(file) = &p.file else {
            return Ok(Stat::dir().of(&release.source_path));
        };
        // Look for files:
        if let Some(cover) = &release.cover_image_path
            && *file == cover_name(cover)
        {
            return Ok(Stat::file().of(cover));
        }
        if *file == format!(".rose.{}.toml", release.id) {
            return Ok(Stat::file().of(&release.source_path.join(file)));
        }
        let track_id = self.get_track_id(p)?;
        if !track_within_release(&self.config, &track_id, &release.id)? {
            debug!("LOGICAL: Resolved track_id not found in the given release");
            return Err(FsError::ENOENT);
        }
        match get_track(&self.config, &track_id)? {
            Some(track) => Ok(Stat::file().of(&track.source_path)),
            None => Err(FsError::ENOENT),
        }
    }

    /// Common logic that gets called for each track in a playlist, a track view, or an `!All
    /// Tracks` directory. The name stores remember old paths, so test that the track still belongs
    /// here.
    fn getattr_track_outside_release(&mut self, p: &VirtualPath) -> Result<Stat> {
        let Some(view) = p.view.clone() else {
            return Err(FsError::ENOENT);
        };
        let track_id = self.get_track_id(p)?;
        let mut matchers: Vec<MatcherExpression> = view.matcher.iter().cloned().collect();
        if let Some((tag, name)) = self.get_tag_entity(p)? {
            matchers.push(strict_matcher(entity_tags(tag, false), &name));
        }
        for matcher in &matchers {
            if find_tracks_matching_rule(&self.config, matcher, Some(std::slice::from_ref(&track_id)))?.is_empty() {
                debug!("LOGICAL: Resolved track_id no longer matches {matcher:?}");
                return Err(FsError::ENOENT);
            }
        }
        match get_track(&self.config, &track_id)? {
            Some(track) => Ok(Stat::file().of(&track.source_path)),
            None => Err(FsError::ENOENT),
        }
    }

    pub fn getattr(&mut self, p: &VirtualPath) -> Result<Stat> {
        debug!("LOGICAL: Received getattr for {p:?}");

        // Root
        let Some(view) = p.view.clone() else {
            return Ok(Stat::dir());
        };

        // Playlists
        if let Some(playlist_name) = &p.playlist {
            let Some(playlist) = get_playlist(&self.config, playlist_name)? else {
                return Err(FsError::ENOENT);
            };
            let Some(file) = &p.file else {
                return Ok(Stat::dir());
            };
            if let Some(cover) = &playlist.cover_path
                && cover_name(cover) == *file
            {
                return Ok(Stat::file().of(cover));
            }
            let track_id = self.get_track_id(p)?;
            if !track_within_playlist(&self.config, &track_id, playlist_name)? {
                return Err(FsError::ENOENT);
            }
            return self.getattr_track_outside_release(p);
        }

        // Collages
        if let Some(collage) = &p.collage {
            if get_collage(&self.config, collage)?.is_none() {
                return Err(FsError::ENOENT);
            }
            if p.is_all_tracks() && p.file.is_some() {
                let track_id = self.get_track_id(p)?;
                let within = match get_track(&self.config, &track_id)? {
                    Some(track) => release_within_collage(&self.config, &track.release.id, collage)?,
                    None => false,
                };
                if !within {
                    return Err(FsError::ENOENT);
                }
            }
        }

        // Artists, Genres, Descriptors, and Labels
        if let Some((tag, name)) = self.get_tag_entity(p)? {
            let exists = match tag {
                TagEntity::Artist => artist_exists(&self.config, &name)?,
                TagEntity::Genre => genre_exists(&self.config, &name)?,
                TagEntity::Descriptor => descriptor_exists(&self.config, &name)?,
                TagEntity::Label => label_exists(&self.config, &name)?,
            };
            if !exists || !self.can_show.show(tag, &name) {
                return Err(FsError::ENOENT);
            }
            // Test the entity against the view's matcher for its own directory and its `!All
            // Tracks` directory. Releases resolve through the name stores, which only contain names
            // that were listed in this view.
            let is_entity_dir = p.file.is_none() && (p.release.is_none() || p.is_all_tracks());
            if is_entity_dir && view.matcher.is_some() && self.list_tag_entity_releases(&view, tag, &name)?.is_empty() {
                return Err(FsError::ENOENT);
            }
        }

        // Tracks that are listed outside of their release.
        if p.file.is_some() && (p.is_all_tracks() || view.entity == VirtualViewEntity::Track) {
            return self.getattr_track_outside_release(p);
        }

        // Releases
        if p.release.is_some() && !p.is_all_tracks() {
            return self.getattr_release(p);
        }

        Ok(Stat::dir())
    }

    /// List the releases of an artist, genre, descriptor, or label that the view's matcher selects.
    fn list_tag_entity_releases(&self, view: &VirtualViewConfig, tag: TagEntity, name: &str) -> Result<Vec<Release>> {
        let matcher = strict_matcher(entity_tags(tag, true), name);
        let releases = find_releases_matching_rule(&self.config, &matcher, true)?;
        let Some(view_matcher) = &view.matcher else {
            return Ok(releases);
        };
        let release_ids: HashSet<String> = find_releases_with_matching_track(&self.config, view_matcher)?
            .into_iter()
            .map(|r| r.id)
            .collect();
        Ok(releases.into_iter().filter(|r| release_ids.contains(&r.id)).collect())
    }

    /// Remove the loose tracks from a listing of releases, except for the ones that the view's
    /// matcher selects explicitly: by their type or by a collage that they were added to.
    fn without_loose_tracks(&self, view: &VirtualViewConfig, releases: Vec<Release>) -> Result<Vec<Release>> {
        let mut in_collage: HashSet<String> = HashSet::new();
        // A negated matcher does not select anything explicitly.
        let matchers = view
            .matcher
            .as_ref()
            .map(|m| m.list_matchers(false))
            .unwrap_or_default();
        for matcher in matchers {
            if matcher.tags.contains(&Tag::ReleaseType) && matches_pattern(&matcher.pattern, "loosetrack") {
                return Ok(releases);
            }
            if matcher.tags.contains(&Tag::Collage) {
                let collage = MatcherExpression::Matcher(Matcher::new([Tag::Collage], matcher.pattern.clone()));
                in_collage.extend(
                    find_releases_matching_rule(&self.config, &collage, true)?
                        .into_iter()
                        .map(|r| r.id),
                );
            }
        }
        Ok(releases
            .into_iter()
            .filter(|r| r.releasetype != "loosetrack" || in_collage.contains(&r.id))
            .collect())
    }

    /// List the unsanitized names of the artists, genres, collages, etc. in the root of a view. If
    /// the view has a matcher, only the entities that have a matching release are listed.
    fn list_view_entities(&self, view: &VirtualViewConfig) -> Result<Vec<String>> {
        let c = &self.config;
        // A view with a matcher decides for itself which releases count, so the options that hide
        // entities which only have new releases do not apply to it.
        let hide_new = view.matcher.is_none();
        let (tag, names): (TagEntity, Vec<String>) = match view.entity {
            VirtualViewEntity::Playlist => return Ok(list_playlists(c)?),
            VirtualViewEntity::Collage => return Ok(list_collages(c)?),
            VirtualViewEntity::Artist => (TagEntity::Artist, list_artists(c)?),
            VirtualViewEntity::Genre => {
                let hide_new = hide_new && c.vfs.hide_genres_with_only_new_releases;
                let genres = list_genres(c)?.into_iter();
                let genres = genres.filter(|g| !(hide_new && g.only_new_releases));
                (TagEntity::Genre, genres.map(|g| g.genre).collect())
            }
            VirtualViewEntity::Descriptor => {
                let hide_new = hide_new && c.vfs.hide_descriptors_with_only_new_releases;
                let descriptors = list_descriptors(c)?.into_iter();
                let descriptors = descriptors.filter(|d| !(hide_new && d.only_new_releases));
                (TagEntity::Descriptor, descriptors.map(|d| d.descriptor).collect())
            }
            VirtualViewEntity::Label => {
                let hide_new = hide_new && c.vfs.hide_labels_with_only_new_releases;
                let labels = list_labels(c)?.into_iter();
                let labels = labels.filter(|l| !(hide_new && l.only_new_releases));
                (TagEntity::Label, labels.map(|l| l.label).collect())
            }
            VirtualViewEntity::Release | VirtualViewEntity::Track => {
                warn!("Impossible: view {} has no entity directories", view.name);
                return Err(FsError::EIO);
            }
        };
        let names = names.into_iter().filter(|x| self.can_show.show(tag, x));
        let Some(matcher) = &view.matcher else {
            return Ok(names.collect());
        };
        let releases = find_releases_with_matching_track(c, matcher)?;
        let matching = list_tag_entities_of_releases(c, tag, &releases);
        Ok(names.filter(|x| matching.contains(x)).collect())
    }

    /// List a flat directory of tracks: a playlist, a track view, or an `!All Tracks` directory.
    fn readdir_tracks(&mut self, p: &VirtualPath, view: &VirtualViewConfig) -> Result<Vec<(String, Stat)>> {
        let c = self.config.clone();
        let tracks = if let Some(playlist) = &p.playlist {
            get_playlist_tracks(&c, playlist)?
        } else if let Some(collage) = &p.collage {
            let releases: Vec<Arc<Release>> = get_collage_releases(&c, collage)?.into_iter().map(Arc::new).collect();
            let tracks = get_tracks_of_releases(&c, &releases)?;
            tracks.into_iter().flat_map(|(_, ts)| ts).collect()
        } else if let Some((tag, name)) = self.get_tag_entity(p)? {
            let tracks = find_tracks_matching_rule(&c, &strict_matcher(entity_tags(tag, false), &name), None)?;
            match &view.matcher {
                Some(matcher) => {
                    let track_ids: Vec<String> = tracks.into_iter().map(|t| t.id).collect();
                    find_tracks_matching_rule(&c, matcher, Some(&track_ids))?
                }
                None => tracks,
            }
        } else if let Some(matcher) = &view.matcher {
            find_tracks_matching_rule(&c, matcher, None)?
        } else {
            list_tracks(&c, None)?
        };
        let vnames = self.list_track_paths(p, &tracks)?;
        Ok(vnames
            .into_iter()
            .zip(&tracks)
            .map(|(vname, trk)| (vname, Stat::file().of(&trk.source_path)))
            .collect())
    }

    /// List a directory of releases: a release view, or an artist, genre, collage, etc.
    fn readdir_releases(&mut self, p: &VirtualPath, view: &VirtualViewConfig) -> Result<Vec<(String, Stat)>> {
        let c = self.config.clone();
        let releases = if let Some(collage) = &p.collage {
            get_collage_releases(&c, collage)?
        } else {
            let releases = if let Some((tag, name)) = self.get_tag_entity(p)? {
                self.list_tag_entity_releases(view, tag, &name)?
            } else if let Some(matcher) = &view.matcher {
                find_releases_with_matching_track(&c, matcher)?
            } else {
                list_releases(&c, None, true)?
            };
            // Loose tracks are left out of the release listings, unless the view asks for them.
            self.without_loose_tracks(view, releases)?
        };
        let mut entries = vec![(ALL_TRACKS.to_owned(), Stat::dir())];
        let vnames = self.list_release_paths(p, &releases)?;
        entries.extend(
            vnames
                .into_iter()
                .zip(&releases)
                .map(|(vname, rls)| (vname, Stat::dir().of(&rls.source_path))),
        );
        Ok(entries)
    }

    pub fn readdir(&mut self, p: &VirtualPath) -> Result<Vec<(String, Stat)>> {
        debug!("LOGICAL: Received readdir for {p:?}");

        // Call getattr to validate existence. We can now assume that the provided path exists. This
        // for example includes checks that a given release belongs to the artist/genre/label/collage
        // its nested under.
        self.getattr(p)?;

        let mut entries = vec![(".".to_owned(), Stat::dir()), ("..".to_owned(), Stat::dir())];

        let Some(view) = p.view.clone() else {
            entries.extend(self.views.iter().map(|v| (v.name.clone(), Stat::dir())));
            return Ok(entries);
        };

        if p.release.is_some() && !p.is_all_tracks() {
            let release = match self.vnames.lookup_release(p) {
                Some(release_id) => get_release(&self.config, &release_id)?,
                None => None,
            };
            let Some(release) = release else {
                return Err(FsError::ENOENT);
            };
            let release = Arc::new(release);
            let tracks = get_tracks_of_release(&self.config, &release)?;
            let vnames = self.list_track_paths(p, &tracks)?;
            entries.extend(
                vnames
                    .into_iter()
                    .zip(&tracks)
                    .map(|(vname, trk)| (vname, Stat::file().of(&trk.source_path))),
            );
            if let Some(cover) = &release.cover_image_path {
                entries.push((cover_name(cover), Stat::file().of(cover)));
            }
            let datafile = format!(".rose.{}.toml", release.id);
            let stat = Stat::file().of(&release.source_path.join(&datafile));
            entries.push((datafile, stat));
            return Ok(entries);
        }

        if let Some(playlist) = &p.playlist {
            let Some(playlist) = get_playlist(&self.config, playlist)? else {
                return Err(FsError::ENOENT);
            };
            if let Some(cover) = &playlist.cover_path {
                entries.push((cover_name(cover), Stat::file().of(cover)));
            }
        }

        if p.playlist.is_some() || p.is_all_tracks() || view.entity == VirtualViewEntity::Track {
            entries.extend(self.readdir_tracks(p, &view)?);
            return Ok(entries);
        }

        if p.artist.is_some()
            || p.genre.is_some()
            || p.descriptor.is_some()
            || p.label.is_some()
            || p.collage.is_some()
            || view.entity == VirtualViewEntity::Release
        {
            entries.extend(self.readdir_releases(p, &view)?);
            return Ok(entries);
        }

        let tag = view_tag_entity(view.entity);
        for name in self.list_view_entities(&view)? {
            // Don't need to sanitize the collage and playlist names because they come from
            // filenames.
            let name = match tag {
                Some(tag) => self.sanitizer.sanitize(&self.config, tag, &name, p),
                None => name,
            };
            entries.push((name, Stat::dir()));
        }
        Ok(entries)
    }

    pub fn unlink(&mut self, p: &VirtualPath) -> Result<()> {
        debug!("LOGICAL: Received unlink for {p:?}");

        // Possible actions:
        // 1. Delete a track from a playlist.
        // 2. Delete cover art from a playlist.
        //
        // Note: We do not support deleting cover art from a release via the delete operation. This
        // is because when removing a release from a collage via `rm -r`, `unlink` gets called
        // recurisvely on every file, including each release's cover art. If we supported removing
        // cover art, all cover art would be removed when we removed a release from a collage.
        if let (Some(playlist_name), Some(file)) = (&p.playlist, &p.file)
            && let Some(playlist) = get_playlist(&self.config, playlist_name)?
        {
            if self.config.valid_cover_arts().contains(&file.to_lowercase()) {
                delete_playlist_cover_art(&self.config, &playlist.name)?;
            } else if let Some(track_id) = self.vnames.lookup_track(p) {
                remove_track_from_playlist(&self.config, playlist_name, &track_id)?;
            }
        }

        // Otherwise, noop. If we return an error, that prevents rmdir from being called when we rm.
        Ok(())
    }

    pub fn mkdir(&mut self, p: &VirtualPath) -> Result<()> {
        debug!("LOGICAL: Received mkdir for {p:?}");

        // Possible actions:
        // 1. Create a new collage.
        // 2. Create a new playlist.
        if let Some(collage) = &p.collage
            && p.release.is_none()
        {
            create_collage(&self.config, collage)?;
            return Ok(());
        }
        if let Some(playlist) = &p.playlist
            && p.file.is_none()
        {
            create_playlist(&self.config, playlist)?;
            return Ok(());
        }

        Err(FsError::EACCES)
    }

    pub fn rmdir(&mut self, p: &VirtualPath) -> Result<()> {
        debug!("LOGICAL: Received rmdir for {p:?}");

        // Possible actions:
        // 1. Delete a collage.
        // 2. Delete a release from an existing collage.
        // 3. Delete a playlist.
        // 4. Delete a release.
        match (&p.collage, &p.release) {
            (Some(collage), None) => {
                delete_collage(&self.config, collage)?;
                return Ok(());
            }
            (Some(collage), Some(_)) => {
                if let Some(release_id) = self.vnames.lookup_release(p) {
                    remove_release_from_collage(&self.config, collage, &release_id)?;
                    return Ok(());
                }
            }
            (None, _) => {}
        }
        if let Some(playlist) = &p.playlist
            && p.file.is_none()
        {
            delete_playlist(&self.config, playlist)?;
            return Ok(());
        }
        if p.collage.is_none()
            && p.release.is_some()
            && let Some(release_id) = self.vnames.lookup_release(p)
        {
            delete_release(&self.config, &release_id)?;
            return Ok(());
        }

        Err(FsError::EACCES)
    }

    pub fn rename(&mut self, old: &VirtualPath, new: &VirtualPath) -> Result<()> {
        debug!("LOGICAL: Received rename for {old:?} {new:?}");

        // Possible actions:
        // 1. Rename a collage.
        // 2. Rename a playlist.
        if old.view == new.view {
            if let (Some(old_collage), Some(new_collage)) = (&old.collage, &new.collage)
                && old_collage != new_collage
                && old.release.is_none()
                && new.release.is_none()
            {
                rename_collage(&self.config, old_collage, new_collage)?;
                return Ok(());
            }
            if let (Some(old_playlist), Some(new_playlist)) = (&old.playlist, &new.playlist)
                && old_playlist != new_playlist
                && old.file.is_none()
                && new.file.is_none()
            {
                rename_playlist(&self.config, old_playlist, new_playlist)?;
                return Ok(());
            }
        }

        Err(FsError::EACCES)
    }

    /// Open the source file of a track. A track that is opened for writing has the cache of its
    /// release updated when the file is closed.
    fn open_track(&mut self, track: &Track, flags: i32) -> Result<u64> {
        let fh = self.fhandler.wrap_host(open_host(&track.source_path, flags)?);
        if is_write(flags) {
            self.update_release_on_fh_close.insert(fh, track.release.id.clone());
        }
        Ok(fh)
    }

    fn begin_file_creation(&mut self, operation: FileCreationSpecialOp, file: &str) -> u64 {
        let fh = self.fhandler.next_handle();
        debug!("LOGICAL: Begin file creation special op {operation:?} for {file} and {fh}");
        self.file_creation_special_ops.insert(
            fh,
            FileCreationState {
                operation,
                ext: suffix(file).to_owned(),
                bytes: vec![],
            },
        );
        fh
    }

    pub fn open(&mut self, p: &VirtualPath, flags: i32) -> Result<u64> {
        debug!("LOGICAL: Received open for {p:?} {flags}");

        let create = is_create(flags);
        let err = if create { FsError::EACCES } else { FsError::ENOENT };
        let (Some(view), Some(file)) = (&p.view, &p.file) else {
            return Err(err);
        };
        let is_cover_art = self.config.valid_cover_arts().contains(&file.to_lowercase());

        // Possible actions:
        // 1. Add a release to a collage (by writing the .rose.{uuid}.toml file) (O_CREAT).
        // 2. Read/write existing music files, cover arts, and .rose.{uuid}.toml files.
        // 3. Replace the cover art of a release (O_CREAT).
        // 4. Add a track to a playlist (O_CREAT).
        // 5. Replace the cover art of a playlist (O_CREAT).
        if let Some(collage) = &p.collage
            && p.release.is_some()
            && create
            && let Some(release_id) = match_stored_data_file(file)
        {
            debug!("LOGICAL: Add release {release_id} to collage {collage}, reached goal of collage addition sequence");
            add_release_to_collage(&self.config, collage, release_id)?;
            return Ok(DEV_NULL);
        }
        if p.is_all_tracks() || view.entity == VirtualViewEntity::Track {
            if let Some(track_id) = self.vnames.lookup_track(p)
                && let Some(track) = get_track(&self.config, &track_id)?
            {
                return self.open_track(&track, flags);
            }
            return Err(err);
        }
        if p.release.is_some()
            && let Some(release_id) = self.vnames.lookup_release(p)
            && let Some(release) = get_release(&self.config, &release_id)?
        {
            // If the file is a music file, handle it as a music file.
            if let Some(track_id) = self.vnames.lookup_track(p)
                && let Some(track) = get_track(&self.config, &track_id)?
            {
                let fh = self.fhandler.wrap_host(open_host(&track.source_path, flags)?);
                if is_write(flags) {
                    self.update_release_on_fh_close.insert(fh, release.id.clone());
                }
                return Ok(fh);
            }
            // If the file is the datafile, pass it through.
            if *file == format!(".rose.{}.toml", release.id) {
                let host = open_host(&release.source_path.join(file), flags)?;
                return Ok(self.fhandler.wrap_host(host));
            }
            // If the file matches the current cover image, then simply pass it through.
            if let Some(cover) = &release.cover_image_path
                && *file == cover_name(cover)
            {
                return Ok(self.fhandler.wrap_host(open_host(cover, flags)?));
            }
            // Otherwise, if we are writing a brand new cover image, initiate the "new-cover-art"
            // sequence.
            if is_cover_art && create {
                let operation = FileCreationSpecialOp::NewReleaseCoverArt {
                    release_id: release.id.clone(),
                };
                return Ok(self.begin_file_creation(operation, file));
            }
            return Err(err);
        }
        if let Some(playlist_name) = &p.playlist {
            let Some(playlist) = get_playlist(&self.config, playlist_name)? else {
                return Err(FsError::ENOENT);
            };
            // If we are trying to create an audio file in the playlist, enter the
            // "add-track-to-playlist" operation sequence. See the struct for more details.
            if SUPPORTED_AUDIO_EXTENSIONS.contains(&suffix(file).to_lowercase().as_str()) && create {
                let operation = FileCreationSpecialOp::AddTrackToPlaylist {
                    playlist: playlist_name.clone(),
                };
                return Ok(self.begin_file_creation(operation, file));
            }
            // If we are trying to create a cover image in the playlist, enter the "new-cover-art"
            // sequence for the playlist.
            if is_cover_art && create {
                let operation = FileCreationSpecialOp::NewPlaylistCoverArt {
                    playlist: playlist_name.clone(),
                };
                return Ok(self.begin_file_creation(operation, file));
            }
            // Otherwise, continue on...
            if let Some(track_id) = self.vnames.lookup_track(p)
                && let Some(track) = get_track(&self.config, &track_id)?
            {
                return self.open_track(&track, flags);
            }
            if let Some(cover) = &playlist.cover_path
                && cover_name(cover) == *file
            {
                return Ok(self.fhandler.wrap_host(open_host(cover, flags)?));
            }
            return Err(err);
        }

        Err(err)
    }

    pub fn read(&mut self, fh: u64, offset: u64, length: usize) -> Result<Vec<u8>> {
        debug!("LOGICAL: Received read for {fh} {offset} {length}");
        if let Some(sop) = self.file_creation_special_ops.get(&fh) {
            debug!("LOGICAL: Matched read to a file creation special op");
            let start = (offset as usize).min(sop.bytes.len());
            let end = start.saturating_add(length).min(sop.bytes.len());
            return Ok(sop.bytes[start..end].to_vec());
        }
        let host = self.fhandler.unwrap_host(fh)?;
        let mut buf = vec![0; length];
        let mut read = 0;
        while read < length {
            match host.read_at(&mut buf[read..], offset + read as u64) {
                Ok(0) => break,
                Ok(n) => read += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        buf.truncate(read);
        Ok(buf)
    }

    pub fn write(&mut self, fh: u64, offset: u64, data: &[u8]) -> Result<usize> {
        debug!("LOGICAL: Received write for {fh} {offset} {}", data.len());
        if let Some(sop) = self.file_creation_special_ops.get_mut(&fh) {
            debug!("LOGICAL: Matched write to a file creation special op");
            sop.bytes.truncate(offset as usize);
            sop.bytes.extend_from_slice(data);
            return Ok(data.len());
        }
        let host = self.fhandler.unwrap_host(fh)?;
        host.write_all_at(data, offset)?;
        Ok(data.len())
    }

    pub fn ftruncate(&mut self, fh: u64, length: u64) -> Result<()> {
        if let Some(sop) = self.file_creation_special_ops.get_mut(&fh) {
            sop.bytes.truncate(length as usize);
            return Ok(());
        }
        Ok(self.fhandler.unwrap_host(fh)?.set_len(length)?)
    }

    pub fn release(&mut self, fh: u64) -> Result<()> {
        debug!("LOGICAL: Received release for {fh}");
        if let Some(sop) = self.file_creation_special_ops.remove(&fh) {
            debug!("LOGICAL: Matched release to a file creation special op");
            if sop.bytes.is_empty() {
                debug!("LOGICAL: Aborting file creation special op release: no bytes to write");
                return Ok(());
            }
            let tmpdir = TempDir::new()?;
            let path = tmpdir.0.join(format!("f{}", sop.ext));
            fs::write(&path, &sop.bytes)?;
            let _lock = write_lock(&self.config)?;
            match sop.operation {
                FileCreationSpecialOp::AddTrackToPlaylist { playlist } => {
                    let Some(track_id) = AudioTags::from_file(&path)?.id else {
                        warn!(
                            "LOGICAL: Failed to parse track_id from file in playlist addition operation \
                             sequence: {fh} {playlist}"
                        );
                        return Ok(());
                    };
                    add_track_to_playlist(&self.config, &playlist, &track_id)?;
                }
                FileCreationSpecialOp::NewReleaseCoverArt { release_id } => {
                    set_release_cover_art(&self.config, &release_id, &path)?;
                }
                FileCreationSpecialOp::NewPlaylistCoverArt { playlist } => {
                    set_playlist_cover_art(&self.config, &playlist, &path)?;
                }
            }
            return Ok(());
        }
        // Close the file before the cache update reads it.
        if self.fhandler.music_to_host_map.remove(&fh).is_none() {
            return Err(FsError::EBADF);
        }
        if let Some(release_id) = self.update_release_on_fh_close.remove(&fh) {
            debug!("LOGICAL: Triggering cache update for release {release_id} after release syscall");
            if let Some(release) = get_release(&self.config, &release_id)? {
                update_cache_for_releases(&self.config, Some(&[release.source_path]), false, false)?;
            }
        }
        Ok(())
    }
}

pub const ROOT_INODE: u64 = 1;

/// Normalize an absolute path of the virtual filesystem: no empty, `.`, or `..` components.
fn normpath(path: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn parent_path(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

fn join_path(parent: &str, name: &str) -> String {
    normpath(&format!("{parent}/{name}"))
}

/// INodeMapper manages the mapping of inodes to paths in our filesystem. We have this because the
/// FUSE protocol makes us manage the inodes...
#[derive(Debug)]
pub struct INodeMapper {
    inode_to_path_map: HashMap<u64, String>,
    path_to_inode_map: HashMap<String, u64>,
    next_inode_ctr: u64,
}

impl INodeMapper {
    fn new() -> Self {
        Self {
            inode_to_path_map: HashMap::from([(ROOT_INODE, "/".to_owned())]),
            path_to_inode_map: HashMap::from([("/".to_owned(), ROOT_INODE)]),
            next_inode_ctr: ROOT_INODE + 1,
        }
    }

    /// Fails with ENOENT if the inode doesn't exist. If the inode is of a directory, you can
    /// optionally pass `name`, which will be concatenated to the directory.
    ///
    /// We normalize `name` to NFC, the form of every name in the read cache and in our readdir
    /// output. MacOS programs such as Finder pass NFD names, even for files that readdir listed in
    /// NFC.
    pub fn get_path(&self, inode: u64, name: Option<&[u8]>) -> Result<String> {
        let path = self.inode_to_path_map.get(&inode).ok_or(FsError::ENOENT)?;
        match name {
            None | Some(b"" | b".") => Ok(path.clone()),
            Some(b"..") => Ok(parent_path(path).to_owned()),
            Some(name) => {
                let name = std::str::from_utf8(name).map_err(|_| FsError::EINVAL)?;
                Ok(join_path(path, &normalize_unicode(name)))
            }
        }
    }

    /// Get the inode of a path. If we've seen the path before, return the cached inode. Otherwise,
    /// generate a new inode and cache it for future accesses.
    pub fn calc_inode(&mut self, path: &str) -> u64 {
        let path = normpath(path);
        if let Some(inode) = self.path_to_inode_map.get(&path) {
            return *inode;
        }
        // Increment to infinity.
        let inode = self.next_inode_ctr;
        self.next_inode_ctr += 1;
        self.path_to_inode_map.insert(path.clone(), inode);
        self.inode_to_path_map.insert(inode, path);
        inode
    }

    fn remove_path(&mut self, path: &str) {
        if let Some(inode) = self.path_to_inode_map.remove(&normpath(path)) {
            self.inode_to_path_map.remove(&inode);
        }
    }

    /// Return the (parent inode, name) of every path that has an inode, except for the root.
    pub fn list_entries(&self) -> Vec<(u64, String)> {
        self.inode_to_path_map
            .values()
            .filter(|path| path.as_str() != "/")
            .filter_map(|path| {
                let parent = self.path_to_inode_map.get(parent_path(path))?;
                Some((*parent, base_name(path).to_owned()))
            })
            .collect()
    }

    fn rename_path(&mut self, old_path: &str, new_path: &str) {
        let Some(inode) = self.path_to_inode_map.remove(&normpath(old_path)) else {
            return;
        };
        let new_path = normpath(new_path);
        self.inode_to_path_map.insert(inode, new_path.clone());
        self.path_to_inode_map.insert(new_path, inode);
    }
}

/// The attributes of an entry of the filesystem: its inode and its stat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryAttributes {
    pub ino: u64,
    pub stat: Stat,
}

/// This is the virtual filesystem struct, which implements commands by delegating the
/// Music-specific logic to MusicLogicalCore and the inode/fd<->path tracking to INodeMapper. This
/// architecture allows us to have a fairly clean logical implementation for Music despite a fairly
/// low-level FUSE library. `MountedVirtualFS` serves it over FUSE.
pub struct VirtualFS {
    pub music: MusicLogicalCore,
    pub inodes: INodeMapper,
    // We cache some items for getattr and lookup for performance reasons--after a ls, getattr is
    // serially called for each item in the directory, and sequential 1k SQLite reads is quite slow
    // in any universe. So whenever we have a readdir, we do a batch read and populate the getattr
    // and lookup caches. The cache is valid for only 1 second, which prevents stale results from
    // being read from it.
    getattr_cache: TTLCache<u64, EntryAttributes>,
    lookup_cache: TTLCache<(u64, String), EntryAttributes>,
    // We handle state for readdir calls here. Because programs invoke readdir multiple times with
    // offsets, we end up with many readdir calls for a single directory. However, we do not want
    // to actually invoke the logical Music readdir call that many times. So we load it once in
    // `opendir`, associate the results with a file handle, and yield results from that handle in
    // `readdir`. We delete the state in `releasedir`.
    //
    // Map of file handle -> (parent inode, child name, child attributes).
    readdir_cache: HashMap<u64, Vec<(u64, String, EntryAttributes)>>,
    // Directory handles that were opened under a configuration that has since been reloaded.
    outdated_dirhandles: HashSet<u64>,
    // The inode of each open directory, and whether the directory has been read from.
    dirhandles: HashMap<u64, (u64, bool)>,
    // Ghost Files: We pretend some files exist in the filesystem, despite them not actually
    // existing. We do this in order to be compatible with the expectations that tools have for
    // filesystems.
    //
    // For example, when we use file writing to add a file to a playlist, that file is immediately
    // renamed to its correct playlist-specific filename upon release. However, `cp` exits with an
    // error, for it followed up the release with an attempt to set file permissions and attributes
    // on a now non-existent file.
    //
    // In order to pretend to tools that we are a Real Filesystem and not some shitty hack of a
    // filesystem, we have these ghost files that exist for a period of time following an
    // operation.
    ghost_existing_files: TTLCache<String, ()>,
    // We support adding releases to collages by "copying" a release directory into the collage
    // directory. What we actually do is:
    //
    // 1. Record the `mkdir`-ed release directory, and pretend that it exists for 5 seconds.
    // 2. Allow arbitrary file opens in that directory. They're all ghost files and therefore
    //    routed to /dev/null.
    // 3. If we receive an O_CREAT open for a `.rose.{uuid}.toml` file, forward that to
    //    MusicLogicalCore so it can handle the release addition to collage.
    in_progress_collage_additions: TTLCache<String, ()>,
}

impl VirtualFS {
    pub fn new(config: Arc<Config>) -> Self {
        Self {
            music: MusicLogicalCore::new(config),
            inodes: INodeMapper::new(),
            getattr_cache: TTLCache::new(Duration::from_secs(1)),
            lookup_cache: TTLCache::new(Duration::from_secs(1)),
            readdir_cache: HashMap::new(),
            outdated_dirhandles: HashSet::new(),
            dirhandles: HashMap::new(),
            ghost_existing_files: TTLCache::new(Duration::from_secs(5)),
            in_progress_collage_additions: TTLCache::new(Duration::from_secs(5)),
        }
    }

    /// Swap in a new configuration. The mounted filesystem serves its requests one at a time and
    /// swaps between two of them, so no request observes a mix of the old and the new
    /// configuration.
    ///
    /// Inodes, open file and directory handles, and ghost files are kept, so that operations which
    /// span multiple requests (reading a file, listing a directory, writing a cover art) continue
    /// across the swap. A path that the new configuration no longer serves resolves to ENOENT on
    /// its next request.
    pub fn reload(&mut self, config: Arc<Config>) {
        self.music.reload(config);
        self.reset_getattr_caches();
        // The open directory handles keep the listings that they were opened with, but those are
        // listings of the old configuration: reading them must not put their entries back into the
        // caches that we just reset.
        self.outdated_dirhandles = self.readdir_cache.keys().copied().collect();
    }

    /// When a write happens, clear these caches. These caches are very short-lived and intended to
    /// make readdir's subsequent getattrs more performant, so this is harmless.
    pub fn reset_getattr_caches(&mut self) {
        self.getattr_cache = TTLCache::new(Duration::from_secs(1));
        self.lookup_cache = TTLCache::new(Duration::from_secs(1));
    }

    pub fn getattr(&mut self, inode: u64) -> Result<EntryAttributes> {
        debug!("FUSE: Received getattr for {inode}");
        // For performance, pull from the getattr cache if possible.
        if let Some(attrs) = self.getattr_cache.get(&inode) {
            return Ok(attrs);
        }
        let spath = self.inodes.get_path(inode, None)?;
        // If this path is a ghost file path; pretend here!
        if self.ghost_existing_files.contains(&spath) {
            debug!("FUSE: Resolved getattr for {spath} as ghost existing file");
            return Ok(EntryAttributes {
                ino: inode,
                stat: Stat::file(),
            });
        }
        // If this directory is a ghost directory path; pretend here!
        if self.in_progress_collage_additions.contains(&spath) {
            debug!("FUSE: Resolved getattr for {spath} as in progress collage addition");
            return Ok(EntryAttributes {
                ino: inode,
                stat: Stat::dir(),
            });
        }
        let vpath = self.music.parse(&spath)?;
        let stat = self.music.getattr(&vpath)?;
        Ok(EntryAttributes { ino: inode, stat })
    }

    pub fn lookup(&mut self, parent_inode: u64, name: &[u8]) -> Result<EntryAttributes> {
        debug!(
            "FUSE: Received lookup for {parent_inode}/{}",
            String::from_utf8_lossy(name)
        );
        // Early exit if we encounter a known bad filename. For some reason, mpv is spamming us with
        // lookup for `:` and after we ENOENT it re-errors in an infinite loop, consuming a core.
        if matches!(name, b":" | b"." | b".." | b"") {
            return Err(FsError::ENOENT);
        }
        let spath = self.inodes.get_path(parent_inode, Some(name))?;
        // For performance, pull from the lookup cache if possible.
        if let Some(attrs) = self.lookup_cache.get(&(parent_inode, base_name(&spath).to_owned())) {
            return Ok(attrs);
        }
        let inode = self.inodes.calc_inode(&spath);
        // If this path is a ghost file path; pretend here!
        if self.ghost_existing_files.contains(&spath) {
            debug!("FUSE: Resolved lookup for {spath} as ghost existing file");
            return Ok(EntryAttributes {
                ino: inode,
                stat: Stat::file(),
            });
        }
        // If this directory is a ghost directory path; pretend here!
        if self
            .in_progress_collage_additions
            .contains(&parent_path(&spath).to_owned())
        {
            debug!("FUSE: Resolved lookup for {spath} as in progress collage addition");
            return Err(FsError::ENOENT);
        }
        let vpath = self.music.parse(&spath)?;
        let stat = self.music.getattr(&vpath)?;
        Ok(EntryAttributes { ino: inode, stat })
    }

    pub fn opendir(&mut self, inode: u64) -> Result<u64> {
        debug!("FUSE: Received opendir for {inode}");
        let entries = self.list_directory(inode)?;
        let fh = self.music.fhandler.next_handle();
        debug!("FUSE: Stored {} nodes into the readdir cache for {fh}", entries.len());
        self.readdir_cache.insert(fh, entries);
        self.dirhandles.insert(fh, (inode, false));
        Ok(fh)
    }

    fn list_directory(&mut self, inode: u64) -> Result<Vec<(u64, String, EntryAttributes)>> {
        let spath = self.inodes.get_path(inode, None)?;
        let listing = if self.in_progress_collage_additions.contains(&spath) {
            // If this directory is a ghost directory path; pretend here!
            debug!("FUSE: Resolved opendir for {spath} as in progress collage addition");
            vec![(".".to_owned(), Stat::dir()), ("..".to_owned(), Stat::dir())]
        } else {
            let vpath = self.music.parse(&spath)?;
            self.music.readdir(&vpath)?
        };
        let mut entries = Vec::with_capacity(listing.len());
        for (name, stat) in listing {
            let ino = self.inodes.calc_inode(&join_path(&spath, &name));
            entries.push((inode, name, EntryAttributes { ino, stat }));
        }
        Ok(entries)
    }

    pub fn releasedir(&mut self, fh: u64) {
        self.outdated_dirhandles.remove(&fh);
        self.readdir_cache.remove(&fh);
        self.dirhandles.remove(&fh);
    }

    /// The entries of an open directory from an offset on: their names, attributes, and the offset
    /// of the entry after them.
    pub fn readdir(&mut self, fh: u64, offset: usize) -> Vec<(String, EntryAttributes, usize)> {
        let mut rval = vec![];
        self.readdir_each(fh, offset, |name, entry, next_offset| {
            rval.push((name.to_owned(), *entry, next_offset));
            true
        });
        rval
    }

    /// Pass the entries from `offset` on to `emit`, until it returns false. The kernel reads a
    /// directory a page at a time, so this visits only the entries that fit in the page.
    pub fn readdir_each(
        &mut self,
        fh: u64,
        offset: usize,
        mut emit: impl FnMut(&str, &EntryAttributes, usize) -> bool,
    ) {
        debug!("FUSE: Received readdir for {fh} {offset}");
        // A directory that is read from its start again is listed again, as rewinddir(3) has it.
        // macFUSE keeps a directory open between the listings of the programs that read it.
        if let Some((inode, read)) = self.dirhandles.get(&fh).copied() {
            if offset == 0 && read {
                let entries = self.list_directory(inode).unwrap_or_default();
                debug!(
                    "FUSE: Stored {} nodes into the readdir cache for {fh} again",
                    entries.len()
                );
                self.readdir_cache.insert(fh, entries);
                self.outdated_dirhandles.remove(&fh);
            }
            self.dirhandles.insert(fh, (inode, true));
        }
        let Some(entries) = self.readdir_cache.get(&fh) else {
            return;
        };
        let seed_caches = !self.outdated_dirhandles.contains(&fh);
        for (i, (parent_inode, name, entry)) in entries.iter().enumerate().skip(offset) {
            if seed_caches {
                self.getattr_cache.insert(entry.ino, *entry);
                self.lookup_cache.insert((*parent_inode, name.clone()), *entry);
            }
            if !emit(name, entry, i + 1) {
                break;
            }
        }
    }

    pub fn open(&mut self, inode: u64, flags: i32) -> Result<u64> {
        debug!("FUSE: Received open for {inode} {flags}");
        let spath = self.inodes.get_path(inode, None)?;
        let vpath = self.music.parse(&spath)?;

        // macFUSE creates a file, closes it, and opens it again to write to it. The first open
        // left a ghost file behind, so a write to a ghost file is the rest of its creation.
        let flags = if cfg!(target_os = "macos") && is_write(flags) && self.ghost_existing_files.contains(&spath) {
            flags | libc::O_CREAT
        } else {
            flags
        };

        // We black hole all files written to an in-progress collage addition, EXCEPT for the Music
        // datafile, which we pass through to MusicLogicalCore.
        let is_datafile_creation = is_create(flags)
            && vpath
                .file
                .as_deref()
                .is_some_and(|f| match_stored_data_file(f).is_some());
        if self
            .in_progress_collage_additions
            .contains(&parent_path(&spath).to_owned())
            && !is_datafile_creation
        {
            debug!("FUSE: Resolved open for {spath} as in progress collage addition");
            self.ghost_existing_files.insert(spath, ());
            return Ok(DEV_NULL);
        }

        // We also black hole all "._*" files on MacOS, which contain extended attribute data which
        // we don't support.
        if vpath.file.as_deref().is_some_and(|f| f.starts_with("._")) {
            self.ghost_existing_files.insert(spath, ());
            return Ok(DEV_NULL);
        }

        let fh = self.music.open(&vpath, flags)?;
        // If this was a create operation, and Music succeeded, flag the filepath as a ghost file and
        // _always_ pretend it exists for the following short duration.
        if is_create(flags) {
            debug!("FUSE: Setting {spath} as ghost existing file");
            self.ghost_existing_files.insert(spath, ());
        }
        Ok(fh)
    }

    pub fn read(&mut self, fh: u64, offset: u64, length: usize) -> Result<Vec<u8>> {
        if fh == DEV_NULL {
            return Ok(vec![]);
        }
        self.music.read(fh, offset, length)
    }

    pub fn write(&mut self, fh: u64, offset: u64, data: &[u8]) -> Result<usize> {
        if fh == DEV_NULL {
            return Ok(data.len());
        }
        self.music.write(fh, offset, data)
    }

    pub fn release(&mut self, fh: u64) -> Result<()> {
        debug!("FUSE: Received release for {fh}");
        if fh == DEV_NULL {
            return Ok(());
        }
        self.music.release(fh)
    }

    pub fn ftruncate(&mut self, fh: u64, length: u64) -> Result<()> {
        if fh == DEV_NULL {
            return Ok(());
        }
        self.music.ftruncate(fh, length)
    }

    pub fn create(&mut self, parent_inode: u64, name: &[u8], flags: i32) -> Result<(u64, EntryAttributes)> {
        debug!(
            "FUSE: Received create for {parent_inode}/{}",
            String::from_utf8_lossy(name)
        );
        let path = self.inodes.get_path(parent_inode, Some(name))?;
        let inode = self.inodes.calc_inode(&path);
        let fh = self.open(inode, flags)?;
        self.reset_getattr_caches();
        Ok((
            fh,
            EntryAttributes {
                ino: inode,
                stat: Stat::file(),
            },
        ))
    }

    pub fn unlink(&mut self, parent_inode: u64, name: &[u8]) -> Result<()> {
        debug!(
            "FUSE: Received unlink for {parent_inode}/{}",
            String::from_utf8_lossy(name)
        );
        let spath = self.inodes.get_path(parent_inode, Some(name))?;
        let vpath = self.music.parse(&spath)?;
        self.music.unlink(&vpath)?;
        self.reset_getattr_caches();
        self.inodes.remove_path(&spath);
        self.ghost_existing_files.remove(&spath);
        Ok(())
    }

    pub fn mkdir(&mut self, parent_inode: u64, name: &[u8]) -> Result<EntryAttributes> {
        debug!(
            "FUSE: Received mkdir for {parent_inode}/{}",
            String::from_utf8_lossy(name)
        );
        let spath = self.inodes.get_path(parent_inode, Some(name))?;
        let vpath = self.music.parse(&spath)?;

        if vpath.collage.is_some() && vpath.release.is_some() {
            // If we're creating a release in a collage, then this is the collage addition sequence.
            // Flag the directory and exit with the standard response. See the comment in the struct
            // to learn more.
            self.in_progress_collage_additions.insert(spath.clone(), ());
        } else {
            self.music.mkdir(&vpath)?;
            self.reset_getattr_caches();
        }
        Ok(EntryAttributes {
            ino: self.inodes.calc_inode(&spath),
            stat: Stat::dir(),
        })
    }

    pub fn rmdir(&mut self, parent_inode: u64, name: &[u8]) -> Result<()> {
        debug!(
            "FUSE: Received rmdir for {parent_inode}/{}",
            String::from_utf8_lossy(name)
        );
        let spath = self.inodes.get_path(parent_inode, Some(name))?;
        let vpath = self.music.parse(&spath)?;
        self.music.rmdir(&vpath)?;
        self.reset_getattr_caches();
        self.inodes.remove_path(&spath);
        self.in_progress_collage_additions.remove(&spath);
        Ok(())
    }

    pub fn rename(
        &mut self,
        old_parent_inode: u64,
        old_name: &[u8],
        new_parent_inode: u64,
        new_name: &[u8],
    ) -> Result<()> {
        let old_spath = self.inodes.get_path(old_parent_inode, Some(old_name))?;
        let new_spath = self.inodes.get_path(new_parent_inode, Some(new_name))?;
        debug!("FUSE: Received rename for {old_spath} to {new_spath}");
        let old_vpath = self.music.parse(&old_spath)?;
        let new_vpath = self.music.parse(&new_spath)?;
        self.music.rename(&old_vpath, &new_vpath)?;
        self.reset_getattr_caches();
        self.inodes.rename_path(&old_spath, &new_spath);
        Ok(())
    }

    /// Tools expect this syscall to exist, so it does not error, but also does not do anything.
    pub fn mknod(&mut self, parent_inode: u64, name: &[u8]) -> Result<EntryAttributes> {
        let path = self.inodes.get_path(parent_inode, Some(name))?;
        Ok(EntryAttributes {
            ino: self.inodes.calc_inode(&path),
            stat: Stat::file(),
        })
    }
}

/// The kernel caches a looked up name for this long.
const ENTRY_TIMEOUT: Duration = Duration::from_secs(30);
/// The kernel caches the attributes of a file for this long. Files change size as they are written
/// through us and through the source directory, so we keep this short.
const ATTR_TIMEOUT: Duration = Duration::from_secs(1);

/// Serves a VirtualFS over FUSE: translates the requests of `fuser` into calls on VirtualFS, and
/// its results into replies. Requests are served one at a time, as VirtualFS is one piece of
/// state. The configuration reload swaps in between two requests.
pub struct MountedVirtualFS {
    fs: Arc<Mutex<VirtualFS>>,
    uid: u32,
    gid: u32,
    // Well, this should be ok for now. I really don't want to track this... we indeed change inodes
    // across FS restarts.
    generation: Generation,
}

fn lock_fs(fs: &Mutex<VirtualFS>) -> MutexGuard<'_, VirtualFS> {
    // A request that panicked has not left the state half-written in a way that the other requests
    // cannot handle, so keep serving.
    fs.lock().unwrap_or_else(|e| e.into_inner())
}

fn errno(e: FsError) -> Errno {
    Errno::from_i32(e.0)
}

impl MountedVirtualFS {
    pub fn new(fs: Arc<Mutex<VirtualFS>>) -> Self {
        let generation = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| u64::from(d.subsec_nanos()) % 1_000_000);
        Self {
            fs,
            uid: Uid::current().as_raw(),
            gid: Gid::current().as_raw(),
            generation: Generation(generation),
        }
    }

    fn fs(&self) -> MutexGuard<'_, VirtualFS> {
        lock_fs(&self.fs)
    }

    fn file_attr(&self, attrs: &EntryAttributes) -> FileAttr {
        let stat = &attrs.stat;
        FileAttr {
            ino: INodeNo(attrs.ino),
            size: stat.size,
            blocks: stat.size.div_ceil(512),
            atime: stat.atime,
            mtime: stat.mtime,
            ctime: stat.ctime,
            crtime: stat.ctime,
            kind: file_type(stat),
            perm: if stat.is_dir { 0o755 } else { 0o644 },
            nlink: 4,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn reply_entry(&self, result: Result<EntryAttributes>, reply: ReplyEntry) {
        match result {
            Ok(attrs) => {
                reply.entry_with_ttls(&ATTR_TIMEOUT, &ENTRY_TIMEOUT, &self.file_attr(&attrs), self.generation);
            }
            Err(e) => reply.error(errno(e)),
        }
    }
}

fn file_type(stat: &Stat) -> FileType {
    if stat.is_dir {
        FileType::Directory
    } else {
        FileType::RegularFile
    }
}

fn reply_empty(result: Result<()>, reply: ReplyEmpty) {
    match result {
        Ok(()) => reply.ok(),
        Err(e) => reply.error(errno(e)),
    }
}

impl Filesystem for MountedVirtualFS {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let result = self.fs().lookup(parent.0, name.as_bytes());
        self.reply_entry(result, reply);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let result = self.fs().getattr(ino.0);
        match result {
            Ok(attrs) => reply.attr(&ATTR_TIMEOUT, &self.file_attr(&attrs)),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        changes: SetAttr,
        fh: Option<FileHandle>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        // The only attribute that we change is the size of an open file. Tools expect the others to
        // succeed, so they do, without changing anything.
        let mut fs = self.fs();
        let mut result = Ok(());
        if let (Some(size), Some(fh)) = (changes.size, fh) {
            result = fs.ftruncate(fh.0, size);
            fs.reset_getattr_caches();
        }
        let result = result.and_then(|()| fs.getattr(ino.0));
        drop(fs);
        match result {
            Ok(attrs) => reply.attr(&ATTR_TIMEOUT, &self.file_attr(&attrs)),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn mknod(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _kind: FileType,
        _mode: fuser::Mode,
        _umask: fuser::Mode,
        _rdev: u32,
        _owner: fuser::Owner,
        _security_contexts: &[fuser::SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        let result = self.fs().mknod(parent.0, name.as_bytes());
        self.reply_entry(result, reply);
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: fuser::Mode,
        _umask: fuser::Mode,
        _owner: fuser::Owner,
        _security_contexts: &[fuser::SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        let result = self.fs().mkdir(parent.0, name.as_bytes());
        self.reply_entry(result, reply);
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        reply_empty(self.fs().unlink(parent.0, name.as_bytes()), reply);
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        reply_empty(self.fs().rmdir(parent.0, name.as_bytes()), reply);
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        _flags: RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        let result = self
            .fs()
            .rename(parent.0, name.as_bytes(), newparent.0, newname.as_bytes());
        reply_empty(result, reply);
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill_suid_gid: bool, reply: ReplyOpen) {
        let result = self.fs().open(ino.0, flags.0);
        match result {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: fuser::Mode,
        _umask: fuser::Mode,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        _security_contexts: &[fuser::SecurityContext<'_>],
        reply: ReplyCreate,
    ) {
        // The kernel does not always pass the O_CREAT of the open call along.
        let result = self.fs().create(parent.0, name.as_bytes(), flags.0 | libc::O_CREAT);
        match result {
            Ok((fh, attrs)) => reply.created_with_ttls(
                &ATTR_TIMEOUT,
                &ENTRY_TIMEOUT,
                &self.file_attr(&attrs),
                self.generation,
                FileHandle(fh),
                FopenFlags::empty(),
            ),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let result = self.fs().read(fh.0, offset, size as usize);
        match result {
            Ok(data) => reply.data(&data),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let result = self.fs().write(fh.0, offset, data);
        match result {
            Ok(written) => reply.written(written as u32),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn flush(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _lock_owner: LockOwner, reply: ReplyEmpty) {
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        let mut fs = self.fs();
        let result = fs.release(fh.0);
        // The release of a file is what applies a write to the library.
        fs.reset_getattr_caches();
        drop(fs);
        reply_empty(result, reply);
    }

    fn fsync(&self, _req: &Request, _ino: INodeNo, _fh: FileHandle, _datasync: bool, reply: ReplyEmpty) {
        reply.ok();
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let result = self.fs().opendir(ino.0);
        match result {
            Ok(fh) => reply.opened(FileHandle(fh), FopenFlags::empty()),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn readdir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, offset: u64, mut reply: ReplyDirectory) {
        self.fs()
            .readdir_each(fh.0, offset as usize, |name, attrs, next_offset| {
                // The reply is full: the kernel asks for the rest with another request.
                !reply.add(INodeNo(attrs.ino), next_offset as u64, file_type(&attrs.stat), name)
            });
        reply.ok();
    }

    fn releasedir(&self, _req: &Request, _ino: INodeNo, fh: FileHandle, _flags: OpenFlags, reply: ReplyEmpty) {
        self.fs().releasedir(fh.0);
        reply.ok();
    }

    // ============================================================================================
    // Unimplemented stubs. Tools expect these syscalls to exist, so we implement versions of them
    // that do not error, but also do not do anything.
    // ============================================================================================

    fn forget(&self, _req: &Request, _ino: INodeNo, _nlookup: u64) {
        // Clear the cache in case someone makes a request later...
        self.fs().reset_getattr_caches();
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        // 16GB of 4KB blocks, all of them free, and an arbitrary number of file nodes.
        let blocks = 1024 * 1024 * 16;
        reply.statfs(blocks, blocks, blocks, 1024 * 128, 1024 * 64, 4096, 255, 4096);
    }

    fn getxattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, _size: u32, reply: ReplyXattr) {
        reply.error(Errno::NO_XATTR);
    }

    fn setxattr(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _name: &OsStr,
        _value: &[u8],
        _flags: fuser::XattrFlags,
        _position: u32,
        _kill_sgid: bool,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn listxattr(&self, _req: &Request, _ino: INodeNo, size: u32, reply: ReplyXattr) {
        if size == 0 {
            reply.size(0);
        } else {
            reply.data(&[]);
        }
    }

    fn removexattr(&self, _req: &Request, _ino: INodeNo, _name: &OsStr, reply: ReplyEmpty) {
        reply.error(Errno::NO_XATTR);
    }
}

/// The signal that tells a mounted virtual filesystem to reload its configuration.
pub const RELOAD_SIGNAL: i32 = SIGUSR2;

#[derive(Debug)]
pub enum VirtualFSError {
    /// The virtual filesystem cannot serve the configuration.
    Config(ConfigError),
    Cache(CacheError),
    /// The mount itself failed.
    Io(io::Error),
}

impl fmt::Display for VirtualFSError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VirtualFSError::Config(e) => e.fmt(f),
            VirtualFSError::Cache(e) => e.fmt(f),
            VirtualFSError::Io(e) => write!(f, "Failed to mount the virtual filesystem: {e}"),
        }
    }
}

impl std::error::Error for VirtualFSError {}

impl From<ConfigError> for VirtualFSError {
    fn from(e: ConfigError) -> Self {
        VirtualFSError::Config(e)
    }
}

impl From<CacheError> for VirtualFSError {
    fn from(e: CacheError) -> Self {
        VirtualFSError::Cache(e)
    }
}

impl From<io::Error> for VirtualFSError {
    fn from(e: io::Error) -> Self {
        VirtualFSError::Io(e)
    }
}

/// Fetches a new configuration for a mounted virtual filesystem. The error is logged.
pub type ReloadConfig = Box<dyn Fn() -> std::result::Result<Config, String> + Send>;

/// Mount the virtual filesystem and serve it until it is unmounted, or until the process receives
/// SIGINT or SIGTERM. If `reload_config` is passed, the filesystem calls it to fetch a new
/// configuration whenever the process receives `RELOAD_SIGNAL`, and applies that configuration
/// without unmounting.
pub fn mount_virtualfs(c: Config, reload_config: Option<ReloadConfig>) -> std::result::Result<(), VirtualFSError> {
    // We mount for the owner only, and without auto_unmount: `fusermount3` only grants either to
    // users that `/etc/fuse.conf` sets `user_allow_other` for.
    let mut options = fuser::Config::default();
    options.mount_options.push(MountOption::FSName("music".to_owned()));
    if cfg!(target_os = "macos") {
        // Prevent .DS_Store.
        options
            .mount_options
            .push(MountOption::CUSTOM("noappledouble".to_owned()));
        // Disable caching.
        options
            .mount_options
            .push(MountOption::CUSTOM("nolocalcaches".to_owned()));
    }

    let c = Arc::new(c);
    let fs = Arc::new(Mutex::new(VirtualFS::new(c.clone())));
    let mut session = match Session::new(MountedVirtualFS::new(fs.clone()), &c.vfs.mount_dir, &options) {
        // Before macOS 27, macFUSE does not say which user makes a request, and a mount for the
        // owner only is refused. The mount keeps no other user out there either way.
        Err(e) if cfg!(target_os = "macos") && e.kind() == std::io::ErrorKind::Unsupported => {
            warn!("Mounting the virtual filesystem for all users, as this macOS cannot mount it for its owner: {e}");
            options.acl = fuser::SessionACL::All;
            Session::new(MountedVirtualFS::new(fs.clone()), &c.vfs.mount_dir, &options)?
        }
        session => session?,
    };
    let mut unmounter = session.unmount_callable();
    let notifier = session.notifier();

    // Take over the signals before we advertise the process as reloadable: the default action of
    // the reload signal is to terminate the process.
    let reloadable = reload_config.is_some();
    let mut signals = Signals::new(if reloadable {
        &[SIGINT, SIGTERM, RELOAD_SIGNAL][..]
    } else {
        &[SIGINT, SIGTERM][..]
    })?;
    let _registration = if reloadable {
        Some(MountedPid::register(&c)?)
    } else {
        None
    };
    let signals_handle = signals.handle();
    let listener = std::thread::spawn(move || {
        for signal in signals.forever() {
            if signal != RELOAD_SIGNAL {
                info!("Received signal {signal}: unmounting the virtual filesystem");
                if let Err(e) = unmounter.unmount() {
                    error!("Failed to unmount the virtual filesystem: {e}");
                }
                continue;
            }
            if let Some(reload_config) = &reload_config {
                reload_on_signal(&fs, &notifier, reload_config);
            }
        }
    });

    let result = session.run();
    // Stop the listener, so that it lets go of the filesystem once the mount is gone.
    signals_handle.close();
    if listener.join().is_err() {
        error!("The signal listener of the virtual filesystem panicked");
    }
    result?;
    Ok(())
}

/// Fail if the virtual filesystem cannot serve this configuration.
pub fn validate_virtualfs_config(c: &Config) -> std::result::Result<(), ConfigError> {
    c.validate_path_templates_expensive()?;
    if !c.music_source_dir.is_dir() {
        return Err(ConfigError::InvalidValue(format!(
            "Invalid value for music_source_dir: {} is not a directory",
            c.music_source_dir.display()
        )));
    }
    Ok(())
}

/// Apply the reloaded configuration to `fs`.
fn reload_on_signal(fs: &Mutex<VirtualFS>, notifier: &Notifier, reload_config: &ReloadConfig) {
    info!("Received reload signal: reloading the configuration of the virtual filesystem");
    let new = reload_config().and_then(|new| match validate_virtualfs_config(&new) {
        Ok(()) => Ok(new),
        Err(e) => Err(e.to_string()),
    });
    let new = match new {
        Ok(new) => new,
        Err(e) => {
            error!("Failed to reload the configuration: the virtual filesystem keeps its current one: {e}");
            // The command that signalled us has parsed the rejected configuration, which may have
            // invalidated the cache. Applying the current configuration again restores the cache.
            let current = lock_fs(fs).music.config.clone();
            (*current).clone()
        }
    };
    if let Err(e) = apply_reloaded_config(fs, notifier, new) {
        error!("Failed to apply the reloaded configuration to the virtual filesystem: {e}");
    }
}

fn apply_reloaded_config(
    fs: &Mutex<VirtualFS>,
    notifier: &Notifier,
    mut new: Config,
) -> std::result::Result<(), CacheError> {
    let old = lock_fs(fs).music.config.clone();
    if new.vfs.mount_dir != old.vfs.mount_dir {
        warn!(
            "Ignoring the new vfs.mount_dir ({}): the virtual filesystem stays mounted at {} until it is remounted",
            new.vfs.mount_dir.display(),
            old.vfs.mount_dir.display()
        );
        new.vfs.mount_dir = old.vfs.mount_dir.clone();
    }
    if new.cache_dir != old.cache_dir {
        warn!(
            "Ignoring the new cache_dir ({}): the virtual filesystem keeps using {} until it is remounted",
            new.cache_dir.display(),
            old.cache_dir.display()
        );
        new.cache_dir = old.cache_dir.clone();
    }
    let new = Arc::new(new);

    let stale_entries = {
        let mut fs = lock_fs(fs);
        // The cache is derived from the configuration: drop it if the new configuration invalidates
        // it. This recreates the database, so it happens under the lock, where no request reads it.
        maybe_invalidate_cache_database(&new)?;
        fs.reload(new.clone());
        fs.inodes.list_entries()
    };
    // The kernel caches the directory entries that it has looked up. Drop them, so that paths which
    // the new configuration no longer serves disappear shortly after the swap (the kernel processes
    // the invalidation asynchronously) and not when the kernel's cache expires.
    // We do this outside of the lock, as the kernel may block us on a request that it is waiting on.
    for (parent_inode, name) in stale_entries {
        let _ = notifier.inval_entry(INodeNo(parent_inode), OsStr::new(&name));
    }
    info!("Reloaded the configuration of the virtual filesystem");
    // And pick up whatever the new configuration changes in the cache, as we do when mounting.
    update_cache(&new, false, false)
}

/// The record of this process as a mounted virtual filesystem, so that `reload_virtualfs` can find
/// it. The record is a file named after the PID. We hold an exclusive lock on that file for as long
/// as we are mounted, which tells a live mount apart from a stale record whose PID was since
/// reused.
struct MountedPid {
    path: PathBuf,
    _file: File,
}

impl MountedPid {
    fn register(c: &Config) -> io::Result<MountedPid> {
        let dir = c.vfs_pids_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join(std::process::id().to_string());
        let mut file = File::create(&path)?;
        file.lock()?;
        file.write_all(c.vfs.mount_dir.as_os_str().as_bytes())?;
        file.flush()?;
        Ok(MountedPid { path, _file: file })
    }
}

impl Drop for MountedPid {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Signal every mounted virtual filesystem to reload its configuration. Returns the PIDs of the
/// signalled processes. The reload itself happens asynchronously in those processes.
pub fn reload_virtualfs(c: &Config) -> Vec<i32> {
    let mut pids = vec![];
    let Ok(entries) = fs::read_dir(c.vfs_pids_dir()) else {
        return pids;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let pid = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.parse::<i32>().ok());
        let (Some(pid), Ok(file)) = (pid, File::open(&path)) else {
            debug!("Skipping unreadable virtual filesystem PID file {}", path.display());
            continue;
        };
        match file.try_lock() {
            // The lock is held, so the mount is alive.
            Err(TryLockError::WouldBlock) => {
                if kill(Pid::from_raw(pid), Signal::SIGUSR2).is_ok() {
                    pids.push(pid);
                }
            }
            Ok(()) => {
                let _ = fs::remove_file(&path);
            }
            Err(TryLockError::Error(e)) => {
                debug!(
                    "Skipping unreadable virtual filesystem PID file {}: {e}",
                    path.display()
                );
            }
        }
    }
    pids
}

pub fn unmount_virtualfs(c: &Config) {
    let _ = Command::new("umount").arg(&c.vfs.mount_dir).status();
}
