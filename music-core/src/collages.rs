//! The collages module provides functions for interacting with collages.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use log::{debug, info};
use toml::{Table, Value};

use crate::cache::{
    CacheError, DEFAULT_LOCK_TIMEOUT, collage_lock_name, get_release_logtext, lock,
    update_cache_evict_nonexistent_collages, update_cache_for_collages,
};
use crate::common::{find_normalized_path, is_adjacent_file, strip, toml_dumps};
use crate::config::Config;
use crate::releases::send2trash;

#[derive(Debug)]
pub enum CollagesError {
    DescriptionMismatch(String),
    CollageModifiedDuringEdit(String),
    CollageDoesNotExist(String),
    CollageAlreadyExists(String),
    ReleaseDoesNotExist(String),
    Cache(CacheError),
}

impl fmt::Display for CollagesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DescriptionMismatch(m)
            | Self::CollageModifiedDuringEdit(m)
            | Self::CollageDoesNotExist(m)
            | Self::CollageAlreadyExists(m)
            | Self::ReleaseDoesNotExist(m) => f.write_str(m),
            Self::Cache(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for CollagesError {}

impl<E: Into<CacheError>> From<E> for CollagesError {
    fn from(e: E) -> Self {
        Self::Cache(e.into())
    }
}

type Result<T> = std::result::Result<T, CollagesError>;

/// The timeout of the lock that an edit holds on a collage or playlist.
pub(crate) const EDIT_LOCK_TIMEOUT: f64 = 60.0;

fn does_not_exist(name: &str) -> CollagesError {
    CollagesError::CollageDoesNotExist(format!("Collage {name} does not exist"))
}

fn already_exists(name: &str) -> CollagesError {
    CollagesError::CollageAlreadyExists(format!("Collage {name} already exists"))
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|x| (*x).to_string()).collect()
}

/// Read a collage or playlist file.
pub(crate) fn read_toml(path: &Path) -> std::result::Result<Table, CacheError> {
    fs::read_to_string(path)?
        .parse()
        .map_err(|e| CacheError::Decode(format!("Failed to read {}: {e}", path.display())))
}

/// The entries of a collage or playlist file, which are the tables under `key`.
pub(crate) fn entries(data: &Table, key: &str) -> Vec<Table> {
    match data.get(key) {
        Some(Value::Array(xs)) => xs.iter().filter_map(|x| x.as_table().cloned()).collect(),
        _ => vec![],
    }
}

pub(crate) fn entry_str<'a>(entry: &'a Table, key: &str) -> &'a str {
    entry.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn make_entry(uuid: &str, description_meta: &str) -> Value {
    let mut entry = Table::new();
    entry.insert("uuid".to_string(), Value::String(uuid.to_string()));
    entry.insert(
        "description_meta".to_string(),
        Value::String(description_meta.to_string()),
    );
    Value::Table(entry)
}

/// The files that belong to a collage or playlist file (e.g. cover arts): the files in its directory
/// that have its stem.
pub(crate) fn list_adjacent_files(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut adjacent_files = vec![];
    if let Some(parent) = path.parent() {
        for entry in fs::read_dir(parent)? {
            let f = entry?.path();
            if is_adjacent_file(&f, path) && f.extension().is_none_or(|ext| ext != "toml") {
                adjacent_files.push(f);
            }
        }
    }
    Ok(adjacent_files)
}

/// Rename the files that belonged to a collage or playlist file to the stem of its new path.
pub(crate) fn rename_adjacent_files(adjacent_files: &[PathBuf], new_path: &Path, entity: &str) -> std::io::Result<()> {
    let stem = new_path.file_stem().unwrap_or_default().to_string_lossy();
    for old_adjacent_file in adjacent_files {
        let suffix = old_adjacent_file
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default();
        let new_adjacent_file = old_adjacent_file.with_file_name(format!("{stem}{suffix}"));
        if new_adjacent_file.exists() {
            continue;
        }
        fs::rename(old_adjacent_file, &new_adjacent_file)?;
        debug!(
            "Renaming {entity}-adjacent file {} to {}",
            old_adjacent_file.display(),
            new_adjacent_file.display()
        );
    }
    Ok(())
}

pub fn create_collage(c: &Config, name: &str) -> Result<()> {
    fs::create_dir_all(c.music_source_dir.join("!collages"))?;
    let path = collage_path(c, name);
    {
        let _lock = lock(c, &collage_lock_name(name), DEFAULT_LOCK_TIMEOUT)?;
        if path.exists() {
            return Err(already_exists(name));
        }
        fs::File::create(&path)?;
    }
    info!("Created collage {name} in source directory");
    update_cache_for_collages(c, Some(&names(&[name])), true)?;
    Ok(())
}

pub fn delete_collage(c: &Config, name: &str) -> Result<()> {
    let path = collage_path(c, name);
    {
        let _lock = lock(c, &collage_lock_name(name), DEFAULT_LOCK_TIMEOUT)?;
        if !path.exists() {
            return Err(does_not_exist(name));
        }
        send2trash(&path)?;
    }
    info!("Deleted collage {name} from source directory");
    // Another file may have the same name in a different Unicode form. If so, it takes over the name.
    update_cache_for_collages(c, Some(&names(&[name])), true)?;
    update_cache_evict_nonexistent_collages(c)?;
    Ok(())
}

pub fn rename_collage(c: &Config, old_name: &str, new_name: &str) -> Result<()> {
    let old_path = collage_path(c, old_name);
    let new_path = collage_path(c, new_name);
    {
        let _old_lock = lock(c, &collage_lock_name(old_name), DEFAULT_LOCK_TIMEOUT)?;
        let _new_lock = lock(c, &collage_lock_name(new_name), DEFAULT_LOCK_TIMEOUT)?;
        if !old_path.exists() {
            return Err(does_not_exist(old_name));
        }
        if new_path.exists() {
            return Err(already_exists(new_name));
        }
        let adjacent_files = list_adjacent_files(&old_path)?;
        fs::rename(&old_path, &new_path)?;
        // And also rename all files with the same stem (e.g. cover arts).
        rename_adjacent_files(&adjacent_files, &new_path, "collage")?;
    }
    info!("Renamed collage {old_name} to {new_name}");
    update_cache_for_collages(c, Some(&names(&[old_name, new_name])), true)?;
    update_cache_evict_nonexistent_collages(c)?;
    Ok(())
}

fn require_release_logtext(c: &Config, release_id: &str) -> Result<String> {
    get_release_logtext(c, release_id)?
        .filter(|x| !x.is_empty())
        .ok_or_else(|| CollagesError::ReleaseDoesNotExist(format!("Release {release_id} does not exist")))
}

fn existing_collage_path(c: &Config, name: &str) -> Result<PathBuf> {
    let path = collage_path(c, name);
    if !path.exists() {
        return Err(does_not_exist(name));
    }
    Ok(path)
}

pub fn remove_release_from_collage(c: &Config, collage_name: &str, release_id: &str) -> Result<()> {
    let release_logtext = require_release_logtext(c, release_id)?;
    let path = existing_collage_path(c, collage_name)?;
    {
        let _lock = lock(c, &collage_lock_name(collage_name), DEFAULT_LOCK_TIMEOUT)?;
        let mut data = read_toml(&path)?;
        let old_releases = entries(&data, "releases");
        let releases_new: Vec<Value> = old_releases
            .iter()
            .filter(|r| entry_str(r, "uuid") != release_id)
            .cloned()
            .map(Value::Table)
            .collect();
        if old_releases.len() == releases_new.len() {
            info!("No-Op: Release {release_logtext} not in collage {collage_name}");
            return Ok(());
        }
        data.insert("releases".to_string(), Value::Array(releases_new));
        fs::write(&path, toml_dumps(&data))?;
    }
    info!("Removed release {release_logtext} from collage {collage_name}");
    update_cache_for_collages(c, Some(&names(&[collage_name])), true)?;
    Ok(())
}

pub fn add_release_to_collage(c: &Config, collage_name: &str, release_id: &str) -> Result<()> {
    let release_logtext = require_release_logtext(c, release_id)?;
    let path = existing_collage_path(c, collage_name)?;
    {
        let _lock = lock(c, &collage_lock_name(collage_name), DEFAULT_LOCK_TIMEOUT)?;
        let mut data = read_toml(&path)?;
        let mut releases: Vec<Value> = entries(&data, "releases").into_iter().map(Value::Table).collect();
        // Check to see if release is already in the collage. If so, no op. We don't support
        // duplicate collage entries.
        if releases
            .iter()
            .any(|r| r.as_table().is_some_and(|r| entry_str(r, "uuid") == release_id))
        {
            info!("No-Op: Release {release_logtext} already in collage {collage_name}");
            return Ok(());
        }
        releases.push(make_entry(release_id, &release_logtext));
        data.insert("releases".to_string(), Value::Array(releases));
        fs::write(&path, toml_dumps(&data))?;
    }
    info!("Added release {release_logtext} to collage {collage_name}");
    update_cache_for_collages(c, Some(&names(&[collage_name])), true)?;
    Ok(())
}

fn join_descriptions(entries: &[Table]) -> String {
    entries
        .iter()
        .map(|r| entry_str(r, "description_meta"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Serialize a collage's release list into a newline-delimited string of release descriptions,
/// suitable for editing. The frontend is responsible for presenting this to the user and passing
/// the edited result to `upsert_collage`.
pub fn serialize_collage(c: &Config, collage_name: &str) -> Result<String> {
    let path = existing_collage_path(c, collage_name)?;
    Ok(join_descriptions(&entries(&read_toml(&path)?, "releases")))
}

/// Apply an edited newline-delimited string of release descriptions (see `serialize_collage`) to a
/// collage, reordering/removing releases to match.
///
/// `original_descriptions` are the descriptions that the edit started from. If provided, the edit
/// fails when the collage no longer serializes to them, instead of undoing the changes that were
/// made to the collage while it was being edited.
pub fn upsert_collage(
    c: &Config,
    collage_name: &str,
    edited_descriptions: &str,
    original_descriptions: Option<&str>,
) -> Result<()> {
    let path = existing_collage_path(c, collage_name)?;
    {
        let _lock = lock(c, &collage_lock_name(collage_name), EDIT_LOCK_TIMEOUT)?;
        let mut data = read_toml(&path)?;
        let raw_releases = entries(&data, "releases");
        if original_descriptions.is_some_and(|original| original != join_descriptions(&raw_releases)) {
            return Err(CollagesError::CollageModifiedDuringEdit(format!(
                "Collage {collage_name} was modified while it was being edited. Please redo the edit."
            )));
        }
        let uuid_mapping: HashMap<&str, &str> = raw_releases
            .iter()
            .map(|r| (entry_str(r, "description_meta"), entry_str(r, "uuid")))
            .collect();

        let mut edited_releases = vec![];
        for desc in strip(edited_descriptions).split('\n') {
            let Some(uuid) = uuid_mapping.get(desc) else {
                return Err(CollagesError::DescriptionMismatch(format!(
                    "Release {desc} does not match a known release in the collage. Was the line edited?"
                )));
            };
            edited_releases.push(make_entry(uuid, desc));
        }
        data.insert("releases".to_string(), Value::Array(edited_releases));
        fs::write(&path, toml_dumps(&data))?;
    }
    info!("Edited collage {collage_name} from EDITOR");
    update_cache_for_collages(c, Some(&names(&[collage_name])), true)?;
    Ok(())
}

pub fn collage_path(c: &Config, name: &str) -> PathBuf {
    find_normalized_path(&c.music_source_dir.join("!collages").join(format!("{name}.toml")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{get_collage, get_collage_releases, list_collages};
    use crate::testing::TestLibrary;

    fn release_ids(c: &Config, collage: &str) -> Vec<String> {
        get_collage_releases(c, collage)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    #[test]
    fn test_collage_lifecycle() {
        let library = TestLibrary::new();
        let c = &library.config;
        let first = library.release_id("Test Release 1");
        let second = library.release_id("Test Release 2");

        // Creating a collage writes its file and caches it.
        create_collage(c, "Mixed").unwrap();
        assert!(collage_path(c, "Mixed").is_file());
        assert_eq!(list_collages(c).unwrap(), vec!["Mixed".to_string()]);
        assert!(matches!(
            create_collage(c, "Mixed"),
            Err(CollagesError::CollageAlreadyExists(_))
        ));

        // Adding a release is idempotent, and the releases keep the order that they were added in.
        add_release_to_collage(c, "Mixed", &first).unwrap();
        add_release_to_collage(c, "Mixed", &second).unwrap();
        add_release_to_collage(c, "Mixed", &first).unwrap();
        assert_eq!(release_ids(c, "Mixed"), vec![first.clone(), second.clone()]);
        assert!(matches!(
            add_release_to_collage(c, "Mixed", "nope"),
            Err(CollagesError::ReleaseDoesNotExist(_))
        ));
        assert!(matches!(
            add_release_to_collage(c, "Nope", &first),
            Err(CollagesError::CollageDoesNotExist(_))
        ));

        // An edit reorders and removes the releases by their descriptions.
        let descriptions = serialize_collage(c, "Mixed").unwrap();
        let lines: Vec<&str> = descriptions.lines().collect();
        assert_eq!(lines.len(), 2);
        upsert_collage(c, "Mixed", &format!("{}\n{}", lines[1], lines[0]), Some(&descriptions)).unwrap();
        assert_eq!(release_ids(c, "Mixed"), vec![second.clone(), first.clone()]);
        assert!(matches!(
            upsert_collage(c, "Mixed", "Not a release", None),
            Err(CollagesError::DescriptionMismatch(_))
        ));
        // An edit of a collage that changed since it was serialized is rejected.
        assert!(matches!(
            upsert_collage(c, "Mixed", lines[0], Some(&descriptions)),
            Err(CollagesError::CollageModifiedDuringEdit(_))
        ));
        assert_eq!(release_ids(c, "Mixed"), vec![second.clone(), first.clone()]);

        remove_release_from_collage(c, "Mixed", &second).unwrap();
        assert_eq!(release_ids(c, "Mixed"), vec![first.clone()]);

        // Renaming moves the file and the cached collage.
        rename_collage(c, "Mixed", "Renamed").unwrap();
        assert!(!collage_path(c, "Mixed").exists());
        assert!(collage_path(c, "Renamed").is_file());
        assert!(get_collage(c, "Mixed").unwrap().is_none());
        assert_eq!(release_ids(c, "Renamed"), vec![first]);
        create_collage(c, "Other").unwrap();
        assert!(matches!(
            rename_collage(c, "Renamed", "Other"),
            Err(CollagesError::CollageAlreadyExists(_))
        ));

        delete_collage(c, "Renamed").unwrap();
        assert!(!collage_path(c, "Renamed").exists());
        assert_eq!(list_collages(c).unwrap(), vec!["Other".to_string()]);
        assert!(matches!(
            delete_collage(c, "Renamed"),
            Err(CollagesError::CollageDoesNotExist(_))
        ));
    }
}
