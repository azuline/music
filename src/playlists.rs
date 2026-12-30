//! The playlists module provides functions for interacting with playlists.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use log::{debug, info};
use toml::{Table, Value};

use crate::cache::{
    CacheError, get_track, get_track_logtext, make_track_logtext, update_cache_evict_nonexistent_playlists,
    update_cache_for_playlists, write_lock,
};
use crate::collages::{entries, entry_str, list_adjacent_files, make_entry, read_toml, rename_adjacent_files};
use crate::common::{find_normalized_path, is_adjacent_file, strip, toml_dumps};
use crate::config::Config;
use crate::releases::send2trash;
use crate::templates::artistsfmt;

#[derive(Debug)]
pub enum PlaylistsError {
    DescriptionMismatch(String),
    PlaylistModifiedDuringEdit(String),
    PlaylistDoesNotExist(String),
    PlaylistAlreadyExists(String),
    TrackDoesNotExist(String),
    InvalidCoverArtFile(String),
    Cache(CacheError),
}

impl fmt::Display for PlaylistsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DescriptionMismatch(m)
            | Self::PlaylistModifiedDuringEdit(m)
            | Self::PlaylistDoesNotExist(m)
            | Self::PlaylistAlreadyExists(m)
            | Self::TrackDoesNotExist(m)
            | Self::InvalidCoverArtFile(m) => f.write_str(m),
            Self::Cache(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PlaylistsError {}

impl<E: Into<CacheError>> From<E> for PlaylistsError {
    fn from(e: E) -> Self {
        Self::Cache(e.into())
    }
}

type Result<T> = std::result::Result<T, PlaylistsError>;

fn does_not_exist(name: &str) -> PlaylistsError {
    PlaylistsError::PlaylistDoesNotExist(format!("Playlist {name} does not exist"))
}

fn already_exists(name: &str) -> PlaylistsError {
    PlaylistsError::PlaylistAlreadyExists(format!("Playlist {name} already exists"))
}

fn track_does_not_exist(track_id: &str) -> PlaylistsError {
    PlaylistsError::TrackDoesNotExist(format!("Track {track_id} does not exist"))
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|x| (*x).to_string()).collect()
}

fn existing_playlist_path(c: &Config, name: &str) -> Result<PathBuf> {
    let path = playlist_path(c, name);
    if !path.exists() {
        return Err(does_not_exist(name));
    }
    Ok(path)
}

pub fn create_playlist(c: &Config, name: &str) -> Result<()> {
    fs::create_dir_all(c.music_source_dir.join("!playlists"))?;
    let path = playlist_path(c, name);
    let _lock = write_lock(c)?;
    if path.exists() {
        return Err(already_exists(name));
    }
    fs::File::create(&path)?;
    info!("Created playlist {name} in source directory");
    update_cache_for_playlists(c, Some(&names(&[name])), true)?;
    Ok(())
}

pub fn delete_playlist(c: &Config, name: &str) -> Result<()> {
    let path = playlist_path(c, name);
    let _lock = write_lock(c)?;
    if !path.exists() {
        return Err(does_not_exist(name));
    }
    send2trash(&path)?;
    info!("Deleted playlist {name} from source directory");
    // Another file may have the same name in a different Unicode form. If so, it takes over the name.
    update_cache_for_playlists(c, Some(&names(&[name])), true)?;
    update_cache_evict_nonexistent_playlists(c)?;
    Ok(())
}

pub fn rename_playlist(c: &Config, old_name: &str, new_name: &str) -> Result<()> {
    let old_path = playlist_path(c, old_name);
    let new_path = playlist_path(c, new_name);
    let _lock = write_lock(c)?;
    if !old_path.exists() {
        return Err(does_not_exist(old_name));
    }
    if new_path.exists() {
        return Err(already_exists(new_name));
    }
    let adjacent_files = list_adjacent_files(&old_path)?;
    fs::rename(&old_path, &new_path)?;
    // And also rename all files with the same stem (e.g. cover arts).
    rename_adjacent_files(&adjacent_files, &new_path, "playlist")?;
    info!("Renamed playlist {old_name} to {new_name}");
    update_cache_for_playlists(c, Some(&names(&[old_name, new_name])), true)?;
    update_cache_evict_nonexistent_playlists(c)?;
    Ok(())
}

pub fn remove_track_from_playlist(c: &Config, playlist_name: &str, track_id: &str) -> Result<()> {
    let track_logtext = get_track_logtext(c, track_id)?
        .filter(|x| !x.is_empty())
        .ok_or_else(|| track_does_not_exist(track_id))?;
    let path = existing_playlist_path(c, playlist_name)?;
    let _lock = write_lock(c)?;
    let mut data = read_toml(&path)?;
    let old_tracks = entries(&data, "tracks");
    let new_tracks: Vec<Value> = old_tracks
        .iter()
        .filter(|r| entry_str(r, "uuid") != track_id)
        .cloned()
        .map(Value::Table)
        .collect();
    if old_tracks.len() == new_tracks.len() {
        info!("No-Op: Track {track_logtext} not in playlist {playlist_name}");
        return Ok(());
    }
    data.insert("tracks".to_string(), Value::Array(new_tracks));
    fs::write(&path, toml_dumps(&data))?;
    info!("Removed track {track_logtext} from playlist {playlist_name}");
    update_cache_for_playlists(c, Some(&names(&[playlist_name])), true)?;
    Ok(())
}

pub fn add_track_to_playlist(c: &Config, playlist_name: &str, track_id: &str) -> Result<()> {
    let track = get_track(c, track_id)?.ok_or_else(|| track_does_not_exist(track_id))?;
    let path = existing_playlist_path(c, playlist_name)?;
    let suffix = track
        .source_path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let track_logtext = make_track_logtext(
        &track.tracktitle,
        &track.trackartists,
        track.release.releasedate,
        &suffix,
    );
    let _lock = write_lock(c)?;
    let mut data = read_toml(&path)?;
    let mut tracks: Vec<Value> = entries(&data, "tracks").into_iter().map(Value::Table).collect();
    // Check to see if track is already in the playlist. If so, no op. We don't support
    // duplicate playlist entries.
    if tracks
        .iter()
        .any(|r| r.as_table().is_some_and(|r| entry_str(r, "uuid") == track_id))
    {
        info!("No-Op: Track {track_logtext} already in playlist {playlist_name}");
        return Ok(());
    }

    let desc = format!("{} - {}", artistsfmt(&track.trackartists, &[]), track.tracktitle);
    tracks.push(make_entry(track_id, &desc));
    data.insert("tracks".to_string(), Value::Array(tracks));
    fs::write(&path, toml_dumps(&data))?;
    info!("Added track {track_logtext} to playlist {playlist_name}");
    update_cache_for_playlists(c, Some(&names(&[playlist_name])), true)?;
    Ok(())
}

/// The lines that a playlist's tracks are edited as, and the track ID of each line.
fn playlist_line_mapping(raw_tracks: &[Table]) -> (Vec<String>, HashMap<String, String>) {
    // Because tracks are not globally unique, we append the UUID if there are any conflicts as a
    // discriminator.
    let mut line_occurrences: HashMap<&str, usize> = HashMap::new();
    for r in raw_tracks {
        *line_occurrences.entry(entry_str(r, "description_meta")).or_default() += 1;
    }
    let mut lines = vec![];
    let mut uuid_mapping = HashMap::new();
    for r in raw_tracks {
        let (description, uuid) = (entry_str(r, "description_meta"), entry_str(r, "uuid"));
        let line = if line_occurrences[description] > 1 {
            format!("{description} [{uuid}]")
        } else {
            description.to_string()
        };
        uuid_mapping.insert(line.clone(), uuid.to_string());
        lines.push(line);
    }
    (lines, uuid_mapping)
}

/// Serialize a playlist's track list into a newline-delimited string of track descriptions,
/// suitable for editing. The frontend is responsible for presenting this to the user and passing
/// the edited result to `upsert_playlist`.
pub fn serialize_playlist(c: &Config, playlist_name: &str) -> Result<String> {
    let path = existing_playlist_path(c, playlist_name)?;
    let (lines, _) = playlist_line_mapping(&entries(&read_toml(&path)?, "tracks"));
    Ok(lines.join("\n"))
}

/// Apply an edited newline-delimited string of track descriptions (see `serialize_playlist`) to a
/// playlist, reordering/removing tracks to match.
///
/// `original_descriptions` are the descriptions that the edit started from. If provided, the edit
/// fails when the playlist no longer serializes to them, instead of undoing the changes that were
/// made to the playlist while it was being edited.
pub fn upsert_playlist(
    c: &Config,
    playlist_name: &str,
    edited_descriptions: &str,
    original_descriptions: Option<&str>,
) -> Result<()> {
    let path = existing_playlist_path(c, playlist_name)?;
    let _lock = write_lock(c)?;
    let mut data = read_toml(&path)?;
    let (lines, uuid_mapping) = playlist_line_mapping(&entries(&data, "tracks"));
    if original_descriptions.is_some_and(|original| original != lines.join("\n")) {
        return Err(PlaylistsError::PlaylistModifiedDuringEdit(format!(
            "Playlist {playlist_name} was modified while it was being edited. Please redo the edit."
        )));
    }

    let mut edited_tracks = vec![];
    for desc in strip(edited_descriptions).split('\n') {
        let Some(uuid) = uuid_mapping.get(desc) else {
            return Err(PlaylistsError::DescriptionMismatch(format!(
                "Track {desc} does not match a known track in the playlist. Was the line edited?"
            )));
        };
        edited_tracks.push(make_entry(uuid, desc));
    }
    data.insert("tracks".to_string(), Value::Array(edited_tracks));
    fs::write(&path, toml_dumps(&data))?;
    info!("Edited playlist {playlist_name} from EDITOR");
    update_cache_for_playlists(c, Some(&names(&[playlist_name])), true)?;
    Ok(())
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Delete the cover arts of a playlist. Returns whether there were any.
fn delete_cover_arts(c: &Config, path: &Path) -> Result<bool> {
    let mut found = false;
    for entry in fs::read_dir(c.music_source_dir.join("!playlists"))? {
        let f = entry?.path();
        let ext = f.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if is_adjacent_file(&f, path) && c.valid_art_exts.contains(&ext) {
            debug!("Deleting existing cover art {} in playlists", file_name(&f));
            fs::remove_file(&f)?;
            found = true;
        }
    }
    Ok(found)
}

/// This function removes all potential cover arts for the playlist, and then copies the file
/// file located at the passed in path to be the playlist's art file.
pub fn set_playlist_cover_art(c: &Config, playlist_name: &str, new_cover_art_path: &Path) -> Result<()> {
    let name = file_name(new_cover_art_path);
    let ext = new_cover_art_path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if !c.valid_art_exts.contains(&ext) {
        return Err(PlaylistsError::InvalidCoverArtFile(format!(
            "File {name}'s extension is not supported for cover images: \
             To change this, please read the configuration documentation"
        )));
    }

    let path = existing_playlist_path(c, playlist_name)?;
    delete_cover_arts(c, &path)?;
    crate::common::copyfile(new_cover_art_path, &path.with_extension(&ext))?;
    info!("Set the cover of playlist {playlist_name} to {name}");
    update_cache_for_playlists(c, Some(&names(&[playlist_name])), false)?;
    Ok(())
}

/// This function removes all potential cover arts for the playlist.
pub fn delete_playlist_cover_art(c: &Config, playlist_name: &str) -> Result<()> {
    let path = existing_playlist_path(c, playlist_name)?;
    if delete_cover_arts(c, &path)? {
        info!("Deleted cover arts of playlist {playlist_name}");
    } else {
        info!("No-Op: No cover arts found for playlist {playlist_name}");
    }
    update_cache_for_playlists(c, Some(&names(&[playlist_name])), false)?;
    Ok(())
}

pub fn playlist_path(c: &Config, name: &str) -> PathBuf {
    find_normalized_path(&c.music_source_dir.join("!playlists").join(format!("{name}.toml")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{connect, get_playlist, get_playlist_tracks, list_playlists, update_cache};
    use crate::testing::{TestLibrary, copy_dir, testdata};

    /// The IDs of the tracks of a playlist in the read cache, in order.
    fn cached_track_ids(c: &Config, playlist: &str) -> Vec<String> {
        let conn = connect(c).unwrap();
        let mut stmt = conn
            .prepare("SELECT track_id FROM playlists_tracks WHERE playlist_name = ?1 ORDER BY position")
            .unwrap();
        stmt.query_map([playlist], |row| row.get(0))
            .unwrap()
            .map(|x| x.unwrap())
            .collect()
    }

    /// The IDs of the tracks in the file of a playlist, in order.
    fn file_track_ids(c: &Config, playlist: &str) -> Vec<String> {
        entries(&read_toml(&playlist_path(c, playlist)).unwrap(), "tracks")
            .iter()
            .map(|t| entry_str(t, "uuid").to_string())
            .collect()
    }

    /// The IDs of the tracks of a playlist that are in the library, in order.
    fn present_track_ids(c: &Config, playlist: &str) -> Vec<String> {
        get_playlist_tracks(c, playlist)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    fn playlist_is_cached(c: &Config, playlist: &str) -> bool {
        get_playlist(c, playlist).unwrap().is_some()
    }

    fn cover_path(c: &Config, playlist: &str) -> Option<PathBuf> {
        get_playlist(c, playlist).unwrap().unwrap().cover_path
    }

    /// The names of the files of a directory, sorted.
    fn filenames(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_remove_track_from_playlist() {
        let library = TestLibrary::new();
        let c = &library.config;
        remove_track_from_playlist(c, "Lala Lisa", "iloveloona").unwrap();
        assert_eq!(file_track_ids(c, "Lala Lisa"), ["ilovetwice"]);
        assert_eq!(cached_track_ids(c, "Lala Lisa"), ["ilovetwice"]);
    }

    #[test]
    fn test_playlist_lifecycle() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filepath = library.source_dir().join("!playlists/You & Me.toml");

        // Create playlist.
        assert!(!filepath.exists());
        create_playlist(c, "You & Me").unwrap();
        assert!(filepath.is_file());
        assert!(playlist_is_cached(c, "You & Me"));

        // Add one track.
        add_track_to_playlist(c, "You & Me", "iloveloona").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["iloveloona"]);
        assert_eq!(cached_track_ids(c, "You & Me"), ["iloveloona"]);

        // Add another track.
        add_track_to_playlist(c, "You & Me", "ilovetwice").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["iloveloona", "ilovetwice"]);
        assert_eq!(cached_track_ids(c, "You & Me"), ["iloveloona", "ilovetwice"]);

        // Delete one track.
        remove_track_from_playlist(c, "You & Me", "ilovetwice").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["iloveloona"]);
        assert_eq!(cached_track_ids(c, "You & Me"), ["iloveloona"]);

        // And delete the playlist.
        delete_playlist(c, "You & Me").unwrap();
        assert!(!filepath.exists());
        assert!(!playlist_is_cached(c, "You & Me"));
    }

    #[test]
    fn test_playlist_errors() {
        let library = TestLibrary::new();
        let c = &library.config;
        let source = library.source_dir();
        assert!(matches!(
            create_playlist(c, "Lala Lisa"),
            Err(PlaylistsError::PlaylistAlreadyExists(_))
        ));
        assert!(matches!(
            add_track_to_playlist(c, "Lala Lisa", "nope"),
            Err(PlaylistsError::TrackDoesNotExist(_))
        ));
        assert!(matches!(
            add_track_to_playlist(c, "Nope", "iloveloona"),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));
        assert!(matches!(
            remove_track_from_playlist(c, "Nope", "iloveloona"),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));
        assert!(matches!(
            upsert_playlist(c, "Lala Lisa", "Not a track", None),
            Err(PlaylistsError::DescriptionMismatch(_))
        ));
        create_playlist(c, "Other").unwrap();
        assert!(matches!(
            rename_playlist(c, "Lala Lisa", "Other"),
            Err(PlaylistsError::PlaylistAlreadyExists(_))
        ));
        assert!(matches!(
            rename_playlist(c, "Nope", "Another"),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));
        assert!(matches!(
            delete_playlist(c, "Nope"),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));
        fs::write(source.join("art.txt"), "txt").unwrap();
        assert!(matches!(
            set_playlist_cover_art(c, "Lala Lisa", &source.join("art.txt")),
            Err(PlaylistsError::InvalidCoverArtFile(_))
        ));
        // None of the failures changed the library.
        assert_eq!(list_playlists(c).unwrap(), ["Lala Lisa", "Other"]);
        assert_eq!(file_track_ids(c, "Lala Lisa"), ["iloveloona", "ilovetwice"]);
        assert_eq!(cached_track_ids(c, "Lala Lisa"), ["iloveloona", "ilovetwice"]);
        assert_eq!(
            cover_path(c, "Lala Lisa"),
            Some(source.join("!playlists/Lala Lisa.jpg"))
        );
    }

    #[test]
    fn test_playlist_add_duplicate() {
        let library = TestLibrary::new();
        let c = &library.config;
        create_playlist(c, "You & Me").unwrap();
        add_track_to_playlist(c, "You & Me", "ilovetwice").unwrap();
        add_track_to_playlist(c, "You & Me", "ilovetwice").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["ilovetwice"]);
        assert_eq!(cached_track_ids(c, "You & Me"), ["ilovetwice"]);
    }

    #[test]
    fn test_rename_playlist() {
        let library = TestLibrary::new();
        let c = &library.config;
        let playlists = library.source_dir().join("!playlists");
        // The files that are adjacent to the playlist are renamed with it, such as its cover art.
        assert_eq!(filenames(&playlists), ["Lala Lisa.jpg", "Lala Lisa.toml"]);

        rename_playlist(c, "Lala Lisa", "Turtle Rabbit").unwrap();
        assert_eq!(filenames(&playlists), ["Turtle Rabbit.jpg", "Turtle Rabbit.toml"]);
        assert!(!playlist_is_cached(c, "Lala Lisa"));
        assert_eq!(
            cover_path(c, "Turtle Rabbit"),
            Some(playlists.join("Turtle Rabbit.jpg"))
        );
        assert_eq!(cached_track_ids(c, "Turtle Rabbit"), ["iloveloona", "ilovetwice"]);
    }

    #[test]
    fn test_edit_playlists_ordering() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_playlist(c, "Lala Lisa").unwrap();
        let reversed: Vec<&str> = original.split('\n').rev().collect();
        upsert_playlist(c, "Lala Lisa", &reversed.join("\n"), None).unwrap();
        assert_eq!(file_track_ids(c, "Lala Lisa"), ["ilovetwice", "iloveloona"]);
        assert_eq!(cached_track_ids(c, "Lala Lisa"), ["ilovetwice", "iloveloona"]);
    }

    #[test]
    fn test_edit_playlists_modified_during_edit() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_playlist(c, "Lala Lisa").unwrap();
        // A track is removed from the playlist while the edit is in progress.
        remove_track_from_playlist(c, "Lala Lisa", "iloveloona").unwrap();
        let edited = original.split('\n').next().unwrap();
        assert!(matches!(
            upsert_playlist(c, "Lala Lisa", edited, Some(&original)),
            Err(PlaylistsError::PlaylistModifiedDuringEdit(_))
        ));
        assert_eq!(file_track_ids(c, "Lala Lisa"), ["ilovetwice"]);
    }

    #[test]
    fn test_edit_playlists_remove_track() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_playlist(c, "Lala Lisa").unwrap();
        upsert_playlist(c, "Lala Lisa", original.split('\n').next().unwrap(), None).unwrap();
        assert_eq!(file_track_ids(c, "Lala Lisa"), ["iloveloona"]);
        assert_eq!(cached_track_ids(c, "Lala Lisa"), ["iloveloona"]);
    }

    /// Tracks with the same description are told apart by their IDs, which the descriptions end
    /// with. Two copies of a release in the library make such tracks.
    #[test]
    fn test_edit_playlists_duplicate_track_name() {
        let library = TestLibrary::empty();
        let c = &library.config;
        copy_dir(&testdata().join("Test Release 1"), &library.source_dir().join("a"));
        copy_dir(&testdata().join("Test Release 1"), &library.source_dir().join("b"));
        update_cache(c, false, false).unwrap();
        // The first track of each release.
        let track_ids: Vec<String> = ["a", "b"]
            .iter()
            .map(|d| library.tags(d)[0].id.clone().unwrap())
            .collect();

        create_playlist(c, "You & Me").unwrap();
        for id in &track_ids {
            add_track_to_playlist(c, "You & Me", id).unwrap();
        }
        let seen = serialize_playlist(c, "You & Me").unwrap();
        assert_eq!(
            seen,
            format!(
                "[1990-02-05] BLACKPINK - Track 1 [{}]\n[1990-02-05] BLACKPINK - Track 1 [{}]",
                track_ids[0], track_ids[1]
            )
        );

        let reversed: Vec<&str> = seen.split('\n').rev().collect();
        upsert_playlist(c, "You & Me", &reversed.join("\n"), None).unwrap();
        assert_eq!(
            file_track_ids(c, "You & Me"),
            [track_ids[1].clone(), track_ids[0].clone()]
        );
    }

    /// The lifecycle of the playlist remains unimpeded despite a missing track.
    #[test]
    fn test_playlist_handle_missing_track() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filepath = library.source_dir().join("!playlists/You & Me.toml");
        fs::write(
            &filepath,
            r#"[[tracks]]
uuid = "iloveloona"
description_meta = "lalala"
[[tracks]]
uuid = "ghost"
description_meta = "lalala {MISSING}"
missing = true
"#,
        )
        .unwrap();
        update_cache(c, false, false).unwrap();
        let ghost_is_missing = || {
            entries(&read_toml(&filepath).unwrap(), "tracks")
                .iter()
                .find(|t| entry_str(t, "uuid") == "ghost")
                .and_then(|t| t.get("missing"))
                .and_then(Value::as_bool)
        };

        // Adding another track works.
        add_track_to_playlist(c, "You & Me", "ilovetwice").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["iloveloona", "ghost", "ilovetwice"]);
        assert_eq!(ghost_is_missing(), Some(true));
        assert_eq!(cached_track_ids(c, "You & Me"), ["iloveloona", "ghost", "ilovetwice"]);
        // The missing track is not among the tracks of the playlist.
        assert_eq!(present_track_ids(c, "You & Me"), ["iloveloona", "ilovetwice"]);

        // Delete that track.
        remove_track_from_playlist(c, "You & Me", "ilovetwice").unwrap();
        assert_eq!(file_track_ids(c, "You & Me"), ["iloveloona", "ghost"]);
        assert_eq!(ghost_is_missing(), Some(true));
        assert_eq!(cached_track_ids(c, "You & Me"), ["iloveloona", "ghost"]);

        // And delete the playlist.
        delete_playlist(c, "You & Me").unwrap();
        assert!(!filepath.exists());
        assert!(!playlist_is_cached(c, "You & Me"));
    }

    #[test]
    fn test_set_playlist_cover_art() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let imagepath = library.dir().join("folder.png");
        fs::write(&imagepath, "lalala").unwrap();
        let playlists = library.source_dir().join("!playlists");
        copy_dir(&testdata().join("Playlist 1"), &playlists);
        for name in ["Lala Lisa.txt", "Turtle Rabbit.toml", "Turtle Rabbit.jpg"] {
            fs::write(playlists.join(name), "").unwrap();
        }
        update_cache(c, false, false).unwrap();
        assert_eq!(cover_path(c, "Lala Lisa"), Some(playlists.join("Lala Lisa.jpg")));

        // The new cover art replaces the cover art of the playlist, and nothing else.
        set_playlist_cover_art(c, "Lala Lisa", &imagepath).unwrap();
        assert_eq!(
            filenames(&playlists),
            [
                "Lala Lisa.png",
                "Lala Lisa.toml",
                "Lala Lisa.txt",
                "Turtle Rabbit.jpg",
                "Turtle Rabbit.toml"
            ]
        );
        assert_eq!(fs::read_to_string(playlists.join("Lala Lisa.png")).unwrap(), "lalala");
        assert_eq!(cover_path(c, "Lala Lisa"), Some(playlists.join("Lala Lisa.png")));
        assert_eq!(
            cover_path(c, "Turtle Rabbit"),
            Some(playlists.join("Turtle Rabbit.jpg"))
        );
    }

    #[test]
    fn test_remove_playlist_cover_art() {
        let library = TestLibrary::empty();
        let c = &library.config;
        let playlists = library.source_dir().join("!playlists");
        fs::create_dir(&playlists).unwrap();
        fs::write(playlists.join("Turtle Rabbit.toml"), "").unwrap();
        fs::write(playlists.join("Turtle Rabbit.jpg"), "").unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(
            cover_path(c, "Turtle Rabbit"),
            Some(playlists.join("Turtle Rabbit.jpg"))
        );

        delete_playlist_cover_art(c, "Turtle Rabbit").unwrap();
        assert_eq!(filenames(&playlists), ["Turtle Rabbit.toml"]);
        assert_eq!(cover_path(c, "Turtle Rabbit"), None);
        // Deleting the cover art of a playlist that has none does nothing.
        delete_playlist_cover_art(c, "Turtle Rabbit").unwrap();
        assert_eq!(filenames(&playlists), ["Turtle Rabbit.toml"]);
    }

    /// One of two playlists with the same normalized name is used, and the other is left alone.
    /// The filesystems of macOS cannot store both files.
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn test_playlists_with_names_differing_in_unicode_normalization() {
        use unicode_normalization::UnicodeNormalization;

        let library = TestLibrary::new();
        let c = &library.config;
        let playlists = library.source_dir().join("!playlists");
        let nfc = "Café";
        let nfd: String = nfc.nfd().collect();
        assert_ne!(nfc, nfd);
        let imagepath = library.source_dir().join("folder.png");
        fs::write(&imagepath, "new").unwrap();
        for (name, track_id) in [(nfc, "iloveloona"), (nfd.as_str(), "ilovetwice")] {
            fs::write(
                playlists.join(format!("{name}.toml")),
                format!("[[tracks]]\nuuid = \"{track_id}\"\ndescription_meta = \"x\"\n"),
            )
            .unwrap();
            fs::write(playlists.join(format!("{name}.jpg")), track_id).unwrap();
        }
        let read_nfd =
            || ["toml", "jpg"].map(|ext| fs::read_to_string(playlists.join(format!("{nfd}.{ext}"))).unwrap());
        let ignored = read_nfd();
        update_cache(c, false, false).unwrap();

        // The NFC file is the one that is used, and changing it does not touch the NFD one.
        assert_eq!(list_playlists(c).unwrap(), [nfc, "Lala Lisa"]);
        assert_eq!(present_track_ids(c, nfc), ["iloveloona"]);
        set_playlist_cover_art(c, nfc, &imagepath).unwrap();
        assert_eq!(cover_path(c, nfc), Some(playlists.join(format!("{nfc}.png"))));
        assert_eq!(read_nfd(), ignored);
        // The NFD one takes over the name once the NFC one is gone.
        rename_playlist(c, nfc, "Thé").unwrap();
        assert!(playlists.join("Thé.toml").is_file());
        assert!(playlists.join("Thé.png").is_file());
        assert_eq!(
            fs::read_to_string(playlists.join(format!("{nfd}.jpg"))).unwrap(),
            "ilovetwice"
        );
        assert_eq!(present_track_ids(c, "Thé"), ["iloveloona"]);
        assert_eq!(present_track_ids(c, nfc), ["ilovetwice"]);
        // An exact name takes precedence, so a command can still address the ignored file.
        fs::write(playlists.join(format!("{nfc}.toml")), "").unwrap();
        update_cache(c, false, false).unwrap();
        delete_playlist(c, &nfd).unwrap();
        assert!(playlists.join(format!("{nfc}.toml")).is_file());
        assert!(!playlists.join(format!("{nfd}.toml")).exists());
        assert_eq!(present_track_ids(c, nfc), Vec::<String>::new());
    }
}
