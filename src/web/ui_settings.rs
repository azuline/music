//! Writes the settings of the interface, `[web.ui]`, to the configuration file. The rest of the
//! file is kept as it was written, comments and all.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use log::info;
use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::config::{Config, ConfigError, WebUiConfig};

#[derive(Debug)]
pub enum UiSettingError {
    NotAnOption(String),
    /// The value has no equivalent in TOML.
    UnsupportedValue(String),
    /// The key holds something else than the table that the option belongs to.
    NotATable(String),
    Read(io::Error),
    Decode(toml_edit::TomlError),
    /// The configuration would be invalid with the new value.
    Rejected(ConfigError),
    Write {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for UiSettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnOption(key) => write!(f, "web.ui.{key} is not an option of the web app's interface"),
            Self::UnsupportedValue(value) => write!(f, "{value} is not a value that the configuration can hold"),
            Self::NotATable(key) => write!(f, "`{key}` is not a table in the configuration file"),
            Self::Read(e) => write!(f, "Failed to read the configuration file: {e}"),
            Self::Decode(e) => write!(f, "Failed to read the configuration file: {e}"),
            Self::Rejected(e) => e.fmt(f),
            Self::Write { path, source } => write!(
                f,
                "Failed to write the configuration file ({}): {source}. The setting was not saved.",
                path.display()
            ),
        }
    }
}

impl std::error::Error for UiSettingError {}

/// Set an option of `[web.ui]`, or unset it if the value is null, and return the settings that the
/// file now holds. `key` is the path of the option below `[web.ui]`.
///
/// Only the options of `[web.ui]` can be set, since the request comes from a browser. The new text
/// is parsed before it replaces the file, so a value that the configuration rejects never reaches
/// the file.
pub fn write_ui_setting(config_path: &Path, key: &str, value: &Value) -> Result<WebUiConfig, UiSettingError> {
    let path: Vec<&str> = key.split('.').collect();
    if !WebUiConfig::is_option(&path) {
        return Err(UiSettingError::NotAnOption(key.to_owned()));
    }
    // Edit the file itself, and not a symlink to it.
    let config_path = fs::canonicalize(config_path).map_err(UiSettingError::Read)?;
    let text = fs::read_to_string(&config_path).map_err(UiSettingError::Read)?;
    let mut document: DocumentMut = text.parse().map_err(UiSettingError::Decode)?;
    set_option(&mut document, &path, value)?;
    let text = document.to_string();
    let config = Config::parse_text(&config_path, &text).map_err(UiSettingError::Rejected)?;
    replace_file(&config_path, &text).map_err(|source| UiSettingError::Write {
        path: config_path,
        source,
    })?;
    info!("Set web.ui.{key} in the configuration file");
    Ok(config.web.ui)
}

fn set_option(document: &mut DocumentMut, path: &[&str], value: &Value) -> Result<(), UiSettingError> {
    let (option, tables) = path.split_last().expect("the path of an option is not empty");
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for key in ["web", "ui"].iter().chain(tables) {
        table = child_table(table, key)?;
    }
    if value.is_null() {
        table.remove(option);
        return Ok(());
    }
    let mut new = toml_value(value)?;
    match table.get_mut(option) {
        // Replace the value in place, which keeps the comments around the option.
        Some(item) => {
            if let Some(old) = item.as_value() {
                *new.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(new);
        }
        None => {
            table.insert(option, Item::Value(new));
        }
    }
    Ok(())
}

/// The table at a key of a table, created if it is not there.
fn child_table<'a>(parent: &'a mut dyn TableLike, key: &str) -> Result<&'a mut dyn TableLike, UiSettingError> {
    if !parent.contains_key(key) {
        let mut table = Table::new();
        // Written as `[web.ui]`, without a `[web]` of its own.
        table.set_implicit(true);
        parent.insert(key, Item::Table(table));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| UiSettingError::NotATable(key.to_owned()))
}

fn toml_value(value: &Value) -> Result<toml_edit::Value, UiSettingError> {
    let unsupported = || UiSettingError::UnsupportedValue(value.to_string());
    Ok(match value {
        Value::Null => return Err(unsupported()),
        Value::Bool(x) => (*x).into(),
        Value::Number(x) => match x.as_i64() {
            Some(x) => x.into(),
            None => x.as_f64().ok_or_else(unsupported)?.into(),
        },
        Value::String(x) => x.into(),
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
    })
}

/// Replace the text of a file atomically.
fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    let permissions = fs::metadata(path)?.permissions();
    // Replacing a file does not need the permission to write to it, so check that ourselves.
    if permissions.readonly() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut temporary = OsString::from(path);
    temporary.push(".tmp");
    let write = || {
        let mut file = File::create(&temporary)?;
        // The file may be private, so its replacement is as private before it holds the text.
        file.set_permissions(permissions)?;
        file.write_all(text.as_bytes())?;
        fs::rename(&temporary, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}
