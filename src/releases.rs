//! The releases module provides functions for interacting with releases.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use indexmap::IndexMap;
use log::{debug, error, info, warn};
use regex::Regex;
use toml::{Table, Value};

use rayon::prelude::*;

use crate::audiotags::{
    AudioTags, AudioTagsError, MusicDate, MusicDateOrRange, MusicDateRange, WrittenTrack, read_embedded_arts,
    remove_embedded_arts,
};
use crate::cache::{
    CacheError, Release, ReleaseFilter, STORED_DATA_FILE_REGEX, Track, filter_releases, find_release_datafile,
    get_release, get_tracks_of_release, get_tracks_of_releases, init_thread_pool, list_reflushable_track_ids,
    list_releases, make_release_logtext, update_cache_evict_nonexistent_releases, update_cache_for_collages,
    update_cache_for_playlists, update_cache_for_releases, update_releases_of_written_tracks, write_lock,
};
use crate::common::{
    Artist, ArtistMapping, copyfile, sanitize_dirname, sanitize_filename, splitext, strip, toml_dumps, uniq,
};
use crate::config::Config;
use crate::rule_parser::{Action, Matcher, MatcherExpression, Tag, shell_quote};
use crate::rules::{
    ExecuteOptions, RulesError, execute_metadata_actions, fast_search_for_matching_releases,
    filter_release_false_positives_using_read_cache, matches_pattern,
};
use crate::templates::{artistsfmt, evaluate_release_template, evaluate_track_template};
use crate::tracks::{expand_case_insensitive_matcher, find_tracks_matching_rule, is_exact_pattern, tags_of_alias};

#[derive(Debug)]
pub enum ReleasesError {
    InvalidCoverArtFile(String),
    ReleaseDoesNotExist(String),
    ReleaseEditFailed(String),
    InvalidReleaseEditResumeFile(String),
    UnknownArtistRole(String),
    InvalidRatingValue(String),
    Rules(RulesError),
    Cache(CacheError),
    /// The library is not in the state that we expect it to be in.
    Music(String),
}

impl fmt::Display for ReleasesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCoverArtFile(m)
            | Self::ReleaseDoesNotExist(m)
            | Self::ReleaseEditFailed(m)
            | Self::InvalidReleaseEditResumeFile(m)
            | Self::UnknownArtistRole(m)
            | Self::InvalidRatingValue(m)
            | Self::Music(m) => f.write_str(m),
            Self::Rules(e) => e.fmt(f),
            Self::Cache(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ReleasesError {}

impl From<RulesError> for ReleasesError {
    fn from(e: RulesError) -> Self {
        match e {
            RulesError::Cache(e) => Self::Cache(e),
            e => Self::Rules(e),
        }
    }
}

impl From<CacheError> for ReleasesError {
    fn from(e: CacheError) -> Self {
        Self::Cache(e)
    }
}

impl From<AudioTagsError> for ReleasesError {
    fn from(e: AudioTagsError) -> Self {
        Self::Cache(e.into())
    }
}

impl From<std::io::Error> for ReleasesError {
    fn from(e: std::io::Error) -> Self {
        Self::Cache(e.into())
    }
}

type Result<T> = std::result::Result<T, ReleasesError>;

/// Move a file or directory to the trash.
pub(crate) fn send2trash(path: &Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::default();
    // The default of macOS asks Finder to trash the file, which needs the permission to automate
    // Finder and leaves a .DS_Store in the directory of the file.
    #[cfg(target_os = "macos")]
    trash::macos::TrashContextExtMacos::set_delete_method(&mut context, trash::macos::DeleteMethod::NsFileManager);
    context.delete(path).map_err(std::io::Error::other)
}

fn require_release(c: &Config, release_id: &str) -> Result<Release> {
    get_release(c, release_id)?
        .ok_or_else(|| ReleasesError::ReleaseDoesNotExist(format!("Release {release_id} does not exist")))
}

fn release_logtext(release: &Release) -> String {
    make_release_logtext(&release.releasetitle, release.releasedate, &release.releaseartists)
}

pub fn delete_release(c: &Config, release_id: &str) -> Result<()> {
    let release = require_release(c, release_id)?;
    let _lock = write_lock(c)?;
    send2trash(&release.source_path)?;
    info!("Trashed release {}", release_logtext(&release));
    update_cache_evict_nonexistent_releases(c)?;
    // Update all collages and playlists so that the release is removed from whichever it was in.
    // TODO: Move this into the cache evict nonexistent releases and make it more efficient.
    update_cache_for_collages(c, None, true)?;
    update_cache_for_playlists(c, None, true)?;
    Ok(())
}

/// Rewrite the datafile of a release under the write lock, and then update the cache. `edit` modifies the
/// datafile and returns the text to log, or `None` if the datafile already holds what it sets: the
/// datafile is then left as it is on disk.
fn edit_release_datafile(
    c: &Config,
    release_id: &str,
    edit: impl FnOnce(&mut Table, &str) -> Option<String>,
) -> Result<()> {
    let release = require_release(c, release_id)?;
    let Some(f) = find_release_datafile(&release.source_path)? else {
        error!("Failed to find .rose.toml in {}", release.source_path.display());
        return Ok(());
    };
    let _lock = write_lock(c)?;
    let mut data: Table = fs::read_to_string(&f)?
        .parse()
        .map_err(|e| CacheError::Decode(format!("Failed to read datafile {}: {e}", f.display())))?;
    if let Some(logtext) = edit(&mut data, &release_logtext(&release)) {
        fs::write(&f, toml_dumps(&data))?;
        info!("{logtext}");
    }
    update_cache_for_releases(c, Some(&[release.source_path]), true, false)?;
    Ok(())
}

fn python_bool(x: bool) -> &'static str {
    if x { "True" } else { "False" }
}

/// Set a flag of the datafile. Returns whether the datafile changed.
fn set_flag(data: &mut Table, key: &str, value: bool) -> bool {
    data.insert(key.to_string(), Value::Boolean(value)) != Some(Value::Boolean(value))
}

/// Set whether a release is flagged as new. Setting the value that the release already has leaves
/// the release as it is.
pub fn set_release_new(c: &Config, release_id: &str, new: bool) -> Result<()> {
    edit_release_datafile(c, release_id, |data, logtext| {
        set_flag(data, "new", new).then(|| format!("Set \"new\"-ness of release {logtext} to {}", python_bool(new)))
    })
}

/// Set whether a release is a favorite. Setting the value that the release already has leaves the
/// release as it is.
pub fn set_release_favorite(c: &Config, release_id: &str, favorite: bool) -> Result<()> {
    edit_release_datafile(c, release_id, |data, logtext| {
        set_flag(data, "favorite", favorite).then(|| {
            format!(
                "Set \"favorite\"-ness of release {logtext} to {}",
                python_bool(favorite)
            )
        })
    })
}

pub fn set_release_rating(c: &Config, release_id: &str, rating: Option<i64>) -> Result<()> {
    if let Some(rating) = rating
        && !(1..=100).contains(&rating)
    {
        return Err(ReleasesError::InvalidRatingValue(format!(
            "Rating must be between 1 and 100, got {rating}"
        )));
    }
    edit_release_datafile(c, release_id, |data, logtext| {
        match rating {
            Some(rating) => {
                data.insert("rating".to_string(), Value::Integer(rating));
            }
            None => {
                data.remove("rating");
            }
        }
        let rating = rating.map_or("None".to_string(), |x| x.to_string());
        Some(format!("Set rating of release {logtext} to {rating}"))
    })
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Trash the cover arts in the release's source directory. Returns whether there were any.
fn trash_cover_arts(c: &Config, release: &Release, logtext: &str) -> Result<bool> {
    let valid_cover_arts = c.valid_cover_arts();
    let mut found = false;
    for entry in fs::read_dir(&release.source_path)? {
        let f = entry?.path();
        if valid_cover_arts.contains(&file_name(&f).to_lowercase()) {
            debug!("Deleting existing cover art {} in {logtext}", file_name(&f));
            send2trash(&f)?;
            found = true;
        }
    }
    Ok(found)
}

/// This function removes all potential cover arts in the release source directory and copies the
/// file located at the passed in path to `cover.{ext}` in the release source directory.
pub fn set_release_cover_art(c: &Config, release_id: &str, new_cover_art_path: &Path) -> Result<()> {
    let name = file_name(new_cover_art_path);
    let ext = new_cover_art_path
        .extension()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !c.valid_art_exts.contains(&ext.to_lowercase()) {
        return Err(ReleasesError::InvalidCoverArtFile(format!(
            "File {name}'s extension is not supported for cover images: \
             To change this, please read the configuration documentation"
        )));
    }

    let release = require_release(c, release_id)?;
    let logtext = release_logtext(&release);
    trash_cover_arts(c, &release, &logtext)?;
    copyfile(new_cover_art_path, &release.source_path.join(format!("cover.{ext}")))?;
    info!("Set the cover of release {logtext} to {name}");
    update_cache_for_releases(c, Some(&[release.source_path]), false, false)?;
    Ok(())
}

/// This function deletes all potential cover arts in the release source directory.
pub fn delete_release_cover_art(c: &Config, release_id: &str) -> Result<()> {
    let release = require_release(c, release_id)?;
    let logtext = release_logtext(&release);
    if trash_cover_arts(c, &release, &logtext)? {
        info!("Deleted cover arts of release {logtext}");
    } else {
        info!("No-Op: No cover arts found for release {logtext}");
    }
    update_cache_for_releases(c, Some(&[release.source_path]), false, false)?;
    Ok(())
}

/// Return a filename that the cache recognizes as a cover art for the given image, if one exists.
fn cover_art_filename(c: &Config, data: &[u8]) -> Option<String> {
    let exts: &[&str] = if data.starts_with(b"\xff\xd8\xff") {
        &["jpg", "jpeg"]
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        &["png"]
    } else {
        return None;
    };
    let ext = exts.iter().find(|e| c.valid_art_exts.iter().any(|x| x == *e))?;
    let stem = if c.cover_art_stems.iter().any(|x| x == "cover") {
        "cover"
    } else {
        c.cover_art_stems.first()?
    };
    Some(format!("{stem}.{ext}"))
}

/// List the files in a directory and in its subdirectories.
fn list_files_recursively(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            list_files_recursively(&path, files)?;
        } else if path.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

/// Move the cover art embedded in a release's tracks into an external cover art file, and remove
/// all embedded images from the tracks. The caller holds the release lock and updates the cache
/// afterwards.
///
/// The release keeps a single cover art: the largest image by file size out of its external cover
/// arts and the embedded covers that can be written as a valid cover art file. If an embedded cover
/// wins, it is written to `cover.{ext}` and the external cover arts are trashed. An external cover
/// art wins a tie.
fn extract_release_cover_art(c: &Config, release: &Release, tracks: &[Track], logtext: &str) -> Result<()> {
    let mut paths: Vec<&PathBuf> = tracks.iter().map(|t| &t.source_path).collect();
    paths.sort();
    let mut embedded: Vec<(&PathBuf, Vec<Vec<u8>>)> = vec![];
    for path in paths {
        let arts = read_embedded_arts(path)?;
        if !arts.is_empty() {
            embedded.push((path, arts));
        }
    }
    if embedded.is_empty() {
        debug!("No-Op: No embedded cover arts found in release {logtext}");
        return Ok(());
    }

    // The cache looks for cover arts in the release's subdirectories too.
    let valid_cover_arts = c.valid_cover_arts();
    let mut externals = vec![];
    list_files_recursively(&release.source_path, &mut externals)?;
    externals.retain(|f| valid_cover_arts.contains(&file_name(f).to_lowercase()));
    let mut largest_external: Option<u64> = None;
    for f in &externals {
        largest_external = largest_external.max(Some(fs::metadata(f)?.len()));
    }
    // Only the first image, the track's cover, is considered for extraction. On a tie, the first
    // track by path wins.
    let mut cover: Option<(&Vec<u8>, String)> = None;
    for (_, arts) in &embedded {
        if let Some(name) = cover_art_filename(c, &arts[0])
            && cover.as_ref().is_none_or(|(best, _)| arts[0].len() > best.len())
        {
            cover = Some((&arts[0], name));
        }
    }
    if externals.is_empty() && cover.is_none() {
        // Removing the embedded images would leave the release without any cover art.
        warn!(
            "Skipped extracting the embedded cover arts of release {logtext}: none of them \
             can be written as a cover art file with the configured cover_art_stems and valid_art_exts"
        );
        return Ok(());
    }

    if let Some((cover, cover_name)) = cover
        && largest_external.is_none_or(|largest| cover.len() as u64 > largest)
    {
        let cover_path = release.source_path.join(&cover_name);
        // A dangling symlink is not a cover art to the scan above, and writing through it would
        // create a file outside the release.
        if !externals.contains(&cover_path) && fs::symlink_metadata(&cover_path).is_ok() {
            warn!(
                "Skipped extracting the embedded cover arts of release {logtext}: \
                 {cover_name} already exists and is not a readable cover art file"
            );
            return Ok(());
        }
        for f in &externals {
            info!("Trashing the smaller cover art {} of release {logtext}", file_name(f));
            send2trash(f)?;
        }
        // Exclusive creation never follows a symlink.
        fs::File::create_new(&cover_path)?.write_all(cover)?;
        info!("Extracted the embedded cover art of release {logtext} to {cover_name}");
    }

    for (path, arts) in &embedded {
        remove_embedded_arts(path, arts)?;
        info!(
            "Removed the embedded cover art from {} in release {logtext}",
            file_name(path)
        );
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataArtist {
    pub name: String,
    pub role: String,
}

impl MetadataArtist {
    pub fn from_mapping(mapping: &ArtistMapping) -> Vec<MetadataArtist> {
        mapping
            .items()
            .into_iter()
            .flat_map(|(role, artists)| {
                artists.iter().filter(|a| !a.alias).map(move |a| MetadataArtist {
                    name: a.name.clone(),
                    role: role.to_string(),
                })
            })
            .collect()
    }

    pub fn to_mapping(artists: &[MetadataArtist]) -> Result<ArtistMapping> {
        let mut m = ArtistMapping::default();
        for a in artists {
            let role = match a.role.to_lowercase().as_str() {
                "main" => &mut m.main,
                "guest" => &mut m.guest,
                "remixer" => &mut m.remixer,
                "producer" => &mut m.producer,
                "composer" => &mut m.composer,
                "conductor" => &mut m.conductor,
                "djmixer" => &mut m.djmixer,
                _ => {
                    return Err(ReleasesError::UnknownArtistRole(format!(
                        "Failed to write tags: Unknown role for artist {}: {}",
                        a.name, a.role
                    )));
                }
            };
            role.push(Artist::new(a.name.clone()));
        }
        Ok(m)
    }

    fn to_toml(&self) -> Value {
        let mut t = Table::new();
        t.insert("name".to_string(), Value::String(self.name.clone()));
        t.insert("role".to_string(), Value::String(self.role.clone()));
        Value::Table(t)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataTrack {
    pub discnumber: String,
    pub tracknumber: String,
    pub title: String,
    pub artists: Vec<MetadataArtist>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataRelease {
    pub title: String,
    pub new: bool,
    pub favorite: bool,
    pub rating: Option<i64>,
    pub releasetype: String,
    pub releasedate: Option<MusicDate>,
    pub originaldate: Option<MusicDate>,
    pub compositiondate: Option<MusicDateOrRange>,
    pub recordingdate: Option<MusicDateOrRange>,
    pub artists: Vec<MetadataArtist>,
    pub edition: Option<String>,
    pub catalognumber: Option<String>,
    pub media: Option<String>,
    pub labels: Vec<String>,
    pub genres: Vec<String>,
    pub secondary_genres: Vec<String>,
    pub descriptors: Vec<String>,
    /// The tracks by their ID.
    pub tracks: IndexMap<String, MetadataTrack>,
}

/// A key of the edited metadata that is missing or that has a value of the wrong type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidMetadataError(pub String);

impl fmt::Display for InvalidMetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

type MetadataResult<T> = std::result::Result<T, InvalidMetadataError>;

fn toml_get<'a>(d: &'a Table, key: &str) -> MetadataResult<&'a Value> {
    d.get(key).ok_or_else(|| InvalidMetadataError(format!("'{key}'")))
}

fn toml_str(d: &Table, key: &str) -> MetadataResult<String> {
    match toml_get(d, key)? {
        Value::String(x) => Ok(x.clone()),
        _ => Err(InvalidMetadataError(format!("`{key}` must be a string"))),
    }
}

/// A date, which may be written as a string or as an unquoted year.
fn toml_date(d: &Table, key: &str) -> MetadataResult<String> {
    match toml_get(d, key)? {
        Value::String(x) => Ok(x.clone()),
        Value::Integer(x) => Ok(x.to_string()),
        _ => Err(InvalidMetadataError(format!("`{key}` must be a date"))),
    }
}

fn toml_bool(d: &Table, key: &str) -> MetadataResult<bool> {
    match toml_get(d, key)? {
        Value::Boolean(x) => Ok(*x),
        _ => Err(InvalidMetadataError(format!("`{key}` must be a boolean"))),
    }
}

fn toml_strings(d: &Table, key: &str) -> MetadataResult<Vec<String>> {
    let invalid = || InvalidMetadataError(format!("`{key}` must be a list of strings"));
    let Value::Array(xs) = toml_get(d, key)? else {
        return Err(invalid());
    };
    xs.iter()
        .map(|x| x.as_str().map(str::to_string).ok_or_else(invalid))
        .collect()
}

fn toml_artists(d: &Table) -> MetadataResult<Vec<MetadataArtist>> {
    let invalid = || InvalidMetadataError("`artists` must be a list of tables".to_string());
    let Value::Array(xs) = toml_get(d, "artists")? else {
        return Err(invalid());
    };
    xs.iter()
        .map(|x| {
            let a = x.as_table().ok_or_else(invalid)?;
            Ok(MetadataArtist {
                name: toml_str(a, "name")?,
                role: toml_str(a, "role")?,
            })
        })
        .collect()
}

impl MetadataRelease {
    /// Build the editable metadata from the audio tags on disk. Release-level tags are read from
    /// the first audio file in source path order, which is the file that the cache update reads
    /// them from. `tracks` is ordered by disc and track number, so its first element may be a
    /// different file. `new`, `favorite`, and `rating` live in the datafile rather than in the
    /// tags, so they are taken from `release`.
    pub fn from_audiotags(release: &Release, tracks: &[Track], audiotags: &[AudioTags]) -> MetadataRelease {
        let first_tags = tracks
            .iter()
            .zip(audiotags)
            .min_by(|a, b| a.0.source_path.cmp(&b.0.source_path))
            .map(|(_, tags)| tags)
            .expect("a release has at least one track");
        MetadataRelease {
            title: first_tags.releasetitle.clone().unwrap_or_default(),
            new: release.new,
            favorite: release.favorite,
            rating: release.rating,
            releasetype: first_tags.releasetype.clone(),
            releasedate: first_tags.releasedate,
            originaldate: first_tags.originaldate,
            compositiondate: first_tags.compositiondate,
            recordingdate: first_tags.recordingdate,
            edition: first_tags.edition.clone(),
            catalognumber: first_tags.catalognumber.clone(),
            media: first_tags.media.clone(),
            labels: first_tags.label.clone(),
            genres: first_tags.genre.clone(),
            secondary_genres: first_tags.secondarygenre.clone(),
            descriptors: first_tags.descriptor.clone(),
            artists: MetadataArtist::from_mapping(&first_tags.releaseartists),
            tracks: tracks
                .iter()
                .zip(audiotags)
                .map(|(t, tags)| {
                    let or_one = |x: &Option<String>| x.clone().filter(|x| !x.is_empty()).unwrap_or("1".to_string());
                    (
                        t.id.clone(),
                        MetadataTrack {
                            discnumber: or_one(&tags.discnumber),
                            tracknumber: or_one(&tags.tracknumber),
                            title: tags.tracktitle.clone().unwrap_or_default(),
                            artists: MetadataArtist::from_mapping(&tags.trackartists),
                        },
                    )
                })
                .collect(),
        }
    }

    pub fn serialize(&self) -> String {
        let string = |x: &str| Value::String(x.to_string());
        let strings = |xs: &[String]| Value::Array(xs.iter().map(|x| string(x)).collect());
        let artists = |xs: &[MetadataArtist]| Value::Array(xs.iter().map(MetadataArtist::to_toml).collect());
        // TOML does not have a Null Type.
        let optional = |x: Option<String>| Value::String(x.unwrap_or_default());

        let mut data = Table::new();
        data.insert("title".to_string(), string(&self.title));
        data.insert("new".to_string(), Value::Boolean(self.new));
        data.insert("favorite".to_string(), Value::Boolean(self.favorite));
        data.insert("rating".to_string(), Value::Integer(self.rating.unwrap_or(-1)));
        data.insert("releasetype".to_string(), string(&self.releasetype));
        data.insert(
            "releasedate".to_string(),
            optional(self.releasedate.map(|x| x.to_string())),
        );
        data.insert(
            "originaldate".to_string(),
            optional(self.originaldate.map(|x| x.to_string())),
        );
        data.insert(
            "compositiondate".to_string(),
            optional(self.compositiondate.map(|x| x.to_string())),
        );
        data.insert(
            "recordingdate".to_string(),
            optional(self.recordingdate.map(|x| x.to_string())),
        );
        data.insert("artists".to_string(), artists(&self.artists));
        data.insert("edition".to_string(), optional(self.edition.clone()));
        data.insert("catalognumber".to_string(), optional(self.catalognumber.clone()));
        data.insert("media".to_string(), optional(self.media.clone()));
        data.insert("labels".to_string(), strings(&self.labels));
        data.insert("genres".to_string(), strings(&self.genres));
        data.insert("secondary_genres".to_string(), strings(&self.secondary_genres));
        data.insert("descriptors".to_string(), strings(&self.descriptors));
        let mut tracks = Table::new();
        for (track_id, t) in &self.tracks {
            let mut track = Table::new();
            track.insert("discnumber".to_string(), string(&t.discnumber));
            track.insert("tracknumber".to_string(), string(&t.tracknumber));
            track.insert("title".to_string(), string(&t.title));
            track.insert("artists".to_string(), artists(&t.artists));
            tracks.insert(track_id.clone(), Value::Table(track));
        }
        data.insert("tracks".to_string(), Value::Table(tracks));
        toml_dumps(&data)
    }

    pub fn from_toml(toml: &str, current_media: Option<&str>) -> MetadataResult<MetadataRelease> {
        let d: Table = toml
            .parse()
            .map_err(|e: toml::de::Error| InvalidMetadataError(e.to_string()))?;
        let non_empty = |x: String| Some(x).filter(|x| !x.is_empty());
        let rating = match d.get("rating") {
            None | Some(Value::Integer(-1)) => None,
            Some(Value::Integer(x)) => Some(*x),
            Some(_) => return Err(InvalidMetadataError("`rating` must be an integer".to_string())),
        };
        let Value::Table(rawtracks) = toml_get(&d, "tracks")? else {
            return Err(InvalidMetadataError("`tracks` must be a table".to_string()));
        };
        let mut tracks = IndexMap::new();
        for (track_id, t) in rawtracks {
            let t = t
                .as_table()
                .ok_or_else(|| InvalidMetadataError("`tracks` must be a table of tables".to_string()))?;
            tracks.insert(
                track_id.clone(),
                MetadataTrack {
                    tracknumber: toml_str(t, "tracknumber")?,
                    discnumber: toml_str(t, "discnumber")?,
                    title: toml_str(t, "title")?,
                    artists: toml_artists(t)?,
                },
            );
        }
        Ok(MetadataRelease {
            title: toml_str(&d, "title")?,
            new: toml_bool(&d, "new")?,
            favorite: toml_bool(&d, "favorite")?,
            rating,
            releasetype: toml_str(&d, "releasetype")?,
            originaldate: MusicDate::parse(&toml_date(&d, "originaldate")?),
            releasedate: MusicDate::parse(&toml_date(&d, "releasedate")?),
            compositiondate: MusicDateRange::parse(&toml_date(&d, "compositiondate")?),
            recordingdate: MusicDateRange::parse(&toml_date(&d, "recordingdate")?),
            genres: toml_strings(&d, "genres")?,
            secondary_genres: toml_strings(&d, "secondary_genres")?,
            descriptors: toml_strings(&d, "descriptors")?,
            labels: toml_strings(&d, "labels")?,
            catalognumber: non_empty(toml_str(&d, "catalognumber")?),
            // Resume files written before the media field existed do not have this key. A missing
            // key leaves the release's media as it is; only an explicit empty string clears it.
            media: if d.contains_key("media") {
                non_empty(toml_str(&d, "media")?)
            } else {
                current_media.map(str::to_string)
            },
            edition: non_empty(toml_str(&d, "edition")?),
            artists: toml_artists(&d)?,
            tracks,
        })
    }
}

static FAILED_RELEASE_EDIT_FILENAME_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^failed-release-edit\.([^.]+)\.toml").unwrap());

/// Read the tags of the tracks from their audio files.
fn read_audiotags(tracks: &[Track]) -> Result<Vec<AudioTags>> {
    tracks
        .iter()
        .map(|t| AudioTags::from_file(&t.source_path).map_err(ReleasesError::from))
        .collect()
}

/// Serialize a release's metadata into a TOML string suitable for editing. The frontend is
/// responsible for presenting the TOML to the user (e.g. in $EDITOR) and passing the edited TOML
/// to `upsert_release_metadata`.
///
/// If a resume file is provided, the starting TOML is read from it instead of from the audio tags.
pub fn serialize_release_metadata(c: &Config, release_id: &str, resume_file: Option<&Path>) -> Result<String> {
    let release = require_release(c, release_id)?;

    if let Some(resume_file) = resume_file {
        let name = file_name(resume_file);
        let Some(m) = FAILED_RELEASE_EDIT_FILENAME_REGEX.captures(&name) else {
            return Err(ReleasesError::InvalidReleaseEditResumeFile(format!(
                "{name} is not a valid release edit resume file"
            )));
        };
        if &m[1] != release_id {
            return Err(ReleasesError::InvalidReleaseEditResumeFile(format!(
                "{name} is not associated with this release"
            )));
        }
        return Ok(fs::read_to_string(resume_file)?);
    }

    // Refresh the cache so that the source paths are current. The update is forced so that the
    // cache rereads the release tags from the same file that we read them from below. An unforced
    // update takes them from the first file whose mtime changed.
    update_cache_for_releases(c, Some(&[release.source_path]), true, false)?;
    // Reload release in case any source paths changed.
    let release = Arc::new(require_release(c, release_id)?);
    let tracks = get_tracks_of_release(c, &release)?;
    let audiotags = read_audiotags(&tracks)?;
    Ok(MetadataRelease::from_audiotags(&release, &tracks, &audiotags).serialize())
}

/// Apply an edited metadata TOML string (see `serialize_release_metadata`) to a release. On
/// failure, the submitted TOML is written to a resume file in the cache directory so that the edit
/// can be reattempted.
///
/// If a resume file is provided, it is deleted once the edit is successfully applied.
///
/// `original_toml` is the TOML that the edit started from. If provided, the edit fails when the
/// release no longer serializes to it, instead of undoing the changes that were made to the release
/// while it was being edited.
pub fn upsert_release_metadata(
    c: &Config,
    release_id: &str,
    toml: &str,
    resume_file: Option<&Path>,
    original_toml: Option<&str>,
) -> Result<()> {
    let release = require_release(c, release_id)?;

    // The TOML may have been serialized long ago (a resume file, or a non-interactive apply), so
    // refresh the cache to pick up any track paths that changed since.
    update_cache_for_releases(c, Some(std::slice::from_ref(&release.source_path)), false, false)?;
    let release = Arc::new(require_release(c, release_id)?);

    let _lock = write_lock(c)?;
    let tracks = get_tracks_of_release(c, &release)?;
    if let Err(e) = apply_release_metadata(c, &release, &tracks, toml, original_toml) {
        let new_resume_path = c.cache_dir.join(format!("failed-release-edit.{release_id}.toml"));
        fs::write(&new_resume_path, toml)?;
        let new_resume_path = fs::canonicalize(&new_resume_path).unwrap_or(new_resume_path);
        return Err(ReleasesError::ReleaseEditFailed(format!(
            "Failed to apply release edit: {e}

--------

The submitted metadata TOML file has been written to {}.

You can reattempt the release edit and fix the metadata file with the command:

    $ music releases edit --resume {} {}
        ",
            new_resume_path.display(),
            shell_quote(&new_resume_path.to_string_lossy()),
            shell_quote(release_id),
        )));
    }

    if let Some(resume_file) = resume_file {
        fs::remove_file(resume_file)?;
    }

    update_cache_for_releases(c, Some(std::slice::from_ref(&release.source_path)), true, false)?;
    Ok(())
}

fn apply_release_metadata(
    c: &Config,
    release: &Release,
    tracks: &[Track],
    toml: &str,
    original_toml: Option<&str>,
) -> Result<()> {
    if let Some(original_toml) = original_toml {
        let audiotags = read_audiotags(tracks)?;
        if MetadataRelease::from_audiotags(release, tracks, &audiotags).serialize() != original_toml {
            return Err(ReleasesError::ReleaseEditFailed(
                "The release was modified while it was being edited.".to_string(),
            ));
        }
    }
    let release_meta = MetadataRelease::from_toml(toml, release.media.as_deref())
        .map_err(|_| ReleasesError::ReleaseEditFailed("Failed to decode TOML file.".to_string()))?;
    // Check every track up front so that a mismatched edit fails before any tag is written.
    let missing: Vec<&str> = tracks
        .iter()
        .filter(|t| !release_meta.tracks.contains_key(&t.id))
        .map(|t| t.id.as_str())
        .collect();
    if !missing.is_empty() {
        return Err(ReleasesError::ReleaseEditFailed(format!(
            "Edit is missing tracks of this release: {}",
            missing.join(", ")
        )));
    }
    for t in tracks {
        let track_meta = &release_meta.tracks[&t.id];
        let mut tags = AudioTags::from_file(&t.source_path)?;

        let mut dirty = false;
        let mut modified = |tag: &str| {
            dirty = true;
            debug!("Modified tag detected for {}: {tag}", t.source_path.display());
        };

        // Track tags.
        if tags.tracknumber.as_ref() != Some(&track_meta.tracknumber) {
            tags.tracknumber = Some(track_meta.tracknumber.clone());
            modified("tracknumber");
        }
        if tags.discnumber.as_ref() != Some(&track_meta.discnumber) {
            tags.discnumber = Some(track_meta.discnumber.clone());
            modified("discnumber");
        }
        if tags.tracktitle.as_ref() != Some(&track_meta.title) {
            tags.tracktitle = Some(track_meta.title.clone());
            modified("title");
        }
        let tart = MetadataArtist::to_mapping(&track_meta.artists)?;
        if tags.trackartists != tart {
            tags.trackartists = tart;
            modified("artists");
        }

        // Album tags.
        if tags.releasetitle.as_ref() != Some(&release_meta.title) {
            tags.releasetitle = Some(release_meta.title.clone());
            modified("release");
        }
        if tags.releasetype != release_meta.releasetype {
            tags.releasetype = release_meta.releasetype.to_lowercase();
            modified("releasetype");
        }
        if tags.releasedate != release_meta.releasedate {
            tags.releasedate = release_meta.releasedate;
            modified("releasedate");
        }
        if tags.originaldate != release_meta.originaldate {
            tags.originaldate = release_meta.originaldate;
            modified("originaldate");
        }
        if tags.compositiondate != release_meta.compositiondate {
            tags.compositiondate = release_meta.compositiondate;
            modified("compositiondate");
        }
        if tags.recordingdate != release_meta.recordingdate {
            tags.recordingdate = release_meta.recordingdate;
            modified("recordingdate");
        }
        if tags.edition != release_meta.edition {
            tags.edition = release_meta.edition.clone();
            modified("edition");
        }
        if tags.catalognumber != release_meta.catalognumber {
            tags.catalognumber = release_meta.catalognumber.clone();
            modified("catalognumber");
        }
        if tags.media != release_meta.media {
            tags.media = release_meta.media.clone();
            modified("media");
        }
        if tags.genre != release_meta.genres {
            tags.genre = release_meta.genres.clone();
            modified("genre");
        }
        if tags.secondarygenre != release_meta.secondary_genres {
            tags.secondarygenre = release_meta.secondary_genres.clone();
            modified("secondarygenre");
        }
        if tags.descriptor != release_meta.descriptors {
            tags.descriptor = release_meta.descriptors.clone();
            modified("descriptor");
        }
        if tags.label != release_meta.labels {
            tags.label = release_meta.labels.clone();
            modified("label");
        }
        let aart = MetadataArtist::to_mapping(&release_meta.artists)?;
        if tags.releaseartists != aart {
            tags.releaseartists = aart;
            modified("release_artists");
        }

        if dirty {
            info!(
                "Flushing changed tags to {}",
                t.source_path
                    .strip_prefix(&c.music_source_dir)
                    .unwrap_or(&t.source_path)
                    .display()
            );
            tags.flush(c.write_parent_genres, true)?;
        }
    }

    if release_meta.new != release.new {
        set_release_new(c, &release.id, release_meta.new)?;
    }
    if release_meta.favorite != release.favorite {
        set_release_favorite(c, &release.id, release_meta.favorite)?;
    }
    if release_meta.rating != release.rating {
        set_release_rating(c, &release.id, release_meta.rating)?;
    }
    Ok(())
}

pub fn find_releases_matching_rule(
    c: &Config,
    matcher: &MatcherExpression,
    include_loose_tracks: bool,
) -> std::result::Result<Vec<Release>, RulesError> {
    let MatcherExpression::Matcher(matcher) = matcher else {
        let matching_ids: Vec<String> = find_release_ids_matching_expression(c, matcher, include_loose_tracks)?
            .into_iter()
            .collect();
        return Ok(list_releases(c, Some(&matching_ids), include_loose_tracks)?);
    };

    // Implement optimizations for common lookups. Only applies to strict lookups. The cache filters
    // are case sensitive, and ignore an empty needle (`^$`).
    // TODO: Morning
    if is_exact_pattern(&matcher.pattern, false) {
        let needle = Some(matcher.pattern.needle.as_str());
        let tags = matcher.tags.as_slice();
        let mut filter = ReleaseFilter {
            include_loose_tracks,
            ..Default::default()
        };
        let optimized = if tags == tags_of_alias("artist") {
            filter.all_artist = needle;
            true
        } else if tags == tags_of_alias("releaseartist") {
            filter.release_artist = needle;
            true
        } else if tags == [Tag::Genre] {
            filter.genre = needle;
            true
        } else if tags == [Tag::Label] {
            filter.label = needle;
            true
        } else if tags == [Tag::Descriptor] {
            filter.descriptor = needle;
            true
        } else if tags == [Tag::ReleaseType] {
            filter.release_type = needle;
            true
        } else {
            false
        };
        if optimized {
            return Ok(filter_releases(c, &filter)?);
        }
    }

    let exact_matchers = expand_case_insensitive_matcher(c, matcher)?;
    if !exact_matchers.is_empty() {
        let mut found = vec![];
        for m in exact_matchers {
            let releases = find_releases_matching_rule(c, &MatcherExpression::Matcher(m), include_loose_tracks)?;
            found.extend(releases.into_iter().map(|r| r.id));
        }
        return Ok(list_releases(c, Some(&uniq(found)), include_loose_tracks)?);
    }

    let expression = MatcherExpression::Matcher(matcher.clone());
    let release_ids: Vec<String> = fast_search_for_matching_releases(c, &expression, include_loose_tracks)?
        .into_iter()
        .map(|x| x.id)
        .collect();
    let releases = list_releases(c, Some(&release_ids), include_loose_tracks)?;
    filter_release_false_positives_using_read_cache(c, &expression, releases, include_loose_tracks)
}

/// Find the releases that match a boolean expression of matchers by combining the releases that
/// each matcher finds. That way, a matcher finds the same releases inside of an expression as it
/// does on its own, including the releases that it only finds through aliases and child genres.
fn find_release_ids_matching_expression(
    c: &Config,
    matcher: &MatcherExpression,
    include_loose_tracks: bool,
) -> std::result::Result<HashSet<String>, RulesError> {
    let operands = match matcher {
        MatcherExpression::Matcher(_) => {
            return Ok(find_releases_matching_rule(c, matcher, include_loose_tracks)?
                .into_iter()
                .map(|r| r.id)
                .collect());
        }
        MatcherExpression::Not(operand) => {
            let found = find_release_ids_matching_expression(c, operand, include_loose_tracks)?;
            return Ok(list_releases(c, None, include_loose_tracks)?
                .into_iter()
                .map(|r| r.id)
                .filter(|id| !found.contains(id))
                .collect());
        }
        MatcherExpression::And(operands) | MatcherExpression::Or(operands) => operands,
    };
    let mut found: Option<HashSet<String>> = None;
    for operand in operands {
        let ids = find_release_ids_matching_expression(c, operand, include_loose_tracks)?;
        found = Some(match found {
            None => ids,
            Some(found) if matches!(matcher, MatcherExpression::And(_)) => {
                found.into_iter().filter(|id| ids.contains(id)).collect()
            }
            Some(mut found) => {
                found.extend(ids);
                found
            }
        });
    }
    Ok(found.unwrap_or_default())
}

/// Find the releases that have at least one track that matches. Unlike find_releases_matching_rule,
/// this supports matchers on track tags.
pub fn find_releases_with_matching_track(
    c: &Config,
    matcher: &MatcherExpression,
) -> std::result::Result<Vec<Release>, RulesError> {
    if matcher
        .list_matchers(true)
        .iter()
        .all(|m| m.tags.iter().all(|t| t.is_release_tag()))
    {
        return find_releases_matching_rule(c, matcher, true);
    }
    let mut releases: IndexMap<String, Release> = IndexMap::new();
    for t in find_tracks_matching_rule(c, matcher, None)? {
        releases.insert(t.release.id.clone(), (*t.release).clone());
    }
    Ok(releases.into_values().collect())
}

/// Remove the loose tracks from the releases of a view, except for the ones that the matcher of the
/// view selects explicitly: by their type or by a collage that they were added to.
pub(crate) fn without_loose_tracks(
    c: &Config,
    matcher: Option<&MatcherExpression>,
    releases: Vec<Release>,
) -> std::result::Result<Vec<Release>, RulesError> {
    let mut in_collage: HashSet<String> = HashSet::new();
    // A negated matcher does not select anything explicitly.
    for matcher in matcher.map(|m| m.list_matchers(false)).unwrap_or_default() {
        if matcher.tags.contains(&Tag::ReleaseType) && matches_pattern(&matcher.pattern, "loosetrack") {
            return Ok(releases);
        }
        if matcher.tags.contains(&Tag::Collage) {
            let collage = MatcherExpression::Matcher(Matcher::new([Tag::Collage], matcher.pattern.clone()));
            in_collage.extend(
                find_releases_matching_rule(c, &collage, true)?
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

/// The entities that `list_tag_entities_of_releases` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagEntity {
    Artist,
    Genre,
    Descriptor,
    Label,
}

/// List the artists, genres, descriptors, or labels that at least one of the releases belongs to.
///
/// This is the inverse of finding the releases of an entity with a strict matcher in
/// find_releases_matching_rule: a release also belongs to the main artists and labels that its
/// artists and labels are aliases of, and to the parent genres of its genres.
pub fn list_tag_entities_of_releases(c: &Config, entity: TagEntity, releases: &[Release]) -> HashSet<String> {
    let mut rval: HashSet<String> = HashSet::new();
    for r in releases {
        match entity {
            // This already includes the main artists.
            TagEntity::Artist => rval.extend(r.releaseartists.all().into_iter().map(|a| a.name)),
            TagEntity::Genre => rval.extend(
                [
                    &r.genres,
                    &r.parent_genres,
                    &r.secondary_genres,
                    &r.parent_secondary_genres,
                ]
                .into_iter()
                .flatten()
                .cloned(),
            ),
            TagEntity::Descriptor => rval.extend(r.descriptors.iter().cloned()),
            TagEntity::Label => {
                let mut unvisited: Vec<String> = r.labels.iter().filter(|la| !rval.contains(*la)).cloned().collect();
                while let Some(cur) = unvisited.pop() {
                    if rval.contains(&cur) {
                        continue;
                    }
                    if let Some(parents) = c.label_aliases_parents_map.get(&cur) {
                        unvisited.extend(parents.iter().cloned());
                    }
                    rval.insert(cur);
                }
            }
        }
    }
    rval
}

/// Run rule engine actions on a release.
pub fn run_actions_on_release(
    c: &Config,
    release_id: &str,
    actions: &[Action],
    options: &mut ExecuteOptions<'_>,
) -> Result<()> {
    let release = Arc::new(require_release(c, release_id)?);
    let tracks = get_tracks_of_release(c, &release)?;
    let audiotags = read_audiotags(&tracks)?;
    Ok(execute_metadata_actions(c, actions, audiotags, options)?)
}

/// Rewrite the tags of the tracks in the given releases in Music's canonical tag format, move the
/// cover arts embedded in the tracks into external cover art files, and rename the release
/// directories and track files in the source directory to match the source path templates.
///
/// The cache update never rewrites existing tags or moves files; this function is the only place
/// where those filesystem edits happen in bulk.
///
/// This runs over the whole library, so it avoids opening files. We update the cache first, which
/// only reads the files that changed, and then let the cache tell us which tracks have tags to
/// rewrite or cover arts to extract and which releases have paths to rename. Everything else is
/// skipped without touching the disk.
///
/// Leave `release_ids` as None to reflush all releases. Leave `rename` and `extract_covers` as None
/// to follow the `rename_source_files` and `extract_embedded_cover_arts` configuration options.
pub fn reflush_releases(
    c: &Config,
    release_ids: Option<&[String]>,
    rename: Option<bool>,
    extract_covers: Option<bool>,
) -> Result<()> {
    let rename = rename.unwrap_or(c.rename_source_files);
    let extract_covers = extract_covers.unwrap_or(c.extract_embedded_cover_arts);
    // The reflush is one workload, however many releases it rewrites.
    let _lock = write_lock(c)?;
    init_thread_pool(c);
    match release_ids {
        None => {
            update_cache_for_releases(c, None, false, false)?;
            update_cache_evict_nonexistent_releases(c)?;
        }
        Some(release_ids) => {
            let releases = list_releases(c, Some(release_ids), true)?;
            let found: HashSet<&str> = releases.iter().map(|r| r.id.as_str()).collect();
            let mut missing: Vec<&str> = uniq(release_ids.iter().map(String::as_str))
                .into_iter()
                .filter(|id| !found.contains(id))
                .collect();
            if !missing.is_empty() {
                missing.sort_unstable();
                return Err(ReleasesError::ReleaseDoesNotExist(format!(
                    "Release {} does not exist",
                    missing.join(", ")
                )));
            }
            let dirs: Vec<PathBuf> = releases.into_iter().map(|r| r.source_path).collect();
            // An empty list of directories would update every release.
            if !dirs.is_empty() {
                update_cache_for_releases(c, Some(&dirs), false, false)?;
            }
        }
    }
    let list = |release_ids: Option<&[String]>| -> Result<Vec<Arc<Release>>> {
        Ok(list_releases(c, release_ids, true)?.into_iter().map(Arc::new).collect())
    };
    let mut releases = list(release_ids)?;

    let (needing_tag_flush, with_embedded_art) = list_reflushable_track_ids(c)?;
    let mut reflushed_dirs: Vec<PathBuf> = vec![];
    let mut written: Vec<WrittenTrack> = vec![];
    for (release, tracks) in get_tracks_of_releases(c, &releases)? {
        let extract = extract_covers && tracks.iter().any(|t| with_embedded_art.contains(&t.id));
        if !extract && !tracks.iter().any(|t| needing_tag_flush.contains(&t.id)) {
            continue;
        }
        let logtext = release_logtext(&release);
        // The flush itself reads the file and leaves it alone if it no longer needs a flush. Each
        // track is its own file, so we write them in parallel.
        let flushed: Vec<WrittenTrack> = tracks
            .par_iter()
            .filter(|track| needing_tag_flush.contains(&track.id))
            .map(|track| Ok(AudioTags::from_file(&track.source_path)?.flush(c.write_parent_genres, true)?))
            .collect::<Result<_>>()?;
        written.extend(flushed);
        if extract {
            let with_art: Vec<Track> = tracks
                .into_iter()
                .filter(|t| with_embedded_art.contains(&t.id))
                .collect();
            extract_release_cover_art(c, &release, &with_art, &logtext)?;
        }
        reflushed_dirs.push(release.source_path.clone());
        info!("Reflushed release {logtext}");
    }
    info!(
        "Reflushed {} of {} releases: the others had nothing to reflush",
        reflushed_dirs.len(),
        releases.len()
    );
    if !reflushed_dirs.is_empty() {
        // The cache takes the tags that we wrote, instead of reading the files again.
        update_releases_of_written_tracks(c, &reflushed_dirs, written)?;
        // Fetch the releases again: rewriting the tags may have normalized the values that the path
        // templates are evaluated with.
        let ids: Vec<String> = releases.iter().map(|r| r.id.clone()).collect();
        releases = list(Some(&ids))?;
    }
    if !rename {
        return Ok(());
    }

    let mut renamed_dirs: Vec<PathBuf> = vec![];
    for (release, mut tracks) in get_tracks_of_releases(c, &releases)? {
        // Check from the cached paths alone, without touching the disk, if there is nothing to rename.
        let mut release = (*release).clone();
        strip_artist_aliases(&mut release, &mut tracks);
        let mut unchanged = wanted_release_dirname(c, &release)? == file_name(&release.source_path);
        for t in &tracks {
            unchanged =
                unchanged && wanted_track_filename(c, t)? == relative_path(&t.source_path, &release.source_path);
        }
        if unchanged {
            continue;
        }
        let mut tracks = get_tracks_of_release(c, &Arc::new(release.clone()))?;
        strip_artist_aliases(&mut release, &mut tracks);
        if rename_release_source_files(c, &mut release, &mut tracks)? {
            renamed_dirs.push(release.source_path.clone());
        }
    }
    if !renamed_dirs.is_empty() {
        update_cache_for_releases(c, Some(&renamed_dirs), false, false)?;
    }
    Ok(())
}

/// The path of a file as text, without the directory that it is in.
fn relative_path(path: &Path, dir: &Path) -> String {
    path.strip_prefix(dir).unwrap_or(path).to_string_lossy().into_owned()
}

/// Remove the artist aliases in place: the source path templates are evaluated without them.
fn strip_artist_aliases(release: &mut Release, tracks: &mut [Track]) {
    fn strip(mapping: &mut ArtistMapping) {
        for artists in [
            &mut mapping.main,
            &mut mapping.guest,
            &mut mapping.remixer,
            &mut mapping.producer,
            &mut mapping.composer,
            &mut mapping.conductor,
            &mut mapping.djmixer,
        ] {
            artists.retain(|a| !a.alias);
        }
    }
    strip(&mut release.releaseartists);
    for t in tracks {
        strip(&mut t.trackartists);
        strip(&mut Arc::make_mut(&mut t.release).releaseartists);
    }
}

fn wanted_release_dirname(c: &Config, release: &Release) -> Result<String> {
    let wanted_dirname = evaluate_release_template(&c.path_templates.source.release, release, None, None)
        .map_err(|e| ReleasesError::Music(e.to_string()))?;
    Ok(sanitize_dirname(c, &wanted_dirname, true, true))
}

fn wanted_track_filename(c: &Config, track: &Track) -> Result<String> {
    let wanted_filename = evaluate_track_template(&c.path_templates.source.track, track, None, None)
        .map_err(|e| ReleasesError::Music(e.to_string()))?;
    Ok(sanitize_filename(c, &wanted_filename, true, true))
}

/// Whether two paths are the same file.
fn is_same_file(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (a, b) = (fs::metadata(a)?, fs::metadata(b)?);
    Ok(a.dev() == b.dev() && a.ino() == b.ino())
}

/// The first characters of a name, which leave room for a collision number in a filename.
fn truncate_chars(x: &str, max_len: usize) -> String {
    x.chars().take(max_len).collect()
}

/// Rename the release directory and its track files to match the source path templates. Mutates
/// the passed in release and tracks to contain the new paths. Returns whether anything was renamed.
fn rename_release_source_files(c: &Config, release: &mut Release, tracks: &mut [Track]) -> Result<bool> {
    let mut renamed = false;
    let mut wanted_dirname = wanted_release_dirname(c, release)?;
    // Iterate until we've either:
    // 1. Realized that the name of the source path matches the desired dirname (which we
    //    may not realize immediately if there are name conflicts).
    // 2. Or renamed the source directory to match our desired name.
    let original_wanted_dirname = wanted_dirname.clone();
    let mut collision_no = 2;
    while wanted_dirname != file_name(&release.source_path) {
        let new_source_path = release.source_path.with_file_name(&wanted_dirname);
        // If there is a collision, bump the collision counter and retry.
        if new_source_path.exists() {
            // Except if we collided with ourselves: MacOS filesystems treat names that differ only
            // in Unicode normalization or case as the same name.
            if is_same_file(&new_source_path, &release.source_path)? {
                break;
            }
            let new_max_len = c.max_filename_bytes.saturating_sub(3 + collision_no.to_string().len());
            wanted_dirname = format!(
                "{} [{collision_no}]",
                truncate_chars(&original_wanted_dirname, new_max_len)
            );
            collision_no += 1;
            continue;
        }
        // If no collision, rename the directory.
        let old_source_path = release.source_path.clone();
        fs::rename(&old_source_path, &new_source_path)?;
        renamed = true;
        info!(
            "Renamed source release directory {} to {}",
            file_name(&old_source_path),
            file_name(&new_source_path)
        );
        release.source_path = new_source_path;
        for track in tracks.iter_mut() {
            if let Ok(tracklocalpath) = track.source_path.strip_prefix(&old_source_path) {
                track.source_path = release.source_path.join(tracklocalpath);
            }
        }
    }
    let release_dirname = file_name(&release.source_path);
    for track in tracks.iter_mut() {
        let mut wanted_filename = wanted_track_filename(c, track)?;
        // And repeat a similar process to the release rename handling. Except: we can have
        // arbitrarily nested files here, so we need to compare more than the name.
        let (original_wanted_stem, original_wanted_suffix) = {
            let (stem, suffix) = splitext(&wanted_filename);
            (stem.to_string(), suffix.to_string())
        };
        let mut collision_no = 2;
        loop {
            let relpath = relative_path(&track.source_path, &release.source_path);
            if relpath.is_empty() || wanted_filename == relpath {
                break;
            }
            let new_source_path = release.source_path.join(&wanted_filename);
            if new_source_path.exists() {
                if is_same_file(&new_source_path, &track.source_path)? {
                    break;
                }
                let new_max_len = c
                    .max_filename_bytes
                    .saturating_sub(3 + collision_no.to_string().len() + original_wanted_suffix.chars().count());
                wanted_filename = format!(
                    "{} [{collision_no}]{original_wanted_suffix}",
                    truncate_chars(&original_wanted_stem, new_max_len)
                );
                collision_no += 1;
                continue;
            }
            fs::rename(&track.source_path, &new_source_path)?;
            renamed = true;
            track.source_path = new_source_path;
            info!("Renamed source file {release_dirname}/{relpath} to {release_dirname}/{wanted_filename}");
            // And clean out any empty directories post-rename.
            let mut parent = Path::new(&relpath).parent();
            while let Some(relparent) = parent.filter(|p| !p.as_os_str().is_empty()) {
                let dir = release.source_path.join(relparent);
                if !dir.is_dir() || fs::read_dir(&dir)?.next().is_some() {
                    break;
                }
                fs::remove_dir(&dir)?;
                parent = relparent.parent();
            }
        }
    }
    Ok(renamed)
}

/// The release type of the release that `create_single_release` creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleReleaseType {
    Single,
    LooseTrack,
}

impl SingleReleaseType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::LooseTrack => "loosetrack",
        }
    }
}

/// Takes a track and copies it into a brand new "single" release with only that track.
pub fn create_single_release(
    c: &Config,
    track_path: &Path,
    releasetype: SingleReleaseType,
    update_references: bool,
) -> Result<()> {
    if !track_path.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Failed to extract single: file {} not found", track_path.display()),
        )
        .into());
    }

    // Step 1. Compute the new directory name for the single.
    let af = AudioTags::from_file(track_path)?;
    let old_track_id = af.id.clone();
    let title = strip(
        af.tracktitle
            .as_deref()
            .filter(|x| !x.is_empty())
            .unwrap_or("Unknown Title"),
    )
    .to_string();

    let mut dirname = format!("{} - ", artistsfmt(&af.trackartists, &[]));
    if let Some(releasedate) = af.releasedate {
        dirname += &format!("{}. ", releasedate.year);
    }
    dirname += &title;
    // Handle directory name collisions.
    let mut collision_no = 2;
    let original_dirname = dirname.clone();
    while c.music_source_dir.join(&dirname).exists() {
        dirname = format!("{original_dirname} [{collision_no}]");
        collision_no += 1;
    }
    // Step 2. Make the new directory and copy the track. If cover art is in track's current
    // directory, copy that over too.
    let source_path = c.music_source_dir.join(&dirname);
    fs::create_dir(&source_path)?;
    let track_filename = file_name(track_path);
    let (_, suffix) = splitext(&track_filename);
    let new_track_path = source_path.join(format!("01. {title}{suffix}"));
    copyfile(track_path, &new_track_path)?;
    let valid_cover_arts = c.valid_cover_arts();
    if let Some(parent) = track_path.parent() {
        for entry in fs::read_dir(parent)? {
            let f = entry?.path();
            if valid_cover_arts.contains(&file_name(&f).to_lowercase()) {
                copyfile(&f, &source_path.join(file_name(&f)))?;
                break;
            }
        }
    }
    // Step 3. Update the tags of the new track. Clear the Music IDs too: this is a brand new track.
    let mut af = AudioTags::from_file(&new_track_path)?;
    af.releasetitle = Some(title);
    af.releasetype = releasetype.as_str().to_string();
    af.releaseartists = af.trackartists.clone();
    af.tracknumber = Some("1".to_string());
    af.discnumber = Some("1".to_string());
    af.release_id = None;
    af.id = None;
    af.flush(c.write_parent_genres, true)?;
    info!("Created phony single release {dirname}");
    // Step 4: Update the cache!
    update_cache_for_releases(c, Some(std::slice::from_ref(&source_path)), false, false)?;
    // Step 5: Default extracted singles to not new: if it is new, why are you meddling with it?
    let release_id = find_release_datafile(&source_path)?
        .and_then(|datafile| {
            STORED_DATA_FILE_REGEX
                .captures(&file_name(&datafile))
                .map(|m| m[1].to_string())
        })
        .ok_or_else(|| {
            ReleasesError::Music(format!(
                "Impossible: Failed to parse release ID from newly created single directory {}",
                source_path.display()
            ))
        })?;
    set_release_new(c, &release_id, false)?;
    // Step 6: If update_references is set, update all playlist references from the old track to
    // the new track. Read the new track ID after cache update, since the cache assigns IDs.
    if update_references
        && let Some(old_track_id) = old_track_id
        && let Some(new_track_id) = AudioTags::from_file(&new_track_path)?.id
    {
        update_playlist_references(c, &old_track_id, &new_track_id)?;
    }
    Ok(())
}

/// Scan all playlists and replace references to old_track_id with new_track_id.
fn update_playlist_references(c: &Config, old_track_id: &str, new_track_id: &str) -> Result<()> {
    let playlists_dir = c.music_source_dir.join("!playlists");
    if !playlists_dir.exists() {
        return Ok(());
    }
    let mut updated_playlists: Vec<String> = vec![];
    for entry in fs::read_dir(&playlists_dir)? {
        let playlist_file = entry?.path();
        if playlist_file.extension().is_none_or(|ext| ext != "toml") {
            continue;
        }
        let playlist_name = playlist_file
            .file_stem()
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default();
        let _lock = write_lock(c)?;
        let mut data: Table = fs::read_to_string(&playlist_file)?
            .parse()
            .map_err(|e| CacheError::Decode(format!("Failed to read playlist {}: {e}", playlist_file.display())))?;
        let mut modified = false;
        if let Some(Value::Array(tracks)) = data.get_mut("tracks") {
            for entry in tracks {
                if let Value::Table(entry) = entry
                    && entry.get("uuid").and_then(Value::as_str) == Some(old_track_id)
                {
                    entry.insert("uuid".to_string(), Value::String(new_track_id.to_string()));
                    modified = true;
                }
            }
        }
        if modified {
            fs::write(&playlist_file, toml_dumps(&data))?;
            info!("Updated playlist {playlist_name}: replaced track reference {old_track_id} -> {new_track_id}");
            updated_playlists.push(playlist_name);
        }
    }
    if !updated_playlists.is_empty() {
        update_cache_for_playlists(c, Some(&updated_playlists), true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::audiotags::tests::RawTags;
    use crate::cache::{get_tracks_of_release, list_releases, update_cache};
    use crate::rule_parser::Pattern;
    use crate::templates::PathTemplate;
    use crate::testing::TestLibrary;

    /// The modification time of every file of the source directory.
    fn mtimes(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
        let mut found = Vec::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    pending.push(entry.path());
                } else {
                    found.push((entry.path(), entry.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn test_release_datafile_edits() {
        let library = TestLibrary::new();
        let c = &library.config;
        let id = library.release_id("Test Release 1");
        let release = || get_release(c, &id).unwrap().unwrap();

        assert!(release().new);
        set_release_new(c, &id, false).unwrap();
        assert!(!release().new);
        set_release_favorite(c, &id, true).unwrap();
        assert!(release().favorite);

        set_release_rating(c, &id, Some(80)).unwrap();
        assert_eq!(release().rating, Some(80));
        for rating in [0, 101, -1] {
            assert!(matches!(
                set_release_rating(c, &id, Some(rating)),
                Err(ReleasesError::InvalidRatingValue(_))
            ));
        }
        set_release_rating(c, &id, None).unwrap();
        assert_eq!(release().rating, None);

        assert!(matches!(
            set_release_new(c, "nope", true),
            Err(ReleasesError::ReleaseDoesNotExist(_))
        ));
        assert!(matches!(
            set_release_favorite(c, "nope", true),
            Err(ReleasesError::ReleaseDoesNotExist(_))
        ));
    }

    #[test]
    fn test_upsert_release_metadata() {
        let library = TestLibrary::new();
        let c = &library.config;
        let id = library.release_id("Test Release 1");

        let original = serialize_release_metadata(c, &id, None).unwrap();
        let edited = original
            .replace("title = \"I Love Blackpink\"", "title = \"Edited\"")
            .replace("title = \"Track 1\"", "title = \"Edited Track\"")
            .replace("releasedate = \"1990-02-05\"", "releasedate = 2001");
        assert_ne!(edited, original);
        upsert_release_metadata(c, &id, &edited, None, Some(&original)).unwrap();
        let tags = library.tags("Test Release 1");
        assert_eq!(tags[0].releasetitle.as_deref(), Some("Edited"));
        assert_eq!(tags[1].releasetitle.as_deref(), Some("Edited"));
        assert_eq!(tags[0].tracktitle.as_deref(), Some("Edited Track"));
        assert_eq!(tags[1].tracktitle.as_deref(), Some("Track 2"));
        assert_eq!(tags[0].releasedate.map(|d| d.to_string()).as_deref(), Some("2001"));
        assert_eq!(get_release(c, &id).unwrap().unwrap().releasetitle, "Edited");

        // An edit of a release that changed since it was serialized is rejected, as is an edit that
        // is not valid TOML.
        for (toml, original) in [(edited.as_str(), Some(original.as_str())), ("title = ", None)] {
            assert!(matches!(
                upsert_release_metadata(c, &id, toml, None, original),
                Err(ReleasesError::ReleaseEditFailed(_))
            ));
        }
        assert_eq!(
            serialize_release_metadata(c, &id, None).unwrap(),
            edited.replace("2001", "\"2001\"")
        );
    }

    #[test]
    fn test_reflush_releases() {
        let library = TestLibrary::new();
        let c = &library.config;
        let source = library.source_dir();

        // A library whose tags are canonical is left alone: no file is rewritten.
        reflush_releases(c, None, Some(false), Some(false)).unwrap();
        let before = mtimes(&source);
        reflush_releases(c, None, Some(false), Some(false)).unwrap();
        assert_eq!(mtimes(&source), before);

        // Renaming moves the release directories and the track files to their templated names,
        // keeps the files that are not tracks, and a second run has nothing left to do.
        let id = library.release_id("Test Release 1");
        reflush_releases(c, None, Some(true), Some(false)).unwrap();
        assert!(!source.join("Test Release 1").exists());
        let release = get_release(c, &id).unwrap().unwrap();
        assert_ne!(file_name(&release.source_path), "Test Release 1");
        assert!(release.source_path.join("ignorethis.file").is_file());
        assert!(!release.source_path.join("01.m4a").exists());
        for track in crate::cache::list_tracks(c, None).unwrap() {
            assert!(track.source_path.is_file());
        }
        let before = mtimes(&source);
        reflush_releases(c, None, Some(true), Some(false)).unwrap();
        assert_eq!(mtimes(&source), before);
    }

    /// A library that holds a copy of the first test release only, and the directory and the ID of
    /// the release.
    fn single_release_library() -> (TestLibrary, PathBuf, String) {
        let library = TestLibrary::empty();
        let release_dir = library.source_dir().join("Test Release 1");
        crate::testing::copy_dir(&crate::testing::testdata().join("Test Release 1"), &release_dir);
        update_cache(&library.config, false, false).unwrap();
        let id = library.release_id("Test Release 1");
        (library, release_dir, id)
    }

    /// The names of the files of a directory and of its subdirectories.
    fn files(dir: &Path) -> Vec<PathBuf> {
        mtimes(dir).into_iter().map(|(path, _)| path).collect()
    }

    fn datafile(release_dir: &Path, id: &str) -> toml::Table {
        fs::read_to_string(release_dir.join(format!(".rose.{id}.toml")))
            .unwrap()
            .parse()
            .unwrap()
    }

    #[test]
    fn test_delete_release() {
        let (library, release_dir, id) = single_release_library();
        delete_release(&library.config, &id).unwrap();
        assert!(!release_dir.exists());
        assert!(list_releases(&library.config, None, true).unwrap().is_empty());
    }

    #[test]
    fn test_set_release_new_and_favorite() {
        let (library, release_dir, id) = single_release_library();
        let c = &library.config;
        // The flags of the datafile and of the cache.
        let flags = |key: &str| -> (bool, bool) {
            let release = get_release(c, &id).unwrap().unwrap();
            let cached = if key == "new" { release.new } else { release.favorite };
            (datafile(&release_dir, &id)[key].as_bool().unwrap(), cached)
        };

        // A release starts as new and not as a favorite. A flag is written to the datafile and to
        // the cache, and setting it to the value that it has changes nothing.
        assert_eq!(flags("new"), (true, true));
        set_release_new(c, &id, true).unwrap();
        assert_eq!(flags("new"), (true, true));
        set_release_new(c, &id, false).unwrap();
        assert_eq!(flags("new"), (false, false));
        set_release_new(c, &id, false).unwrap();
        assert_eq!(flags("new"), (false, false));
        set_release_new(c, &id, true).unwrap();
        assert_eq!(flags("new"), (true, true));

        assert_eq!(flags("favorite"), (false, false));
        set_release_favorite(c, &id, false).unwrap();
        assert_eq!(flags("favorite"), (false, false));
        set_release_favorite(c, &id, true).unwrap();
        assert_eq!(flags("favorite"), (true, true));
        set_release_favorite(c, &id, true).unwrap();
        assert_eq!(flags("favorite"), (true, true));
        set_release_favorite(c, &id, false).unwrap();
        assert_eq!(flags("favorite"), (false, false));

        // Setting the value that a flag has does not rewrite the datafile.
        let path = find_release_datafile(&release_dir).unwrap().unwrap();
        let annotated = format!("# Mine.\n{}", fs::read_to_string(&path).unwrap());
        fs::write(&path, &annotated).unwrap();
        set_release_new(c, &id, true).unwrap();
        set_release_favorite(c, &id, false).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), annotated);

        // Neither flag touches the other.
        set_release_favorite(c, &id, true).unwrap();
        set_release_new(c, &id, false).unwrap();
        assert_eq!((flags("new"), flags("favorite")), ((false, false), (true, true)));
    }

    #[test]
    fn test_release_cover_art() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let image = library.dir().join("folder.jpg");
        fs::write(&image, "lalala").unwrap();
        let release_dir = library.source_dir().join("Test Release 1");
        crate::testing::copy_dir(&crate::testing::testdata().join("Test Release 1"), &release_dir);
        for old_image in ["folder.png", "cover.jpeg"] {
            fs::write(release_dir.join(old_image), "").unwrap();
        }
        update_cache(c, false, false).unwrap();
        let id = library.release_id("Test Release 1");

        // The new cover art replaces every cover art of the release, and no other file is touched.
        set_release_cover_art(c, &id, &image).unwrap();
        let cover = release_dir.join("cover.jpg");
        assert_eq!(fs::read_to_string(&cover).unwrap(), "lalala");
        assert!(!release_dir.join("folder.png").exists());
        assert!(!release_dir.join("cover.jpeg").exists());
        assert_eq!(fs::read_dir(&release_dir).unwrap().count(), 5);
        assert_eq!(
            get_release(c, &id).unwrap().unwrap().cover_image_path,
            Some(cover.clone())
        );

        delete_release_cover_art(c, &id).unwrap();
        assert!(!cover.exists());
        assert_eq!(get_release(c, &id).unwrap().unwrap().cover_image_path, None);
    }

    const JPEG: &[u8] = b"\xff\xd8\xff\xe0 a jpeg";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n a png";

    /// The test releases come with embedded cover arts: a `single_release_library` without them.
    /// The cache is not updated after their removal.
    fn release_without_arts() -> (TestLibrary, PathBuf, String) {
        let (library, release_dir, id) = single_release_library();
        for track in ["01.m4a", "02.m4a"] {
            let path = release_dir.join(track);
            remove_embedded_arts(&path, &read_embedded_arts(&path).unwrap()).unwrap();
        }
        (library, release_dir, id)
    }

    fn arts(release_dir: &Path, track: &str) -> Vec<Vec<u8>> {
        read_embedded_arts(&release_dir.join(track)).unwrap()
    }

    fn embed(release_dir: &Path, track: &str, data: &[u8]) {
        crate::audiotags::embed_m4a_cover(&release_dir.join(track), data);
    }

    #[test]
    fn test_reflush_releases_extract_covers() {
        let (library, release_dir, id) = release_without_arts();
        let c = &library.config;
        let ids = Some(std::slice::from_ref(&id));
        embed(&release_dir, "01.m4a", PNG);
        embed(&release_dir, "02.m4a", PNG);
        update_cache(c, false, false).unwrap();
        let mut extracting = c.clone();
        extracting.extract_embedded_cover_arts = true;

        // Embedded cover arts are left alone unless extraction is turned on by the configuration or
        // the argument.
        reflush_releases(c, ids, None, None).unwrap();
        reflush_releases(&extracting, None, None, Some(false)).unwrap();
        assert!(!release_dir.join("cover.png").exists());
        assert_eq!(arts(&release_dir, "01.m4a"), [PNG]);

        reflush_releases(&extracting, ids, None, None).unwrap();
        assert_eq!(fs::read(release_dir.join("cover.png")).unwrap(), PNG);
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert!(arts(&release_dir, "02.m4a").is_empty());
        let release = get_release(c, &id).unwrap().unwrap();
        assert_eq!(release.cover_image_path, Some(release_dir.join("cover.png")));
        assert_eq!(get_tracks_of_release(c, &Arc::new(release)).unwrap().len(), 2);

        // A second run is a no-op.
        reflush_releases(c, ids, None, Some(true)).unwrap();
        assert_eq!(fs::read(release_dir.join("cover.png")).unwrap(), PNG);
    }

    #[test]
    fn test_reflush_releases_extract_covers_does_not_write_through_symlink() {
        let (library, release_dir, _) = release_without_arts();
        embed(&release_dir, "01.m4a", PNG);
        let outside = library.dir().join("outside.png");
        std::os::unix::fs::symlink(&outside, release_dir.join("cover.png")).unwrap();
        update_cache(&library.config, false, false).unwrap();

        // A dangling symlink at the path of the cover art is neither followed nor replaced.
        reflush_releases(&library.config, None, None, Some(true)).unwrap();
        assert!(!outside.exists());
        assert!(release_dir.join("cover.png").is_symlink());
        assert_eq!(arts(&release_dir, "01.m4a"), [PNG]);
    }

    #[test]
    fn test_reflush_releases_extract_covers_external_cover() {
        // The cache finds cover arts in the subdirectories of the release too, so they count as
        // external covers.
        let (library, release_dir, id) = release_without_arts();
        let c = &library.config;
        let ids = Some(std::slice::from_ref(&id));
        let external = release_dir.join("Scans/folder.jpg");
        let larger_jpeg = [JPEG, b" that is larger"].concat();
        fs::create_dir(release_dir.join("Scans")).unwrap();
        fs::write(&external, &larger_jpeg).unwrap();
        embed(&release_dir, "01.m4a", PNG);
        embed(&release_dir, "02.m4a", JPEG);
        embed(&release_dir, "02.m4a", b"a back cover");
        update_cache(c, false, false).unwrap();
        let files_before = files(&release_dir);

        // The external cover is larger than the embedded ones: it is kept and every embedded image
        // is removed.
        reflush_releases(c, ids, None, Some(true)).unwrap();
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert!(arts(&release_dir, "02.m4a").is_empty());
        assert_eq!(files(&release_dir), files_before);
        assert_eq!(fs::read(&external).unwrap(), larger_jpeg);

        // Later runs have nothing to do: no file is written.
        let before = mtimes(&release_dir);
        reflush_releases(c, None, None, Some(true)).unwrap();
        assert_eq!(mtimes(&release_dir), before);

        // An embedded cover of the same size does not replace the external cover.
        fs::write(&external, "x".repeat(PNG.len())).unwrap();
        embed(&release_dir, "01.m4a", PNG);
        reflush_releases(c, ids, None, Some(true)).unwrap();
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert_eq!(files(&release_dir), files_before);

        // An embedded cover that is larger than every external cover replaces them.
        let larger_png = [PNG, b" that is larger"].concat();
        fs::write(release_dir.join("front.png"), "small").unwrap();
        embed(&release_dir, "01.m4a", JPEG);
        embed(&release_dir, "02.m4a", &larger_png);
        reflush_releases(c, ids, None, Some(true)).unwrap();
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert!(arts(&release_dir, "02.m4a").is_empty());
        assert!(!external.exists());
        assert!(!release_dir.join("front.png").exists());
        assert_eq!(fs::read(release_dir.join("cover.png")).unwrap(), larger_png);
        assert_eq!(
            get_release(c, &id).unwrap().unwrap().cover_image_path,
            Some(release_dir.join("cover.png"))
        );

        // The larger embedded cover can replace the cover art file that it is written to.
        let largest_png = [PNG, b" that is even larger"].concat();
        embed(&release_dir, "01.m4a", &largest_png);
        reflush_releases(c, ids, None, Some(true)).unwrap();
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert_eq!(fs::read(release_dir.join("cover.png")).unwrap(), largest_png);
    }

    #[test]
    fn test_reflush_releases_extract_covers_differing_and_unsupported_images() {
        // The largest embedded cover wins, and the others are removed with it.
        let (library, release_dir, _) = release_without_arts();
        embed(&release_dir, "01.m4a", JPEG);
        embed(&release_dir, "02.m4a", PNG);
        update_cache(&library.config, false, false).unwrap();
        reflush_releases(&library.config, None, None, Some(true)).unwrap();
        assert_eq!(fs::read(release_dir.join("cover.png")).unwrap(), PNG);
        assert!(!release_dir.join("cover.jpg").exists());
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert!(arts(&release_dir, "02.m4a").is_empty());

        // An image that is not a JPEG or a PNG cannot be extracted. It is kept, as the release has
        // no other cover art.
        let gif = b"GIF89a a gif that is larger than the other images";
        let (library, release_dir, id) = release_without_arts();
        let ids = Some(std::slice::from_ref(&id));
        embed(&release_dir, "01.m4a", gif);
        update_cache(&library.config, false, false).unwrap();
        let files_before = files(&release_dir);
        reflush_releases(&library.config, ids, None, Some(true)).unwrap();
        assert_eq!(arts(&release_dir, "01.m4a"), [gif]);
        assert_eq!(files(&release_dir), files_before);

        // It never becomes the cover art, whatever its size: it is removed once the release has
        // another cover art.
        embed(&release_dir, "02.m4a", JPEG);
        reflush_releases(&library.config, ids, None, Some(true)).unwrap();
        assert_eq!(fs::read(release_dir.join("cover.jpg")).unwrap(), JPEG);
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert!(arts(&release_dir, "02.m4a").is_empty());
    }

    #[test]
    fn test_reflush_releases_extract_covers_configured_stems_and_exts() {
        let (library, release_dir, id) = release_without_arts();
        let ids = Some(std::slice::from_ref(&id));
        // Without a cover art stem, no file that we could write would be recognized as a cover art.
        let mut c = library.config.clone();
        c.cover_art_stems = vec![];
        embed(&release_dir, "01.m4a", JPEG);
        update_cache(&c, false, false).unwrap();
        let files_before = files(&release_dir);
        reflush_releases(&c, ids, None, Some(true)).unwrap();
        assert_eq!(arts(&release_dir, "01.m4a"), [JPEG]);
        assert_eq!(files(&release_dir), files_before);

        // The cover art is written with a configured stem and extension.
        c.cover_art_stems = vec!["front".to_owned()];
        c.valid_art_exts = vec!["jpeg".to_owned()];
        update_cache(&c, false, false).unwrap();
        reflush_releases(&c, ids, None, Some(true)).unwrap();
        assert_eq!(fs::read(release_dir.join("front.jpeg")).unwrap(), JPEG);
        assert!(arts(&release_dir, "01.m4a").is_empty());
        assert_eq!(
            get_release(&c, &id).unwrap().unwrap().cover_image_path,
            Some(release_dir.join("front.jpeg"))
        );
    }

    /// The IDs of the tracks of a release, in the order of the release.
    fn track_ids_of(c: &Config, release_id: &str) -> Vec<String> {
        let release = Arc::new(get_release(c, release_id).unwrap().unwrap());
        get_tracks_of_release(c, &release)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    /// The edited metadata of the first test release, with the given lines for its release type,
    /// its dates and its other single-valued tags.
    fn edited_toml(track_ids: &[String], head: &str) -> String {
        format!(
            r#"
        title = "I Really Love Blackpink"
        new = false
        favorite = false
        {head}
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
            {{ name = "JISOO", role = "main" }},
        ]
        labels = [
            "YG Entertainment",
        ]
        genres = [
            "J-Pop",
            "Pop Rap",
        ]
        [tracks.{}]
        discnumber = "1"
        tracknumber = "1"
        title = "I Do Like That"
        artists = [
            {{ name = "BLACKPINK", role = "main" }},
        ]
        [tracks.{}]
        discnumber = "1"
        tracknumber = "2"
        title = "All Eyes On Me"
        artists = [
            {{ name = "JISOO", role = "main" }},
        ]
    "#,
            track_ids[0], track_ids[1]
        )
    }

    fn main_artists(names: &[&str]) -> ArtistMapping {
        ArtistMapping {
            main: names.iter().map(|name| Artist::new(*name)).collect(),
            ..Default::default()
        }
    }

    /// Check the release and the tracks that `edited_toml` leaves in the cache. `expected` is the
    /// release, whose timestamps and hash are taken from the cache.
    fn assert_edited(library: &TestLibrary, release_id: &str, track_ids: &[String], expected: Release) {
        let c = &library.config;
        let release_path = library.source_dir().join("Test Release 1");
        let release = get_release(c, release_id).unwrap().unwrap();
        assert_eq!(
            release,
            Release {
                id: release_id.to_owned(),
                source_path: release_path.clone(),
                cover_image_path: None,
                added_at: release.added_at.clone(),
                datafile_mtime: release.datafile_mtime.clone(),
                releasetitle: "I Really Love Blackpink".to_owned(),
                releasetype: "single".to_owned(),
                releasedate: Some(MusicDate::new(2222, None, None)),
                new: false,
                favorite: false,
                rating: None,
                disctotal: 1,
                genres: vec!["J-Pop".to_owned(), "Pop Rap".to_owned()],
                parent_genres: vec!["Hip Hop".to_owned(), "Pop".to_owned()],
                labels: vec!["YG Entertainment".to_owned()],
                releaseartists: main_artists(&["BLACKPINK", "JISOO"]),
                metahash: release.metahash.clone(),
                ..expected
            }
        );
        let release = Arc::new(release);
        let tracks = get_tracks_of_release(c, &release).unwrap();
        let expected: Vec<Track> = [
            ("01.m4a", "I Do Like That", "BLACKPINK"),
            ("02.m4a", "All Eyes On Me", "JISOO"),
        ]
        .iter()
        .enumerate()
        .map(|(i, (filename, title, artist))| Track {
            id: track_ids[i].clone(),
            source_path: release_path.join(filename),
            source_mtime: tracks[i].source_mtime.clone(),
            tracktitle: (*title).to_owned(),
            tracknumber: (i + 1).to_string(),
            tracktotal: 2,
            discnumber: "1".to_owned(),
            duration_seconds: 2,
            trackartists: main_artists(&[artist]),
            metahash: tracks[i].metahash.clone(),
            release: release.clone(),
        })
        .collect();
        assert_eq!(tracks, expected);
    }

    /// A release whose fields are all empty, for the struct update syntax.
    fn blank_release() -> Release {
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
            new: false,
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

    #[test]
    fn test_edit_release() {
        let library = TestLibrary::new();
        let c = &library.config;
        let id = library.release_id("Test Release 1");
        let track_ids = track_ids_of(c, &id);
        assert_eq!(track_ids.len(), 2);

        let toml = edited_toml(
            &track_ids,
            r#"
        releasetype = "single"
        releasedate = "2222"
        originaldate = "2000"
        compositiondate = "1800"
        recordingdate = ""
        catalognumber = "Lalala"
        edition = "Blabla"
        media = "Vinyl"
        secondary_genres = [
            "Twerk",
        ]
        descriptors = [
            "Playful",
            "Cryptic",
        ]"#,
        );
        upsert_release_metadata(c, &id, &toml, None, None).unwrap();
        assert_edited(
            &library,
            &id,
            &track_ids,
            Release {
                originaldate: Some(MusicDate::new(2000, None, None)),
                compositiondate: Some(MusicDateOrRange::Date(MusicDate::new(1800, None, None))),
                catalognumber: Some("Lalala".to_owned()),
                media: Some("Vinyl".to_owned()),
                edition: Some("Blabla".to_owned()),
                secondary_genres: vec!["Twerk".to_owned()],
                parent_secondary_genres: ["Dance", "Electronic", "Electronic Dance Music", "Trap [EDM]"]
                    .map(str::to_owned)
                    .to_vec(),
                descriptors: vec!["Playful".to_owned(), "Cryptic".to_owned()],
                ..blank_release()
            },
        );
    }

    /// When release tags differ between tracks, the TOML takes them from the same file as the
    /// cache, so that applying an unrelated edit does not replace the release tags shown in the
    /// cache.
    #[test]
    fn test_serialize_release_metadata_mismatched_release_tags() {
        let library = TestLibrary::new();
        let c = &library.config;
        let release_path = library.source_dir().join("Test Release 1");
        let id = library.release_id("Test Release 1");
        let (first_file, second_file) = (release_path.join("01.m4a"), release_path.join("02.m4a"));

        // Make the first file in path order the last track in track number order.
        let mut tags = AudioTags::from_file(&first_file).unwrap();
        tags.releasetitle = Some("Original".to_owned());
        tags.tracknumber = Some("2".to_owned());
        tags.flush(false, true).unwrap();
        // Touch only the second file afterwards, so that an unforced cache update rereads it alone.
        update_cache_for_releases(c, Some(std::slice::from_ref(&release_path)), false, false).unwrap();
        let mut tags = AudioTags::from_file(&second_file).unwrap();
        tags.releasetitle = Some("Alternate".to_owned());
        tags.tracknumber = Some("1".to_owned());
        tags.flush(false, true).unwrap();

        let toml = serialize_release_metadata(c, &id, None).unwrap();
        let mut metadata = MetadataRelease::from_toml(&toml, None).unwrap();
        let release = Arc::new(get_release(c, &id).unwrap().unwrap());
        let tracks = get_tracks_of_release(c, &release).unwrap();
        let paths: Vec<&PathBuf> = tracks.iter().map(|t| &t.source_path).collect();
        assert_eq!(paths, [&second_file, &first_file]);
        assert_eq!(metadata.title, "Original");
        assert_eq!(release.releasetitle, "Original");

        // An edit to a track title alone keeps the release title that the cache displayed.
        metadata.tracks[&tracks[0].id].title = "New Title".to_owned();
        upsert_release_metadata(c, &id, &metadata.serialize(), None, None).unwrap();
        assert_eq!(get_release(c, &id).unwrap().unwrap().releasetitle, "Original");
        let first = AudioTags::from_file(&first_file).unwrap();
        let second = AudioTags::from_file(&second_file).unwrap();
        assert_eq!(first.releasetitle.as_deref(), Some("Original"));
        assert_eq!(second.releasetitle.as_deref(), Some("Original"));
        assert_eq!(second.tracktitle.as_deref(), Some("New Title"));
    }

    #[test]
    fn test_edit_release_modified_during_edit() {
        let library = TestLibrary::new();
        let c = &library.config;
        let id = library.release_id("Test Release 1");
        let edit = |original: &str| {
            let edited = original.replace("title = \"I Love Blackpink\"", "title = \"Edited\"");
            assert_ne!(edited, original);
            upsert_release_metadata(c, &id, &edited, None, Some(original))
        };

        // The release is rated while the edit is in progress. The edit fails instead of undoing it.
        let original = serialize_release_metadata(c, &id, None).unwrap();
        set_release_rating(c, &id, Some(5)).unwrap();
        let Err(ReleasesError::ReleaseEditFailed(message)) = edit(&original) else {
            panic!("the edit of a modified release succeeded");
        };
        assert!(message.contains("modified while it was being edited"), "{message}");
        let release = get_release(c, &id).unwrap().unwrap();
        assert_eq!(release.rating, Some(5));
        assert_eq!(release.releasetitle, "I Love Blackpink");

        // Without a concurrent change, the same edit applies.
        edit(&serialize_release_metadata(c, &id, None).unwrap()).unwrap();
        let release = get_release(c, &id).unwrap().unwrap();
        assert_eq!(release.rating, Some(5));
        assert_eq!(release.releasetitle, "Edited");
    }

    #[test]
    fn test_edit_release_failure_and_resume() {
        let library = TestLibrary::new();
        let c = &library.config;
        let release_path = library.source_dir().join("Test Release 1");
        let id = library.release_id("Test Release 1");
        let track_ids = track_ids_of(c, &id);

        // The release has a media tag, written by another tagger before the field existed here.
        for mut tags in library.tags("Test Release 1") {
            tags.media = Some("CD".to_owned());
            tags.flush(false, true).unwrap();
        }
        update_cache(c, false, false).unwrap();

        // The TOML omits `media`: resume files from before the field existed must still load, and
        // must leave the media tag of the release untouched.
        let toml = |releasetype: &str| {
            edited_toml(
                &track_ids,
                &format!(
                    r#"
        releasetype = "{releasetype}"
        releasedate = "2222"
        originaldate = ""
        compositiondate = ""
        recordingdate = ""
        catalognumber = ""
        edition = ""
        secondary_genres = []
        descriptors = []"#
                ),
            )
        };
        let (bad_toml, correct_toml) = (toml("bullshit"), toml("single"));

        // A failed edit is saved to a file that the edit can be resumed from.
        let Err(ReleasesError::ReleaseEditFailed(message)) = upsert_release_metadata(c, &id, &bad_toml, None, None)
        else {
            panic!("the edit to an invalid release type succeeded");
        };
        let resume_file = Regex::new(r"--resume ([^ ]+)").unwrap().captures(&message).unwrap()[1].to_owned();
        let resume_file = Path::new(&resume_file);

        // An edit that lacks one of the tracks of the release fails before any tag is written.
        let partial_toml = &correct_toml[..correct_toml.find(&format!("[tracks.{}]", track_ids[1])).unwrap()];
        assert!(matches!(
            upsert_release_metadata(c, &id, partial_toml, None, None),
            Err(ReleasesError::ReleaseEditFailed(_))
        ));
        let titles: Vec<Option<String>> = library
            .tags("Test Release 1")
            .into_iter()
            .map(|t| t.tracktitle)
            .collect();
        assert_eq!(titles, [Some("Track 1".to_owned()), Some("Track 2".to_owned())]);
        assert_eq!(
            AudioTags::from_file(&release_path.join("01.m4a"))
                .unwrap()
                .releasetitle
                .as_deref(),
            Some("I Love Blackpink")
        );

        // Reattempt the first failed edit. The resume file is deleted once the edit succeeds.
        fs::write(resume_file, &bad_toml).unwrap();
        assert_eq!(serialize_release_metadata(c, &id, Some(resume_file)).unwrap(), bad_toml);
        upsert_release_metadata(c, &id, &correct_toml, Some(resume_file), None).unwrap();
        assert!(!resume_file.exists());
        assert_edited(
            &library,
            &id,
            &track_ids,
            Release {
                media: Some("CD".to_owned()),
                ..blank_release()
            },
        );
    }

    /// The content and the modification time of the tracks of the first test release.
    fn track_states(release_dir: &Path) -> Vec<(Vec<u8>, SystemTime)> {
        ["01.m4a", "02.m4a"]
            .iter()
            .map(|track| {
                let path = release_dir.join(track);
                (
                    fs::read(&path).unwrap(),
                    fs::metadata(&path).unwrap().modified().unwrap(),
                )
            })
            .collect()
    }

    /// Write the artist of a track as another tool would, in a format that is not the canonical
    /// one.
    fn write_noncanonical_artist(path: &Path) {
        RawTags::open(path).set("©ART", &["BLACKPINK / JISOO"]).save();
    }

    #[test]
    fn test_reflush_releases_only_rewrites_noncanonical_tracks() {
        let (library, release_dir, _) = single_release_library();
        let c = &library.config;
        reflush_releases(c, None, None, None).unwrap();

        // Tracks that are already in the canonical format are not rewritten.
        let states = track_states(&release_dir);
        reflush_releases(c, None, None, None).unwrap();
        assert_eq!(track_states(&release_dir), states);

        // A track that another tool wrote in a different format is rewritten, even though the cache
        // has not been updated since. The other track is still left alone.
        write_noncanonical_artist(&release_dir.join("01.m4a"));
        reflush_releases(c, None, None, None).unwrap();
        assert_eq!(
            RawTags::read(&release_dir.join("01.m4a"), "©ART"),
            Some(vec!["BLACKPINK;JISOO".to_owned()])
        );
        assert_eq!(track_states(&release_dir)[1], states[1]);
    }

    /// Tracks that an older version flushed have empty tags for the unset fields, and no tag for a
    /// field that did not exist yet. Neither is a reason to rewrite a track.
    #[test]
    fn test_reflush_releases_ignores_empty_and_missing_tags() {
        // Lofty does not write an empty value: the tracks of `testdata/EmptyTags/Old Release` have an
        // empty edition tag, no media tag, and the IDs that a cache update writes.
        let library = TestLibrary::empty();
        let c = &library.config;
        let release_dir = library.source_dir().join("Old Release");
        crate::testing::copy_dir(&crate::testing::testdata().join("EmptyTags/Old Release"), &release_dir);
        let tracks = ["01.flac", "05.opus"].map(|filename| release_dir.join(filename));
        // Tracks that have the ID of a release are only read when the release has a datafile.
        fs::write(release_dir.join(".rose.oldrelease.toml"), "").unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(cached_track_paths(c), tracks);
        let state = |path: &PathBuf| (fs::read(path).unwrap(), fs::metadata(path).unwrap().modified().unwrap());
        let states = tracks.each_ref().map(state);
        for path in &tracks {
            assert_eq!(RawTags::read(path, "edition"), Some(vec![String::new()]));
            assert_eq!(RawTags::read(path, "media"), None);
        }
        reflush_releases(c, None, None, None).unwrap();
        assert_eq!(tracks.each_ref().map(state), states);

        // A track that is rewritten for another reason loses its empty tags.
        RawTags::open(&tracks[0]).set("artist", &["Artist A / JISOO"]).save();
        reflush_releases(c, None, None, None).unwrap();
        assert_eq!(
            RawTags::read(&tracks[0], "artist"),
            Some(vec!["Artist A;JISOO".to_owned()])
        );
        assert_eq!(RawTags::read(&tracks[0], "edition"), None);
        assert_eq!(RawTags::read(&tracks[0], "media"), None);
        assert_eq!(state(&tracks[1]), states[1]);
    }

    /// The names of the entries of a directory that end in `.m4a`, sorted.
    fn m4a_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".m4a"))
            .collect();
        names.sort();
        names
    }

    /// The paths of the tracks of the cache, sorted.
    fn cached_track_paths(c: &Config) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = crate::cache::list_tracks(c, None)
            .unwrap()
            .into_iter()
            .map(|t| t.source_path)
            .collect();
        paths.sort();
        paths
    }

    /// An empty library that renames its source files, and the first test release of `testdata`.
    fn renaming_library() -> (TestLibrary, PathBuf) {
        let mut library = TestLibrary::empty();
        library.config.rename_source_files = true;
        (library, crate::testing::testdata().join("Test Release 1"))
    }

    /// Renamed directories and files respect `max_filename_bytes`.
    #[test]
    fn test_reflush_releases_enforces_max_len() {
        let (mut library, release) = renaming_library();
        library.config.max_filename_bytes = 15;
        let source = library.source_dir();
        crate::testing::copy_dir(&release, &source.join("a"));
        crate::testing::copy_dir(&release, &source.join("b"));
        fs::copy(release.join("01.m4a"), source.join("b/03.m4a")).unwrap();
        update_cache(&library.config, false, false).unwrap();
        reflush_releases(&library.config, None, None, None).unwrap();

        let mut dirs: Vec<String> = fs::read_dir(&source)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('!'))
            .collect();
        dirs.sort();
        assert_eq!(dirs, ["BLACKPINK - 199", "BLACKPINK - [2]"]);
        // Which release takes which name is not determined: pick the one with the extra file.
        let tracks = dirs
            .iter()
            .map(|dir| m4a_names(&source.join(dir)))
            .max_by_key(Vec::len)
            .unwrap();
        assert!(tracks.contains(&"01. Track 1.m4a".to_owned()), "{tracks:?}");
        assert!(tracks.contains(&"01. Tra [2].m4a".to_owned()), "{tracks:?}");
    }

    /// The source directory and the tracks are renamed on a reflush.
    #[test]
    fn test_reflush_releases_rename_source_files() {
        let (library, release) = renaming_library();
        let c = &library.config;
        let source = library.source_dir();
        crate::testing::copy_dir(&release, &source.join("Test Release 1"));
        fs::write(source.join("Test Release 1/cover.jpg"), "").unwrap();
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, None, None).unwrap();

        let expected_dir = source.join("BLACKPINK - 1990. I Love Blackpink [NEW]");
        assert_eq!(m4a_names(&expected_dir), ["01. Track 1.m4a", "02. Track 2.m4a"]);
        let releases = list_releases(c, None, false).unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].source_path, expected_dir);
        assert_eq!(releases[0].cover_image_path, Some(expected_dir.join("cover.jpg")));
        assert_eq!(
            cached_track_paths(c),
            [
                expected_dir.join("01. Track 1.m4a"),
                expected_dir.join("02. Track 2.m4a")
            ]
        );
    }

    /// Two releases whose tags differ only in NFC or NFD belong to the same artist.
    #[test]
    fn test_releases_with_differing_unicode_normalization() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let (nfc, nfd) = ("Hall\u{e9}", "Halle\u{301}");
        for (dirname, name) in [("nfc", nfc), ("nfd", nfd)] {
            crate::testing::copy_dir(
                &crate::testing::testdata().join("Test Release 1"),
                &library.source_dir().join(dirname),
            );
            for mut tags in library.tags(dirname) {
                tags.releaseartists = main_artists(&[name]);
                tags.trackartists = main_artists(&[name]);
                tags.flush(false, true).unwrap();
            }
        }
        update_cache(c, false, false).unwrap();
        assert_eq!(crate::cache::list_artists(c).unwrap(), [nfc]);
        // Either encoding finds both releases.
        for name in [nfc, nfd] {
            let matcher = Matcher::parse(&format!("releaseartist:^{name}$"), "matcher").unwrap();
            assert_eq!(find_releases_matching_rule(c, &matcher, false).unwrap().len(), 2);
        }
    }

    /// A release does not collide with itself where NFC and NFD names are the same file (macOS).
    #[test]
    fn test_reflush_releases_rename_unnormalized_source_files() {
        use unicode_normalization::UnicodeNormalization;
        let nfd = |text: &str| -> String { text.nfd().collect() };
        let nfc = |text: &std::ffi::OsStr| -> String { text.to_string_lossy().nfc().collect() };

        let library = TestLibrary::empty();
        let c = &library.config;
        let name = "블랙핑크";
        let dirname = nfd(&format!("{name} - 1990. {name} [NEW]"));
        let source_path = library.source_dir().join(&dirname);
        crate::testing::copy_dir(&crate::testing::testdata().join("Test Release 1"), &source_path);
        for mut tags in library.tags(&dirname) {
            tags.releasetitle = Some(name.to_owned());
            tags.tracktitle = Some(name.to_owned());
            tags.releaseartists = main_artists(&[name]);
            tags.flush(false, true).unwrap();
            let tracknumber = tags.tracknumber.as_deref().unwrap();
            let filename = nfd(&format!("{tracknumber:0>2}. {name}.m4a"));
            fs::rename(&tags.path, tags.path.with_file_name(filename)).unwrap();
        }
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, Some(true), None).unwrap();

        let releases = list_releases(c, None, false).unwrap();
        assert_eq!(releases.len(), 1);
        let source_path = &releases[0].source_path;
        assert_eq!(
            nfc(source_path.file_name().unwrap()),
            format!("{name} - 1990. {name} [NEW]")
        );
        let tracks: Vec<String> = m4a_names(source_path)
            .iter()
            .map(|n| nfc(std::ffi::OsStr::new(n)))
            .collect();
        assert_eq!(tracks, [format!("01. {name}.m4a"), format!("02. {name}.m4a")]);
    }

    /// A release tag that changed in the file of one track renames the other tracks of the release
    /// too.
    #[test]
    fn test_reflush_releases_rename_release_tag_change() {
        let (mut library, release) = renaming_library();
        library.config.path_templates.source.track =
            PathTemplate::new("{{ tracknumber }}. {{ tracktitle }}{% if media %} [{{ media }}]{% endif %}");
        let c = &library.config;
        crate::testing::copy_dir(&release, &library.source_dir().join("Test Release 1"));
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, None, None).unwrap();
        let release_dir = library.source_dir().join("BLACKPINK - 1990. I Love Blackpink [NEW]");
        assert_eq!(m4a_names(&release_dir), ["1. Track 1.m4a", "2. Track 2.m4a"]);

        let mut tags = AudioTags::from_file(&release_dir.join("1. Track 1.m4a")).unwrap();
        tags.media = Some("Vinyl".to_owned());
        tags.flush(false, true).unwrap();
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, None, None).unwrap();
        assert_eq!(
            m4a_names(&release_dir),
            ["1. Track 1 [Vinyl].m4a", "2. Track 2 [Vinyl].m4a"]
        );
        assert_eq!(
            cached_track_paths(c),
            [
                release_dir.join("1. Track 1 [Vinyl].m4a"),
                release_dir.join("2. Track 2 [Vinyl].m4a")
            ]
        );
    }

    /// Artist aliases do not leak into the source path templates.
    #[test]
    fn test_reflush_releases_rename_ignores_artist_aliases() {
        let (mut library, release) = renaming_library();
        let c = &mut library.config;
        c.artist_aliases_map = IndexMap::from([("Alias Group".to_owned(), vec!["BLACKPINK".to_owned()])]);
        c.artist_aliases_parents_map = IndexMap::from([("BLACKPINK".to_owned(), vec!["Alias Group".to_owned()])]);
        c.path_templates.source.release =
            PathTemplate::new("{{ releaseartists.main | map(attribute='name') | join(', ') }} - {{ releasetitle }}");
        c.path_templates.source.track = PathTemplate::new(
            "{{ trackartists.main | map(attribute='name') | join(', ') }} - {{ tracktitle }} \
             ({{ releaseartists.main | length }})",
        );
        crate::testing::copy_dir(&release, &library.source_dir().join("Test Release 1"));
        update_cache(&library.config, false, false).unwrap();
        reflush_releases(&library.config, None, None, None).unwrap();
        assert_eq!(
            m4a_names(&library.source_dir().join("BLACKPINK - I Love Blackpink")),
            ["BLACKPINK - Track 1 (1).m4a", "BLACKPINK - Track 2 (1).m4a"]
        );
    }

    /// Arbitrarily nested files are renamed and the directories that they leave empty are removed.
    #[test]
    fn test_reflush_releases_rename_source_files_nested_file_directories() {
        let (library, release) = renaming_library();
        let c = &library.config;
        let old_dir = library.source_dir().join("Test Release 1");
        crate::testing::copy_dir(&release, &old_dir);
        fs::create_dir(old_dir.join("lala")).unwrap();
        fs::rename(old_dir.join("01.m4a"), old_dir.join("lala/1.m4a")).unwrap();
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, None, None).unwrap();

        let expected_dir = library.source_dir().join("BLACKPINK - 1990. I Love Blackpink [NEW]");
        assert_eq!(m4a_names(&expected_dir), ["01. Track 1.m4a", "02. Track 2.m4a"]);
        assert!(!expected_dir.join("lala").exists());
        let releases = list_releases(c, None, false).unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].source_path, expected_dir);
        assert_eq!(
            cached_track_paths(c),
            [
                expected_dir.join("01. Track 1.m4a"),
                expected_dir.join("02. Track 2.m4a")
            ]
        );
    }

    /// Name collisions between releases and between tracks get a numeric suffix.
    #[test]
    fn test_reflush_releases_rename_source_files_collisions() {
        let (library, release) = renaming_library();
        let c = &library.config;
        let source = library.source_dir();
        // Three copies of the same directory, and two instances of Track 1.
        for dirname in ["Test Release 1", "Number 2", "Number 3"] {
            crate::testing::copy_dir(&release, &source.join(dirname));
            fs::copy(release.join("01.m4a"), source.join(dirname).join("haha.m4a")).unwrap();
        }
        update_cache(c, false, false).unwrap();
        reflush_releases(c, None, None, None).unwrap();

        let releases = list_releases(c, None, false).unwrap();
        for suffix in ["", " [2]", " [3]"] {
            let expected_dir = source.join(format!("BLACKPINK - 1990. I Love Blackpink [NEW]{suffix}"));
            let tracks = ["01. Track 1 [2].m4a", "01. Track 1.m4a", "02. Track 2.m4a"];
            assert_eq!(m4a_names(&expected_dir), tracks);
            let release = releases.iter().find(|r| r.source_path == expected_dir).unwrap();
            let mut cached: Vec<PathBuf> = get_tracks_of_release(c, &Arc::new(release.clone()))
                .unwrap()
                .into_iter()
                .map(|t| t.source_path)
                .collect();
            cached.sort();
            assert_eq!(cached, tracks.map(|track| expected_dir.join(track)));
        }
    }

    /// A reflush rewrites the tags in the canonical format, and does not rename by default.
    #[test]
    fn test_reflush_releases_rewrites_tags() {
        const PRODUCER: &str = "----:com.apple.iTunes:PRODUCER";
        let (library, release_dir, id) = single_release_library();
        let c = &library.config;
        let first = release_dir.join("01.m4a");

        // Tag a producer in a role-specific field, as an external tagger would. The cache update
        // reads it but leaves the tags of the file alone.
        RawTags::open(&first).set(PRODUCER, &["Teddy"]).save();
        update_cache(c, false, false).unwrap();
        assert_eq!(RawTags::read(&first, PRODUCER), Some(vec!["Teddy".to_owned()]));

        // After a reflush, the producer is encoded in the main artist tag and the role-specific
        // field is gone.
        reflush_releases(c, Some(std::slice::from_ref(&id)), None, None).unwrap();
        assert_eq!(RawTags::read(&first, PRODUCER), None);
        assert_eq!(
            RawTags::read(&first, "©ART"),
            Some(vec!["BLACKPINK produced by Teddy".to_owned()])
        );
        let expected_artists = ArtistMapping {
            producer: vec![Artist::new("Teddy")],
            ..main_artists(&["BLACKPINK"])
        };
        assert_eq!(AudioTags::from_file(&first).unwrap().trackartists, expected_artists);

        // And nothing was renamed.
        assert_eq!(m4a_names(&release_dir), ["01.m4a", "02.m4a"]);
        let release = Arc::new(get_release(c, &id).unwrap().unwrap());
        assert_eq!(release.source_path, release_dir);
        let tracks = get_tracks_of_release(c, &release).unwrap();
        let paths: Vec<&PathBuf> = tracks.iter().map(|t| &t.source_path).collect();
        assert_eq!(paths, [&first, &release_dir.join("02.m4a")]);
        assert_eq!(tracks[0].trackartists, expected_artists);
    }

    #[test]
    fn test_reflush_releases_rename_flag_and_nonexistent_release() {
        let (library, _, _) = single_release_library();
        let c = &library.config;
        let expected_dir = library.source_dir().join("BLACKPINK - 1990. I Love Blackpink [NEW]");

        // The argument overrides the configuration.
        let mut renaming = c.clone();
        renaming.rename_source_files = true;
        reflush_releases(&renaming, None, Some(false), None).unwrap();
        assert!(!expected_dir.exists());
        reflush_releases(c, None, Some(true), None).unwrap();
        assert!(expected_dir.join("01. Track 1.m4a").is_file());

        // A second reflush is a no-op for the paths.
        reflush_releases(c, None, Some(true), None).unwrap();
        assert!(expected_dir.join("01. Track 1.m4a").is_file());
        assert!(
            !library
                .source_dir()
                .join("BLACKPINK - 1990. I Love Blackpink [NEW] [2]")
                .exists()
        );

        assert!(matches!(
            reflush_releases(c, Some(&["lalala".to_owned()]), None, None),
            Err(ReleasesError::ReleaseDoesNotExist(_))
        ));
    }

    #[test]
    fn test_create_single_release() {
        use std::os::unix::fs::PermissionsExt;
        let (library, release_dir, _) = single_release_library();
        let c = &library.config;
        let cover = release_dir.join("cover.jpg");
        fs::write(&cover, "").unwrap();
        update_cache(c, false, false).unwrap();

        // The single of a read-only track is writable: its tags are rewritten.
        let track = release_dir.join("02.m4a");
        fs::set_permissions(&track, fs::Permissions::from_mode(0o444)).unwrap();
        create_single_release(c, &track, SingleReleaseType::Single, false).unwrap();
        // Nothing happened to the files that the single was created from.
        assert!(track.is_file());
        assert!(cover.is_file());
        // The track and the cover art were copied to the new release.
        let single_dir = library.source_dir().join("BLACKPINK - 1990. Track 2");
        assert!(single_dir.join("cover.jpg").is_file());
        let tags = AudioTags::from_file(&single_dir.join("01. Track 2.m4a")).unwrap();
        assert_eq!(tags.releasetitle.as_deref(), Some("Track 2"));
        assert_eq!(tags.tracknumber.as_deref(), Some("1"));
        assert_eq!(tags.discnumber.as_deref(), Some("1"));
        assert_eq!(tags.releasetype, "single");
        assert_eq!(tags.releaseartists, tags.trackartists);

        // A trailing space of the title is not part of the paths.
        let (library, release_dir, _) = single_release_library();
        let mut tags = AudioTags::from_file(&release_dir.join("02.m4a")).unwrap();
        tags.tracktitle = Some("Trailing Space ".to_owned());
        tags.flush(false, true).unwrap();
        update_cache(&library.config, false, false).unwrap();
        create_single_release(
            &library.config,
            &release_dir.join("02.m4a"),
            SingleReleaseType::Single,
            false,
        )
        .unwrap();
        let single_dir = library.source_dir().join("BLACKPINK - 1990. Trailing Space");
        assert!(single_dir.join("01. Trailing Space.m4a").is_file());
    }

    #[test]
    fn test_create_single_release_update_references() {
        // Each case is the track of the playlist, and whether it is the track that the single is
        // created from.
        for extracted in [true, false] {
            let (library, release_dir, _) = single_release_library();
            let c = &library.config;
            let track_path = release_dir.join("02.m4a");
            let old_track_id = if extracted {
                AudioTags::from_file(&track_path).unwrap().id.unwrap()
            } else {
                "some-other-uuid".to_owned()
            };
            let playlists_dir = library.source_dir().join("!playlists");
            fs::create_dir_all(&playlists_dir).unwrap();
            let playlist = playlists_dir.join("Test Playlist.toml");
            fs::write(
                &playlist,
                format!("[[tracks]]\nuuid = \"{old_track_id}\"\ndescription_meta = \"test track\"\n"),
            )
            .unwrap();
            update_cache(c, false, false).unwrap();

            create_single_release(c, &track_path, SingleReleaseType::Single, true).unwrap();
            let data: toml::Table = fs::read_to_string(&playlist).unwrap().parse().unwrap();
            let tracks = data["tracks"].as_array().unwrap();
            assert_eq!(tracks.len(), 1);
            let uuid = tracks[0]["uuid"].as_str().unwrap();
            if extracted {
                // The playlist now refers to the track of the single.
                assert_ne!(uuid, old_track_id);
                let single = library.source_dir().join("BLACKPINK - 1990. Track 2/01. Track 2.m4a");
                assert_eq!(AudioTags::from_file(&single).unwrap().id.as_deref(), Some(uuid));
            } else {
                // A playlist of other tracks is left alone.
                assert_eq!(uuid, "some-other-uuid");
            }
        }
    }

    #[test]
    fn test_run_actions_on_release() {
        let library = TestLibrary::new();
        let action = Action::parse("tracktitle/replace:Bop", None, None).unwrap();
        run_actions_on_release(&library.config, "ilovecarly", &[action], &mut ExecuteOptions::default()).unwrap();
        for tags in library.tags("Test Release 2") {
            assert_eq!(tags.tracktitle.as_deref(), Some("Bop"));
        }
    }

    fn ids(releases: std::result::Result<Vec<Release>, RulesError>) -> Vec<String> {
        let mut ids: Vec<String> = releases.unwrap().into_iter().map(|r| r.id).collect();
        ids.sort();
        ids
    }

    /// The IDs of the releases that the matcher matches, with the loose tracks.
    fn find(c: &Config, matcher: &str) -> Vec<String> {
        ids(find_releases_matching_rule(
            c,
            &Matcher::parse(matcher, "matcher").unwrap(),
            true,
        ))
    }

    /// The IDs of the releases that have a track which the matcher matches.
    fn find_by_track(c: &Config, matcher: &str) -> Vec<String> {
        ids(find_releases_with_matching_track(
            c,
            &Matcher::parse(matcher, "matcher").unwrap(),
        ))
    }

    fn rejects_track_tag(c: &Config, matcher: &str) -> bool {
        let matcher = Matcher::parse(matcher, "matcher").unwrap();
        matches!(
            find_releases_matching_rule(c, &matcher, true),
            Err(RulesError::TrackTagNotAllowed(_))
        )
    }

    /// Every release but the given ones.
    fn all_but(everything: &[String], excluded: &[&str]) -> Vec<String> {
        everything
            .iter()
            .filter(|id| !excluded.contains(&id.as_str()))
            .cloned()
            .collect()
    }

    #[test]
    fn test_find_releases_matching_rule() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        for (matcher, expected) in [
            ("'releasetitle:Release 2'", &["r2"][..]),
            ("'artist:^Techno Man$'", &["r1"]),
            ("'artist:Techno Man'", &["r1"]),
            ("'genre:^Deep House$'", &["r1"]),
            ("'genre:Deep House'", &["r1"]),
            ("descriptor:^Wet$", &["r2"]),
            ("descriptor:Wet", &["r2"]),
            ("'label:^Native State$'", &["r2"]),
            ("'label:Native State'", &["r2"]),
            // Strict matchers respect case insensitivity, and do not treat an empty needle as no
            // filter.
            ("'label:^native state$:i'", &["r2"]),
            ("'label:^native state$'", &[]),
            ("label:^$", &[]),
            // An empty value matches the releases that do not have the tag.
            ("media:^$", &["r1", "r3", "r4"]),
            ("artist:x", &[]),
        ] {
            assert_eq!(find(c, matcher), expected, "{matcher}");
        }

        // Case insensitive strict matchers also match child genres and aliases, like the case
        // sensitive ones do.
        let mut aliased = c.clone();
        aliased.artist_aliases_map = IndexMap::from([("Abakus".to_owned(), vec!["Techno Man".to_owned()])]);
        aliased.label_aliases_map = IndexMap::from([("Group".to_owned(), vec!["Native State".to_owned()])]);
        for (matcher, expected) in [
            ("genre:^electronic$", "r1"),
            ("artist:^abakus$", "r1"),
            ("releaseartist:^abakus$", "r1"),
            ("label:^group$", "r2"),
        ] {
            assert!(find(&aliased, matcher).is_empty(), "{matcher}");
            assert_eq!(find(&aliased, &format!("{matcher}:i")), [expected], "{matcher}");
        }

        // Track tags are rejected, whether or not the artist exists.
        for matcher in [
            "tracktitle:x",
            "trackartist:x",
            "'trackartist:^techno man$:i'",
            "'trackartist:^lalala$:i'",
        ] {
            assert!(rejects_track_tag(c, matcher), "{matcher}");
        }
    }

    #[test]
    fn test_find_releases_matching_rule_boolean_expression() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let everything = ids(list_releases(c, None, true).map_err(RulesError::Cache));
        let (a, g, d) = ("'artist:^Techno Man$'", "'genre:Deep House'", "descriptor:^Wet$");
        let cases: Vec<(String, Vec<String>)> = vec![
            (a.to_owned(), all_but(&everything, &["r2", "r3", "r4"])),
            (d.to_owned(), vec!["r2".to_owned()]),
            (format!("{a} or {d}"), vec!["r1".to_owned(), "r2".to_owned()]),
            (format!("{a} and {d}"), vec![]),
            (format!("{a} and {g}"), vec!["r1".to_owned()]),
            (format!("not {a}"), all_but(&everything, &["r1"])),
            (format!("not ({a} or {d})"), all_but(&everything, &["r1", "r2"])),
            (format!("not not {d}"), vec!["r2".to_owned()]),
            (format!("not not not {d}"), all_but(&everything, &["r2"])),
            // De Morgan: negating a group is the same as negating its matchers and swapping the
            // operator.
            (format!("not ({a} and {g})"), all_but(&everything, &["r1"])),
            (format!("not {a} or not {g}"), all_but(&everything, &["r1"])),
            (format!("not ({a} and {d})"), everything.clone()),
            (format!("not {a} and not {d}"), all_but(&everything, &["r1", "r2"])),
            (format!("not (not {a} or not {g})"), vec!["r1".to_owned()]),
            (
                format!("not (not {a} and not {d})"),
                vec!["r1".to_owned(), "r2".to_owned()],
            ),
            // A contradiction matches nothing and a tautology matches everything.
            (format!("{d} and not {d}"), vec![]),
            (format!("{d} or not {d}"), everything.clone()),
            (
                format!("releasetitle:Release and not {d}"),
                all_but(&find(c, "releasetitle:Release"), &["r2"]),
            ),
            ("disctotal:^1$".to_owned(), everything.clone()),
            ("not disctotal:^1$".to_owned(), vec![]),
        ];
        for (matcher, expected) in &cases {
            assert_eq!(&find(c, matcher), expected, "{matcher}");
        }
        assert_eq!(find(c, a), ["r1"]);
        let negated = Matcher::parse("not releasetitle:lalala", "matcher").unwrap();
        assert_eq!(
            ids(find_releases_matching_rule(c, &negated, false)),
            ids(list_releases(c, None, false).map_err(RulesError::Cache))
        );

        // Track tags are rejected anywhere in the expression.
        assert!(rejects_track_tag(c, "descriptor:^Wet$ or not tracktitle:x"));
        // Unless the search is for the releases with a matching track.
        assert_eq!(
            find_by_track(c, "descriptor:^Wet$ or 'tracktitle:^Track 2$'"),
            ["r1", "r2"]
        );
        let neither = all_but(&everything, &["r1", "r2"]);
        assert_eq!(find_by_track(c, "not descriptor:^Wet$ and not genre:House"), neither);
        assert_eq!(find_by_track(c, "not (descriptor:^Wet$ or genre:House)"), neither);
        // A release is found if any of its tracks match, so a negated track matcher excludes a
        // release only if all of its tracks match the negated matcher.
        assert_eq!(find_by_track(c, "not 'tracktitle:^Track 2$'"), everything);
        assert!(!find_by_track(c, "not tracktitle:Track").contains(&"r1".to_owned()));
    }

    #[test]
    fn test_find_releases_with_matching_track() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        for (matcher, expected) in [
            // A single matching track is enough.
            ("'tracktitle:^Track 2$'", &["r1"][..]),
            ("trackartist[guest]:Conductor", &["r2"]),
            ("tracktitle:lalala", &[]),
            // Release tags, also when they are mixed with track tags.
            ("genre:^Techno$", &["r1"]),
            ("releasetitle,tracktitle:2", &["r1", "r2"]),
            // Collages and playlists, also when they are mixed with other tags.
            ("'collage:^Rose Gold$'", &["r1", "r2"]),
            ("'collage:^Ruby Red$'", &[]),
            ("collage:^Rose$", &[]),
            ("collage:^$", &[]),
            ("'playlist:^Lala Lisa$'", &["r1", "r2"]),
            ("playlist:lala:i", &["r1", "r2"]),
            ("collage,catalognumber:^DG-002$", &["r3", "r4"]),
            ("collage,releasetitle:R", &["r1", "r2", "r3", "r4"]),
            // Loose tracks are included.
            ("tracknumber:^01$", &["r1", "r2", "r3", "r4"]),
        ] {
            assert_eq!(find_by_track(c, matcher), expected, "{matcher}");
        }
    }

    #[test]
    fn test_list_tag_entities_of_releases() {
        let library = TestLibrary::seeded();
        let aliases = |pairs: &[(&str, &str)]| -> IndexMap<String, Vec<String>> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), vec![(*value).to_owned()]))
                .collect()
        };
        let mut c = library.config.clone();
        c.artist_aliases_map = aliases(&[("Abakus", "Techno Man")]);
        c.artist_aliases_parents_map = aliases(&[("Techno Man", "Abakus")]);
        c.label_aliases_map = aliases(&[("Group", "Silk"), ("Silk", "Silk Music")]);
        c.label_aliases_parents_map = aliases(&[("Silk Music", "Silk"), ("Silk", "Group")]);
        let r1 = vec![get_release(&c, "r1").unwrap().unwrap()];
        let set = |names: &[&str]| -> HashSet<String> { names.iter().map(|n| (*n).to_owned()).collect() };

        assert_eq!(
            list_tag_entities_of_releases(&c, TagEntity::Artist, &r1),
            set(&["Techno Man", "Bass Man", "Abakus"])
        );
        assert_eq!(
            list_tag_entities_of_releases(&c, TagEntity::Descriptor, &r1),
            set(&["Warm", "Hot"])
        );
        assert_eq!(
            list_tag_entities_of_releases(&c, TagEntity::Label, &r1),
            set(&["Silk Music", "Silk", "Group"])
        );
        let genres = list_tag_entities_of_releases(&c, TagEntity::Genre, &r1);
        assert!(genres.is_superset(&set(&[
            "Techno",
            "Deep House",
            "House",
            "Electronic",
            "Rominimal",
            "Ambient"
        ])));
        assert!(!genres.contains("Modern Classical"));
        // Every listed genre finds the release again.
        for genre in &genres {
            let matcher = MatcherExpression::Matcher(Matcher {
                tags: vec![Tag::Genre],
                pattern: Pattern {
                    needle: genre.clone(),
                    strict_start: true,
                    strict_end: true,
                    case_insensitive: false,
                },
            });
            let found = ids(find_releases_matching_rule(&c, &matcher, true));
            assert!(found.contains(&"r1".to_owned()), "{genre}");
        }
        assert!(list_tag_entities_of_releases(&c, TagEntity::Artist, &[]).is_empty());
    }

    /// The edits of a date that accepts a range, on the first test release.
    struct DateEdit<'a> {
        library: &'a TestLibrary,
        id: String,
        /// The key of the date in the edited TOML.
        key: &'static str,
        /// The MP4 atom of the date.
        atom: &'static str,
        read: fn(&AudioTags) -> Option<MusicDateOrRange>,
        cached: fn(&Release) -> Option<MusicDateOrRange>,
    }

    impl DateEdit<'_> {
        /// The date as the edited TOML shows it.
        fn shown(&self) -> String {
            let toml = serialize_release_metadata(&self.library.config, &self.id, None).unwrap();
            let data: toml::Table = toml.parse().unwrap();
            data[self.key].as_str().unwrap().to_owned()
        }

        /// Replace the line of the date in the edited TOML, and apply the edit.
        fn replace(&self, line: &str) {
            let c = &self.library.config;
            let toml = serialize_release_metadata(c, &self.id, None).unwrap();
            let current = format!("{} = \"{}\"", self.key, self.shown());
            assert_eq!(toml.matches(&current).count(), 1);
            upsert_release_metadata(c, &self.id, &toml.replace(&current, line), None, None).unwrap();
        }

        /// Set the date in an edit, and return the date that the next edit shows.
        fn edit(&self, value: &str) -> String {
            self.replace(&format!("{} = \"{value}\"", self.key));
            self.shown()
        }

        /// The date in the cache and in the tags of both tracks.
        fn read_everywhere(&self) -> Vec<Option<MusicDateOrRange>> {
            let release = get_release(&self.library.config, &self.id).unwrap().unwrap();
            let mut dates = vec![(self.cached)(&release)];
            dates.extend(self.library.tags("Test Release 1").iter().map(self.read));
            dates
        }

        fn raw(&self) -> Vec<Option<Vec<String>>> {
            ["01.m4a", "02.m4a"]
                .iter()
                .map(|track| {
                    let path = self.library.source_dir().join("Test Release 1").join(track);
                    RawTags::read(&path, self.atom)
                })
                .collect()
        }

        /// Walk the date through the edits that both dates share. The range of years
        /// `first`-`last` is set, and its end is changed to `moved`. The date ends unset.
        fn check(&self, first: i32, last: i32, moved: i32) {
            let date = |year: i32, month: Option<u8>, day: Option<u8>| MusicDate::new(year, month, day);
            let range = |start: MusicDate, end: MusicDate| Some(MusicDateOrRange::Range(MusicDateRange { start, end }));
            let single = |year: i32| Some(MusicDateOrRange::Date(date(year, None, None)));
            let everywhere = |value: Option<MusicDateOrRange>| vec![value; 3];
            assert_eq!(self.shown(), "");

            // A range is written to every track and to the cache, and shows up in the next edit.
            let span = format!("{first}-{last}");
            assert_eq!(self.edit(&span), span);
            assert_eq!(
                self.read_everywhere(),
                everywhere(range(date(first, None, None), date(last, None, None)))
            );
            // The range is normalized into its canonical format.
            assert_eq!(
                self.edit(&format!("{first} \u{2013} {moved}")),
                format!("{first}-{moved}")
            );
            assert_eq!(
                self.read_everywhere(),
                everywhere(range(date(first, None, None), date(moved, None, None)))
            );
            let full = format!("{first}-03-01/{last}");
            assert_eq!(self.edit(&full), full);
            assert_eq!(
                self.read_everywhere(),
                everywhere(range(date(first, Some(3), Some(1)), date(last, None, None)))
            );

            // A range can be narrowed back to a date, and cleared.
            assert_eq!(self.edit(&last.to_string()), last.to_string());
            assert_eq!(self.read_everywhere(), everywhere(single(last)));
            assert_eq!(self.edit(&span), span);
            // A year does not need to be quoted.
            self.replace(&format!("{} = {moved}", self.key));
            assert_eq!(self.read_everywhere(), everywhere(single(moved)));
            assert_eq!(self.edit(""), "");
            assert_eq!(self.read_everywhere(), everywhere(None));
            // The cleared date leaves no tag behind in the files.
            assert_eq!(self.raw(), [None, None]);
        }
    }

    #[test]
    fn test_edit_release_compositiondate_range() {
        let library = TestLibrary::new();
        let edit = DateEdit {
            library: &library,
            id: library.release_id("Test Release 1"),
            key: "compositiondate",
            atom: "----:net.sunsetglow.rose:COMPOSITIONDATE",
            read: |tags| tags.compositiondate,
            cached: |release| release.compositiondate,
        };
        edit.check(1804, 1808, 1810);
    }

    #[test]
    fn test_edit_release_recordingdate() {
        let library = TestLibrary::new();
        let c = &library.config;
        let edit = DateEdit {
            library: &library,
            id: library.release_id("Test Release 1"),
            key: "recordingdate",
            atom: "----:net.sunsetglow.rose:RECORDINGDATE",
            read: |tags| tags.recordingdate,
            cached: |release| release.recordingdate,
        };
        edit.check(1955, 1959, 1961);

        // A recording date that another tagger wrote in a format that we cannot read is not shown
        // in the edit, and is left in the files when the edit changes something else.
        for tags in library.tags("Test Release 1") {
            RawTags::open(&tags.path).set(edit.atom, &["June 1955"]).save();
        }
        update_cache(c, false, false).unwrap();
        assert_eq!(edit.shown(), "");
        let toml = serialize_release_metadata(c, &edit.id, None).unwrap();
        assert_eq!(toml.matches("title = \"I Love Blackpink\"").count(), 1);
        let changed = toml.replace("title = \"I Love Blackpink\"", "title = \"Changed\"");
        upsert_release_metadata(c, &edit.id, &changed, None, None).unwrap();
        let unreadable = Some(vec!["June 1955".to_owned()]);
        assert_eq!(edit.raw(), [unreadable.clone(), unreadable]);
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.releasetitle.as_deref(), Some("Changed"));
        }
        assert_eq!(edit.read_everywhere(), [None, None, None]);

        // Setting the recording date in the edit replaces it.
        let week = "1955-06-10/1955-06-16";
        assert_eq!(edit.edit(week), week);
        let range = Some(MusicDateOrRange::Range(MusicDateRange {
            start: MusicDate::new(1955, Some(6), Some(10)),
            end: MusicDate::new(1955, Some(6), Some(16)),
        }));
        assert_eq!(edit.read_everywhere(), [range, range, range]);
        let written = Some(vec![week.to_owned()]);
        assert_eq!(edit.raw(), [written.clone(), written]);

        // The composition date is a separate field.
        let toml: toml::Table = serialize_release_metadata(c, &edit.id, None).unwrap().parse().unwrap();
        assert_eq!(toml["compositiondate"].as_str(), Some(""));
    }
}
