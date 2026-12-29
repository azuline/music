//! The collages module provides functions for interacting with collages.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use log::{debug, info};
use toml::{Table, Value};

use crate::cache::{
    CacheError, get_release_logtext, update_cache_evict_nonexistent_collages, update_cache_for_collages, write_lock,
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
    let _lock = write_lock(c)?;
    if path.exists() {
        return Err(already_exists(name));
    }
    fs::File::create(&path)?;
    info!("Created collage {name} in source directory");
    update_cache_for_collages(c, Some(&names(&[name])), true)?;
    Ok(())
}

pub fn delete_collage(c: &Config, name: &str) -> Result<()> {
    let path = collage_path(c, name);
    let _lock = write_lock(c)?;
    if !path.exists() {
        return Err(does_not_exist(name));
    }
    send2trash(&path)?;
    info!("Deleted collage {name} from source directory");
    // Another file may have the same name in a different Unicode form. If so, it takes over the name.
    update_cache_for_collages(c, Some(&names(&[name])), true)?;
    update_cache_evict_nonexistent_collages(c)?;
    Ok(())
}

pub fn rename_collage(c: &Config, old_name: &str, new_name: &str) -> Result<()> {
    let old_path = collage_path(c, old_name);
    let new_path = collage_path(c, new_name);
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
    rename_adjacent_files(&adjacent_files, &new_path, "collage")?;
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
    let _lock = write_lock(c)?;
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
    info!("Removed release {release_logtext} from collage {collage_name}");
    update_cache_for_collages(c, Some(&names(&[collage_name])), true)?;
    Ok(())
}

pub fn add_release_to_collage(c: &Config, collage_name: &str, release_id: &str) -> Result<()> {
    let release_logtext = require_release_logtext(c, release_id)?;
    let path = existing_collage_path(c, collage_name)?;
    let _lock = write_lock(c)?;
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
    let _lock = write_lock(c)?;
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
    use crate::cache::{connect, get_collage, get_collage_releases, list_collages, update_cache};
    use crate::testing::TestLibrary;

    /// The IDs of the releases of a collage in the read cache, in order.
    fn cached_release_ids(c: &Config, collage: &str) -> Vec<String> {
        let conn = connect(c).unwrap();
        let mut stmt = conn
            .prepare("SELECT release_id FROM collages_releases WHERE collage_name = ?1 ORDER BY position")
            .unwrap();
        stmt.query_map([collage], |row| row.get(0))
            .unwrap()
            .map(|x| x.unwrap())
            .collect()
    }

    /// The IDs of the releases in the file of a collage, in order.
    fn file_release_ids(c: &Config, collage: &str) -> Vec<String> {
        entries(&read_toml(&collage_path(c, collage)).unwrap(), "releases")
            .iter()
            .map(|r| entry_str(r, "uuid").to_string())
            .collect()
    }

    fn collage_is_cached(c: &Config, collage: &str) -> bool {
        get_collage(c, collage).unwrap().is_some()
    }

    #[test]
    fn test_remove_release_from_collage() {
        let library = TestLibrary::new();
        let c = &library.config;
        remove_release_from_collage(c, "Rose Gold", "ilovecarly").unwrap();
        assert_eq!(file_release_ids(c, "Rose Gold"), ["ilovenewjeans"]);
        assert_eq!(cached_release_ids(c, "Rose Gold"), ["ilovenewjeans"]);
    }

    #[test]
    fn test_collage_lifecycle() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filepath = library.source_dir().join("!collages/All Eyes.toml");

        // Create collage.
        assert!(!filepath.exists());
        create_collage(c, "All Eyes").unwrap();
        assert!(filepath.is_file());
        assert!(collage_is_cached(c, "All Eyes"));

        // Add one release.
        add_release_to_collage(c, "All Eyes", "ilovecarly").unwrap();
        assert_eq!(file_release_ids(c, "All Eyes"), ["ilovecarly"]);
        assert_eq!(cached_release_ids(c, "All Eyes"), ["ilovecarly"]);

        // Add another release.
        add_release_to_collage(c, "All Eyes", "ilovenewjeans").unwrap();
        assert_eq!(file_release_ids(c, "All Eyes"), ["ilovecarly", "ilovenewjeans"]);
        assert_eq!(cached_release_ids(c, "All Eyes"), ["ilovecarly", "ilovenewjeans"]);

        // Delete one release.
        remove_release_from_collage(c, "All Eyes", "ilovenewjeans").unwrap();
        assert_eq!(file_release_ids(c, "All Eyes"), ["ilovecarly"]);
        assert_eq!(cached_release_ids(c, "All Eyes"), ["ilovecarly"]);

        // And delete the collage.
        delete_collage(c, "All Eyes").unwrap();
        assert!(!filepath.exists());
        assert!(!collage_is_cached(c, "All Eyes"));
    }

    #[test]
    fn test_collage_errors() {
        let library = TestLibrary::new();
        let c = &library.config;
        assert!(matches!(
            create_collage(c, "Rose Gold"),
            Err(CollagesError::CollageAlreadyExists(_))
        ));
        assert!(matches!(
            add_release_to_collage(c, "Rose Gold", "nope"),
            Err(CollagesError::ReleaseDoesNotExist(_))
        ));
        assert!(matches!(
            add_release_to_collage(c, "Nope", "ilovecarly"),
            Err(CollagesError::CollageDoesNotExist(_))
        ));
        assert!(matches!(
            remove_release_from_collage(c, "Nope", "ilovecarly"),
            Err(CollagesError::CollageDoesNotExist(_))
        ));
        assert!(matches!(
            upsert_collage(c, "Rose Gold", "Not a release", None),
            Err(CollagesError::DescriptionMismatch(_))
        ));
        create_collage(c, "Other").unwrap();
        assert!(matches!(
            rename_collage(c, "Rose Gold", "Other"),
            Err(CollagesError::CollageAlreadyExists(_))
        ));
        assert!(matches!(
            rename_collage(c, "Nope", "Another"),
            Err(CollagesError::CollageDoesNotExist(_))
        ));
        assert!(matches!(
            delete_collage(c, "Nope"),
            Err(CollagesError::CollageDoesNotExist(_))
        ));
        // None of the failures changed the library.
        assert_eq!(list_collages(c).unwrap(), ["Other", "Rose Gold"]);
        assert_eq!(file_release_ids(c, "Rose Gold"), ["ilovecarly", "ilovenewjeans"]);
        assert_eq!(cached_release_ids(c, "Rose Gold"), ["ilovecarly", "ilovenewjeans"]);
    }

    #[test]
    fn test_collage_add_duplicate() {
        let library = TestLibrary::new();
        let c = &library.config;
        create_collage(c, "All Eyes").unwrap();
        add_release_to_collage(c, "All Eyes", "ilovenewjeans").unwrap();
        add_release_to_collage(c, "All Eyes", "ilovenewjeans").unwrap();
        assert_eq!(file_release_ids(c, "All Eyes"), ["ilovenewjeans"]);
        assert_eq!(cached_release_ids(c, "All Eyes"), ["ilovenewjeans"]);
    }

    #[test]
    fn test_rename_collage() {
        let library = TestLibrary::new();
        let c = &library.config;
        let collages = library.source_dir().join("!collages");
        // The files that are adjacent to the collage are renamed with it.
        fs::write(collages.join("Rose Gold.txt"), "").unwrap();

        rename_collage(c, "Rose Gold", "Black Pink").unwrap();
        assert!(!collages.join("Rose Gold.toml").exists());
        assert!(!collages.join("Rose Gold.txt").exists());
        assert!(collages.join("Black Pink.toml").exists());
        assert!(collages.join("Black Pink.txt").exists());
        assert!(collage_is_cached(c, "Black Pink"));
        assert!(!collage_is_cached(c, "Rose Gold"));
        assert_eq!(cached_release_ids(c, "Black Pink"), ["ilovecarly", "ilovenewjeans"]);
    }

    #[test]
    fn test_edit_collages_ordering() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_collage(c, "Rose Gold").unwrap();
        let reversed: Vec<&str> = original.split('\n').rev().collect();
        upsert_collage(c, "Rose Gold", &reversed.join("\n"), None).unwrap();
        assert_eq!(file_release_ids(c, "Rose Gold"), ["ilovenewjeans", "ilovecarly"]);
        assert_eq!(cached_release_ids(c, "Rose Gold"), ["ilovenewjeans", "ilovecarly"]);
    }

    #[test]
    fn test_edit_collages_modified_during_edit() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_collage(c, "Rose Gold").unwrap();
        // A release is removed from the collage while the edit is in progress.
        remove_release_from_collage(c, "Rose Gold", "ilovecarly").unwrap();
        let edited = original.split('\n').nth(1).unwrap();
        assert!(matches!(
            upsert_collage(c, "Rose Gold", edited, Some(&original)),
            Err(CollagesError::CollageModifiedDuringEdit(_))
        ));
        assert_eq!(file_release_ids(c, "Rose Gold"), ["ilovenewjeans"]);
    }

    #[test]
    fn test_edit_collages_remove_release() {
        let library = TestLibrary::new();
        let c = &library.config;
        let original = serialize_collage(c, "Rose Gold").unwrap();
        upsert_collage(c, "Rose Gold", original.split('\n').next().unwrap(), None).unwrap();
        assert_eq!(file_release_ids(c, "Rose Gold"), ["ilovecarly"]);
        assert_eq!(cached_release_ids(c, "Rose Gold"), ["ilovecarly"]);
    }

    /// The lifecycle of the collage remains unimpeded despite a missing release.
    #[test]
    fn test_collage_handle_missing_release() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filepath = library.source_dir().join("!collages/Black Pink.toml");
        fs::write(
            &filepath,
            r#"[[releases]]
uuid = "ilovecarly"
description_meta = "lalala"
[[releases]]
uuid = "ghost"
description_meta = "lalala {MISSING}"
missing = true
"#,
        )
        .unwrap();
        update_cache(c, false, false).unwrap();
        let ghost_is_missing = || {
            entries(&read_toml(&filepath).unwrap(), "releases")
                .iter()
                .find(|r| entry_str(r, "uuid") == "ghost")
                .and_then(|r| r.get("missing"))
                .and_then(Value::as_bool)
        };

        // Adding another release works.
        add_release_to_collage(c, "Black Pink", "ilovenewjeans").unwrap();
        assert_eq!(
            file_release_ids(c, "Black Pink"),
            ["ilovecarly", "ghost", "ilovenewjeans"]
        );
        assert_eq!(ghost_is_missing(), Some(true));
        assert_eq!(
            cached_release_ids(c, "Black Pink"),
            ["ilovecarly", "ghost", "ilovenewjeans"]
        );
        // The missing release is not among the releases of the collage.
        let present: Vec<String> = get_collage_releases(c, "Black Pink")
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(present, ["ilovecarly", "ilovenewjeans"]);

        // Delete that release.
        remove_release_from_collage(c, "Black Pink", "ilovenewjeans").unwrap();
        assert_eq!(file_release_ids(c, "Black Pink"), ["ilovecarly", "ghost"]);
        assert_eq!(ghost_is_missing(), Some(true));
        assert_eq!(cached_release_ids(c, "Black Pink"), ["ilovecarly", "ghost"]);

        // And delete the collage.
        delete_collage(c, "Black Pink").unwrap();
        assert!(!filepath.exists());
        assert!(!collage_is_cached(c, "Black Pink"));
    }
}
