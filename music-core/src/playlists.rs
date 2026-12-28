//! The playlists module provides functions for interacting with playlists.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use log::{debug, info};
use toml::{Table, Value};

use crate::cache::{
    CacheError, DEFAULT_LOCK_TIMEOUT, get_track, get_track_logtext, lock, make_track_logtext, playlist_lock_name,
    update_cache_evict_nonexistent_playlists, update_cache_for_playlists,
};
use crate::collages::{
    EDIT_LOCK_TIMEOUT, entries, entry_str, list_adjacent_files, make_entry, read_toml, rename_adjacent_files,
};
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
    {
        let _lock = lock(c, &playlist_lock_name(name), DEFAULT_LOCK_TIMEOUT)?;
        if path.exists() {
            return Err(already_exists(name));
        }
        fs::File::create(&path)?;
    }
    info!("Created playlist {name} in source directory");
    update_cache_for_playlists(c, Some(&names(&[name])), true)?;
    Ok(())
}

pub fn delete_playlist(c: &Config, name: &str) -> Result<()> {
    let path = playlist_path(c, name);
    {
        let _lock = lock(c, &playlist_lock_name(name), DEFAULT_LOCK_TIMEOUT)?;
        if !path.exists() {
            return Err(does_not_exist(name));
        }
        send2trash(&path)?;
    }
    info!("Deleted playlist {name} from source directory");
    // Another file may have the same name in a different Unicode form. If so, it takes over the name.
    update_cache_for_playlists(c, Some(&names(&[name])), true)?;
    update_cache_evict_nonexistent_playlists(c)?;
    Ok(())
}

pub fn rename_playlist(c: &Config, old_name: &str, new_name: &str) -> Result<()> {
    let old_path = playlist_path(c, old_name);
    let new_path = playlist_path(c, new_name);
    {
        let _old_lock = lock(c, &playlist_lock_name(old_name), DEFAULT_LOCK_TIMEOUT)?;
        let _new_lock = lock(c, &playlist_lock_name(new_name), DEFAULT_LOCK_TIMEOUT)?;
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
    }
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
    {
        let _lock = lock(c, &playlist_lock_name(playlist_name), DEFAULT_LOCK_TIMEOUT)?;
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
    }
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
    {
        let _lock = lock(c, &playlist_lock_name(playlist_name), DEFAULT_LOCK_TIMEOUT)?;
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
    }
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
    {
        let _lock = lock(c, &playlist_lock_name(playlist_name), EDIT_LOCK_TIMEOUT)?;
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
    }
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
    use crate::cache::{get_playlist, get_playlist_tracks, list_playlists};
    use crate::testing::TestLibrary;

    fn track_ids(c: &Config, playlist: &str) -> Vec<String> {
        get_playlist_tracks(c, playlist)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    #[test]
    fn test_playlist_lifecycle() {
        let library = TestLibrary::new();
        let c = &library.config;
        let tracks = library.track_ids();
        // "Track 1" of two releases: the two have the same description.
        let first = tracks[0].1.clone();
        let second = tracks[2].1.clone();

        create_playlist(c, "Mixed").unwrap();
        assert!(playlist_path(c, "Mixed").is_file());
        assert_eq!(list_playlists(c).unwrap(), vec!["Mixed".to_string()]);
        assert!(matches!(
            create_playlist(c, "Mixed"),
            Err(PlaylistsError::PlaylistAlreadyExists(_))
        ));

        // Adding a track is idempotent, and the tracks keep the order that they were added in.
        add_track_to_playlist(c, "Mixed", &first).unwrap();
        add_track_to_playlist(c, "Mixed", &second).unwrap();
        add_track_to_playlist(c, "Mixed", &first).unwrap();
        assert_eq!(track_ids(c, "Mixed"), vec![first.clone(), second.clone()]);
        assert!(matches!(
            add_track_to_playlist(c, "Mixed", "nope"),
            Err(PlaylistsError::TrackDoesNotExist(_))
        ));
        assert!(matches!(
            add_track_to_playlist(c, "Nope", &first),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));

        // An edit reorders and removes the tracks by their descriptions.
        let descriptions = serialize_playlist(c, "Mixed").unwrap();
        let lines: Vec<&str> = descriptions.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0], lines[1]);
        upsert_playlist(c, "Mixed", &format!("{}\n{}", lines[1], lines[0]), Some(&descriptions)).unwrap();
        assert_eq!(track_ids(c, "Mixed"), vec![second.clone(), first.clone()]);
        assert!(matches!(
            upsert_playlist(c, "Mixed", "Not a track", None),
            Err(PlaylistsError::DescriptionMismatch(_))
        ));
        // An edit of a playlist that changed since it was serialized is rejected.
        assert!(matches!(
            upsert_playlist(c, "Mixed", lines[0], Some(&descriptions)),
            Err(PlaylistsError::PlaylistModifiedDuringEdit(_))
        ));

        remove_track_from_playlist(c, "Mixed", &second).unwrap();
        assert_eq!(track_ids(c, "Mixed"), vec![first.clone()]);

        // The cover art is a file beside the playlist, which replaces the previous cover art.
        let source = library.source_dir();
        std::fs::write(source.join("art.jpg"), b"jpg").unwrap();
        std::fs::write(source.join("art.png"), b"png").unwrap();
        std::fs::write(source.join("art.txt"), b"txt").unwrap();
        set_playlist_cover_art(c, "Mixed", &source.join("art.jpg")).unwrap();
        set_playlist_cover_art(c, "Mixed", &source.join("art.png")).unwrap();
        let cover = source.join("!playlists").join("Mixed.png");
        assert!(cover.is_file());
        assert!(!source.join("!playlists").join("Mixed.jpg").exists());
        assert_eq!(
            get_playlist(c, "Mixed").unwrap().unwrap().cover_path,
            Some(cover.clone())
        );
        assert!(matches!(
            set_playlist_cover_art(c, "Mixed", &source.join("art.txt")),
            Err(PlaylistsError::InvalidCoverArtFile(_))
        ));

        // Renaming moves the file, the cover art, and the cached playlist.
        rename_playlist(c, "Mixed", "Renamed").unwrap();
        assert!(!playlist_path(c, "Mixed").exists());
        assert!(!cover.exists());
        let cover = source.join("!playlists").join("Renamed.png");
        assert_eq!(
            get_playlist(c, "Renamed").unwrap().unwrap().cover_path,
            Some(cover.clone())
        );
        assert_eq!(track_ids(c, "Renamed"), vec![first]);

        delete_playlist_cover_art(c, "Renamed").unwrap();
        assert!(!cover.exists());
        assert_eq!(get_playlist(c, "Renamed").unwrap().unwrap().cover_path, None);

        delete_playlist(c, "Renamed").unwrap();
        assert!(!playlist_path(c, "Renamed").exists());
        assert!(list_playlists(c).unwrap().is_empty());
        assert!(matches!(
            delete_playlist(c, "Renamed"),
            Err(PlaylistsError::PlaylistDoesNotExist(_))
        ));
    }
}
