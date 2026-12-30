//! The config module provides the config spec and parsing logic.
//!
//! We take special care to optimize the configuration experience: Music provides detailed errors when
//! an invalid configuration is detected, and emits warnings when unrecognized keys are found.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use toml::{Table, Value};

use crate::common::{normalize_unicode, parse_int, repr_float, repr_str};
use crate::rule_parser::{Matcher, MatcherExpression, Rule};
use crate::templates::{PathTemplate, PathTemplateConfig, PathTemplateTriad};

#[derive(Debug)]
pub enum ConfigError {
    NotFound(String),
    Decode(String),
    MissingKey(String),
    InvalidValue(String),
    /// The configuration file or the cache directory is inaccessible.
    Io(io::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::NotFound(message)
            | ConfigError::Decode(message)
            | ConfigError::MissingKey(message)
            | ConfigError::InvalidValue(message) => f.write_str(message),
            ConfigError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VirtualViewEntity {
    Release,
    Track,
    Artist,
    Genre,
    Descriptor,
    Label,
    Collage,
    Playlist,
}

impl VirtualViewEntity {
    pub const ALL: [VirtualViewEntity; 8] = [
        VirtualViewEntity::Release,
        VirtualViewEntity::Track,
        VirtualViewEntity::Artist,
        VirtualViewEntity::Genre,
        VirtualViewEntity::Descriptor,
        VirtualViewEntity::Label,
        VirtualViewEntity::Collage,
        VirtualViewEntity::Playlist,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            VirtualViewEntity::Release => "release",
            VirtualViewEntity::Track => "track",
            VirtualViewEntity::Artist => "artist",
            VirtualViewEntity::Genre => "genre",
            VirtualViewEntity::Descriptor => "descriptor",
            VirtualViewEntity::Label => "label",
            VirtualViewEntity::Collage => "collage",
            VirtualViewEntity::Playlist => "playlist",
        }
    }

    /// The path templates that can be set on a view. Tracks and playlists are flat lists of tracks.
    pub fn template_keys(&self) -> &'static [&'static str] {
        match self {
            VirtualViewEntity::Track | VirtualViewEntity::Playlist => &["track"],
            _ => &["release", "track", "all_tracks"],
        }
    }
}

impl fmt::Display for VirtualViewEntity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A top-level directory of the virtual filesystem.
///
/// A view lists every entity of one kind. If it has a matcher, it only lists the releases and tracks
/// that match, and the entities that have at least one of them. Collage and playlist views cannot
/// have a matcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualViewConfig {
    /// The name of the directory.
    pub name: String,
    pub entity: VirtualViewEntity,
    pub matcher: Option<MatcherExpression>,
    /// Views without release directories only use the `track` template. See
    /// `VirtualViewEntity::template_keys`.
    pub path_templates: PathTemplateTriad,
}

impl VirtualViewConfig {
    /// The views to use when none are configured. They are documented in VIRTUAL_FILESYSTEM.md.
    pub fn defaults(t: &PathTemplateConfig) -> Vec<VirtualViewConfig> {
        use VirtualViewEntity::{Artist, Collage, Descriptor, Genre, Label, Playlist, Release};
        let view = |name: &str, entity, matcher: Option<&str>, path_templates: &PathTemplateTriad| VirtualViewConfig {
            name: name.to_owned(),
            entity,
            matcher: matcher.map(|m| Matcher::parse(m, "matcher").expect("the default matchers are valid")),
            path_templates: path_templates.clone(),
        };
        vec![
            view("1. Releases", Release, None, &t.releases),
            view("1. Releases - New", Release, Some("new:^true$"), &t.releases_new),
            view(
                "1. Releases - Favorites",
                Release,
                Some("favorite:^true$"),
                &t.releases_favorite,
            ),
            view("1. Releases - Added On", Release, None, &t.releases_added_on),
            view("1. Releases - Released On", Release, None, &t.releases_released_on),
            view("2. Artists", Artist, None, &t.artists),
            view("3. Genres", Genre, None, &t.genres),
            view("4. Descriptors", Descriptor, None, &t.descriptors),
            view("5. Labels", Label, None, &t.labels),
            view(
                "6. Loose Tracks",
                Release,
                Some("releasetype:^loosetrack$"),
                &t.loose_tracks,
            ),
            view("7. Collages", Collage, None, &t.collages),
            view("8. Playlists", Playlist, None, &Self::default_templates(Playlist, t)),
        ]
    }

    /// The templates of a configured view that does not set its own.
    pub fn default_templates(entity: VirtualViewEntity, t: &PathTemplateConfig) -> PathTemplateTriad {
        match entity {
            VirtualViewEntity::Track => PathTemplateTriad {
                release: t.releases.release.clone(),
                track: t.releases.all_tracks.clone(),
                all_tracks: t.releases.all_tracks.clone(),
            },
            VirtualViewEntity::Playlist => PathTemplateTriad {
                release: t.collages.release.clone(),
                track: t.playlists.clone(),
                all_tracks: t.playlists.clone(),
            },
            VirtualViewEntity::Release => t.releases.clone(),
            VirtualViewEntity::Artist => t.artists.clone(),
            VirtualViewEntity::Genre => t.genres.clone(),
            VirtualViewEntity::Descriptor => t.descriptors.clone(),
            VirtualViewEntity::Label => t.labels.clone(),
            VirtualViewEntity::Collage => t.collages.clone(),
        }
    }

    /// Modifies `data` by deleting any keys read. The error is the reason that the view is invalid.
    fn parse(data: &mut Table, path_templates: &PathTemplateConfig) -> Result<VirtualViewConfig, String> {
        for key in ["name", "entity"] {
            if !data.contains_key(key) {
                return Err(format!("Missing key `{key}`"));
            }
        }

        let name = match data.remove("name") {
            Some(Value::String(name)) => name,
            Some(name) => return Err(format!("`name` must be a str: got {}", type_name(&name))),
            None => unreachable!("checked above"),
        };
        if ["", ".", ".."].contains(&name.as_str()) || name.contains('/') || name.contains('\0') {
            return Err(format!(
                "`name` must be a valid directory name: got {}",
                repr_str(&name)
            ));
        }
        // The virtual filesystem looks up names in NFC.
        let name = normalize_unicode(&name).into_owned();

        let entity = data.remove("entity").expect("checked above");
        let entity = match &entity {
            Value::String(x) => VirtualViewEntity::ALL.into_iter().find(|entity| entity.as_str() == x),
            _ => None,
        }
        .ok_or_else(|| {
            let entities: Vec<_> = VirtualViewEntity::ALL.iter().map(VirtualViewEntity::as_str).collect();
            format!("`entity` must be one of {}: got {}", entities.join(", "), repr(&entity))
        })?;

        let matcher = match data.remove("matcher") {
            None => None,
            Some(Value::String(matcher)) => {
                if matches!(entity, VirtualViewEntity::Collage | VirtualViewEntity::Playlist) {
                    return Err(format!("`matcher` is not supported for {entity} views"));
                }
                Some(Matcher::parse(&matcher, "matcher").map_err(|e| e.to_string())?)
            }
            Some(matcher) => return Err(format!("`matcher` must be a str: got {}", type_name(&matcher))),
        };

        let mut templates = Self::default_templates(entity, path_templates);
        match data.get_mut("path_templates") {
            None => {}
            Some(Value::Table(overrides)) => {
                for key in entity.template_keys() {
                    let text = match overrides.remove(*key) {
                        None => continue,
                        Some(Value::String(text)) => text,
                        Some(text) => {
                            return Err(format!(
                                "`path_templates.{key}` must be a str: got {}",
                                type_name(&text)
                            ));
                        }
                    };
                    let template = match *key {
                        "release" => &mut templates.release,
                        "track" => &mut templates.track,
                        _ => &mut templates.all_tracks,
                    };
                    *template = PathTemplate::new(text);
                }
                if overrides.is_empty() {
                    data.remove("path_templates");
                }
            }
            Some(overrides) => {
                return Err(format!(
                    "`path_templates` must be a table: got {}",
                    type_name(overrides)
                ));
            }
        }

        Ok(VirtualViewConfig {
            name,
            entity,
            matcher,
            path_templates: templates,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualFSConfig {
    pub mount_dir: PathBuf,

    /// The top-level directories, in order.
    pub views: Vec<VirtualViewConfig>,

    pub artists_whitelist: Option<Vec<String>>,
    pub genres_whitelist: Option<Vec<String>>,
    pub descriptors_whitelist: Option<Vec<String>>,
    pub labels_whitelist: Option<Vec<String>>,
    pub artists_blacklist: Option<Vec<String>>,
    pub genres_blacklist: Option<Vec<String>>,
    pub descriptors_blacklist: Option<Vec<String>>,
    pub labels_blacklist: Option<Vec<String>>,
    /// Names prefixed with `pinned_prefix` in their virtual filesystem views so that they sort first.
    pub artists_pinned: Vec<String>,
    pub genres_pinned: Vec<String>,
    pub descriptors_pinned: Vec<String>,
    pub labels_pinned: Vec<String>,
    pub pinned_prefix: String,

    pub hide_genres_with_only_new_releases: bool,
    pub hide_descriptors_with_only_new_releases: bool,
    pub hide_labels_with_only_new_releases: bool,
}

impl VirtualFSConfig {
    /// Modifies `data` by deleting any keys read.
    fn parse(
        cfgpath: &Path,
        data: &mut Table,
        path_templates: &PathTemplateConfig,
    ) -> Result<VirtualFSConfig, ConfigError> {
        let cfgpath = cfgpath.display();
        let invalid = |key: &str, reason: String| {
            ConfigError::InvalidValue(format!(
                "Invalid value for vfs.{key} in configuration file ({cfgpath}): {reason}"
            ))
        };

        let mount_dir = match data.remove("mount_dir") {
            Some(Value::String(mount_dir)) => expanduser(&mount_dir),
            Some(_) => None,
            None => {
                return Err(ConfigError::MissingKey(format!(
                    "Missing key vfs.mount_dir in configuration file ({cfgpath})"
                )));
            }
        }
        .ok_or_else(|| invalid("mount_dir", "must be a path".to_owned()))?;

        let mut views: Vec<VirtualViewConfig> = vec![];
        let rawviews = match data.remove("views") {
            None => vec![],
            Some(Value::Array(rawviews)) => rawviews,
            Some(rawviews) => {
                return Err(invalid(
                    "views",
                    format!("Must be a list of views: got {}", type_name(&rawviews)),
                ));
            }
        };
        for (i, rawview) in rawviews.into_iter().enumerate() {
            let invalid_view = |reason: String| invalid("views", format!("view {}: {reason}", i + 1));
            let Value::Table(mut rawview) = rawview else {
                return Err(invalid_view(format!(
                    "Each view must be a table: got {}",
                    type_name(&rawview)
                )));
            };
            let view = VirtualViewConfig::parse(&mut rawview, path_templates).map_err(&invalid_view)?;
            if views.iter().any(|v| v.name == view.name) {
                return Err(invalid_view(format!(
                    "`name` must be unique: got multiple views named {}",
                    repr_str(&view.name)
                )));
            }
            views.push(view);
            // Put the unrecognized keys back, so that we warn about them.
            if !rawview.is_empty() {
                data.insert(format!("views[{}]", i + 1), Value::Table(rawview));
            }
        }
        // The configured views replace the default ones instead of extending them.
        if views.is_empty() {
            views = VirtualViewConfig::defaults(path_templates);
        }

        let mut parse_names = |key: &str, entity: &str| -> Result<Option<Vec<String>>, ConfigError> {
            let Some(names) = data.remove(key) else {
                return Ok(None);
            };
            let names =
                string_list(names, &format!("Each {entity} must be of type str")).map_err(|e| invalid(key, e))?;
            Ok(Some(names.iter().map(|s| normalize_unicode(s).into_owned()).collect()))
        };
        let artists_whitelist = parse_names("artists_whitelist", "artist")?;
        let genres_whitelist = parse_names("genres_whitelist", "genre")?;
        let descriptors_whitelist = parse_names("descriptors_whitelist", "descriptor")?;
        let labels_whitelist = parse_names("labels_whitelist", "label")?;
        let artists_blacklist = parse_names("artists_blacklist", "artist")?;
        let genres_blacklist = parse_names("genres_blacklist", "genre")?;
        let descriptors_blacklist = parse_names("descriptors_blacklist", "descriptor")?;
        let labels_blacklist = parse_names("labels_blacklist", "label")?;
        let artists_pinned = parse_names("artists_pinned", "artist")?.unwrap_or_default();
        let genres_pinned = parse_names("genres_pinned", "genre")?.unwrap_or_default();
        let descriptors_pinned = parse_names("descriptors_pinned", "descriptor")?.unwrap_or_default();
        let labels_pinned = parse_names("labels_pinned", "label")?.unwrap_or_default();

        let pinned_prefix = match data.remove("pinned_prefix") {
            None => "!".to_owned(),
            Some(Value::String(pinned_prefix)) => {
                let pinned_prefix = normalize_unicode(&pinned_prefix).into_owned();
                if pinned_prefix.is_empty() {
                    return Err(invalid("pinned_prefix", "Must not be empty".to_owned()));
                }
                if pinned_prefix.contains(ILLEGAL_FS_CHARS) || pinned_prefix.contains('\0') {
                    return Err(invalid(
                        "pinned_prefix",
                        format!(
                            "Must not contain characters that are illegal in filenames: got {}",
                            repr_str(&pinned_prefix)
                        ),
                    ));
                }
                pinned_prefix
            }
            Some(pinned_prefix) => {
                return Err(invalid(
                    "pinned_prefix",
                    format!("Must be a string: got {}", type_name(&pinned_prefix)),
                ));
            }
        };

        let is_set = |names: &Option<Vec<String>>| names.as_ref().is_some_and(|names| !names.is_empty());
        for (entity, whitelist, blacklist) in [
            ("artists", &artists_whitelist, &artists_blacklist),
            ("genres", &genres_whitelist, &genres_blacklist),
            ("descriptors", &descriptors_whitelist, &descriptors_blacklist),
            ("labels", &labels_whitelist, &labels_blacklist),
        ] {
            if is_set(whitelist) && is_set(blacklist) {
                return Err(ConfigError::InvalidValue(format!(
                    "Cannot specify both vfs.{entity}_whitelist and vfs.{entity}_blacklist in configuration file ({cfgpath}): must specify only one or the other"
                )));
            }
        }

        let mut parse_bool = |key: &str| -> Result<bool, ConfigError> {
            match data.remove(key) {
                None => Ok(false),
                Some(Value::Boolean(value)) => Ok(value),
                Some(value) => Err(invalid(key, format!("Must be a bool: got {}", type_name(&value)))),
            }
        };
        let hide_genres_with_only_new_releases = parse_bool("hide_genres_with_only_new_releases")?;
        let hide_descriptors_with_only_new_releases = parse_bool("hide_descriptors_with_only_new_releases")?;
        let hide_labels_with_only_new_releases = parse_bool("hide_labels_with_only_new_releases")?;

        Ok(VirtualFSConfig {
            mount_dir,
            views,
            artists_whitelist,
            genres_whitelist,
            descriptors_whitelist,
            labels_whitelist,
            artists_blacklist,
            genres_blacklist,
            descriptors_blacklist,
            labels_blacklist,
            artists_pinned,
            genres_pinned,
            descriptors_pinned,
            labels_pinned,
            pinned_prefix,
            hide_genres_with_only_new_releases,
            hide_descriptors_with_only_new_releases,
            hide_labels_with_only_new_releases,
        })
    }
}

/// A view of the web app: an entry of its sidebar. It has the shape of a view of the virtual
/// filesystem without the path templates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebViewConfig {
    pub name: String,
    pub entity: VirtualViewEntity,
    pub matcher: Option<MatcherExpression>,
}

impl WebViewConfig {
    /// The views to use when none are configured: the default views of the virtual filesystem,
    /// without the numbers that order their directories.
    pub fn defaults(t: &PathTemplateConfig) -> Vec<WebViewConfig> {
        VirtualViewConfig::defaults(t)
            .into_iter()
            .map(|view| WebViewConfig {
                name: view
                    .name
                    .split_once(". ")
                    .map_or(view.name.as_str(), |(_, name)| name)
                    .to_owned(),
                entity: view.entity,
                matcher: view.matcher,
            })
            .collect()
    }

    /// Modifies `data` by deleting any keys read. The error is the reason that the view is invalid.
    fn parse(data: &mut Table) -> Result<WebViewConfig, String> {
        let name = match data.remove("name") {
            Some(Value::String(name)) if !name.is_empty() => normalize_unicode(&name).into_owned(),
            Some(Value::String(_)) => return Err("`name` must not be empty".to_owned()),
            Some(name) => return Err(format!("`name` must be a str: got {}", type_name(&name))),
            None => return Err("Missing key `name`".to_owned()),
        };
        let entity = data.remove("entity").ok_or("Missing key `entity`")?;
        let entity = match &entity {
            Value::String(x) => VirtualViewEntity::ALL.into_iter().find(|entity| entity.as_str() == x),
            _ => None,
        }
        .ok_or_else(|| {
            let entities: Vec<_> = VirtualViewEntity::ALL.iter().map(VirtualViewEntity::as_str).collect();
            format!("`entity` must be one of {}: got {}", entities.join(", "), repr(&entity))
        })?;
        let matcher = match data.remove("matcher") {
            None => None,
            Some(Value::String(matcher)) => {
                if matches!(entity, VirtualViewEntity::Collage | VirtualViewEntity::Playlist) {
                    return Err(format!("`matcher` is not supported for {entity} views"));
                }
                Some(Matcher::parse(&matcher, "matcher").map_err(|e| e.to_string())?)
            }
            Some(matcher) => return Err(format!("`matcher` must be a str: got {}", type_name(&matcher))),
        };
        Ok(WebViewConfig { name, entity, matcher })
    }
}

/// A share between 0 and 1. It is finite, which is what makes it `Eq`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fraction(f64);

impl Eq for Fraction {}

impl Fraction {
    pub fn new(value: f64) -> Option<Fraction> {
        (0.0..=1.0).contains(&value).then_some(Fraction(value))
    }

    pub fn get(self) -> f64 {
        self.0
    }
}

/// The settings of the tables of one kind (`releases`, `tracks`, ...) in the web app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebTableConfig {
    /// The columns shown, in order. The web app's defaults apply when unset.
    pub columns: Option<Vec<String>>,
    /// The columns that appear on their own, when they are pinned on or off.
    pub auto_columns: Option<Vec<String>>,
    /// The widths in pixels of the columns that were resized.
    pub widths: IndexMap<String, i64>,
    /// The columns to sort by; a `-` prefix sorts descending.
    pub sort: Option<Vec<String>>,
}

impl WebTableConfig {
    /// Modifies `data` by deleting any keys read. The error is (key, reason).
    fn parse(data: &mut Table) -> Result<WebTableConfig, (String, String)> {
        let mut names = |key: &str| match data.remove(key) {
            None => Ok(None),
            Some(value) => string_list(value, "Each column must be of type str")
                .map(Some)
                .map_err(|e| (key.to_owned(), e)),
        };
        let columns = names("columns")?;
        let auto_columns = names("auto_columns")?;
        let sort = names("sort")?;

        let invalid_widths = |reason: String| ("widths".to_owned(), reason);
        let raw_widths = match data.remove("widths") {
            None => Table::new(),
            Some(Value::Table(widths)) => widths,
            Some(value) => {
                return Err(invalid_widths(format!(
                    "Must be a table of widths: got {}",
                    type_name(&value)
                )));
            }
        };
        let widths = raw_widths
            .into_iter()
            .map(|(column, width)| match width {
                Value::Integer(n) if n > 0 => Ok((column, n)),
                width => Err(invalid_widths(format!(
                    "Each width must be a positive int: got {}",
                    repr(&width)
                ))),
            })
            .collect::<Result<_, _>>()?;

        Ok(WebTableConfig {
            columns,
            auto_columns,
            widths,
            sort,
        })
    }
}

/// The kinds of table whose settings `[web.ui.tables]` holds.
const WEB_TABLE_KINDS: [&str; 8] = [
    "releases",
    "tracks",
    "artists",
    "genres",
    "descriptors",
    "labels",
    "collages",
    "playlists",
];

/// The state of the web app's interface that is configuration: `[web.ui]`. The web app writes these
/// options when a table or a pane is changed in the browser, and they are the only options that it
/// can write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebUiConfig {
    pub sidebar_width: Option<i64>,
    pub detail_width: Option<i64>,
    /// The share of the final column that the tracks table takes.
    pub detail_split: Option<Fraction>,
    pub tables: IndexMap<String, WebTableConfig>,
}

impl WebUiConfig {
    /// Whether the keys are the path of an option that `parse` reads.
    #[cfg(feature = "web")]
    pub(crate) fn is_option(path: &[&str]) -> bool {
        match path {
            ["sidebar_width" | "detail_width" | "detail_split"] => true,
            ["tables", kind, "columns" | "auto_columns" | "widths" | "sort"] => WEB_TABLE_KINDS.contains(kind),
            _ => false,
        }
    }

    /// Modifies `data` by deleting any keys read. The error is (key, reason).
    fn parse(data: &mut Table) -> Result<WebUiConfig, (String, String)> {
        let mut ui = WebUiConfig::default();
        for (key, width) in [
            ("sidebar_width", &mut ui.sidebar_width),
            ("detail_width", &mut ui.detail_width),
        ] {
            *width = match data.remove(key) {
                None => None,
                Some(Value::Integer(n)) if n > 0 => Some(n),
                Some(value) => {
                    return Err((key.to_owned(), format!("Must be a positive int: got {}", repr(&value))));
                }
            };
        }
        ui.detail_split = match data.remove("detail_split") {
            None => None,
            Some(value) => Some(
                match value {
                    Value::Float(x) => Fraction::new(x),
                    Value::Integer(n) => Fraction::new(n as f64),
                    _ => None,
                }
                .ok_or_else(|| {
                    (
                        "detail_split".to_owned(),
                        format!("Must be a number between 0 and 1: got {}", repr(&value)),
                    )
                })?,
            ),
        };
        let tables = match data.get_mut("tables") {
            None => return Ok(ui),
            Some(Value::Table(tables)) => tables,
            Some(value) => {
                return Err((
                    "tables".to_owned(),
                    format!("Must be a table: got {}", type_name(value)),
                ));
            }
        };
        for kind in WEB_TABLE_KINDS {
            let table = match tables.get_mut(kind) {
                None => continue,
                Some(Value::Table(table)) => table,
                Some(value) => {
                    return Err((
                        format!("tables.{kind}"),
                        format!("Must be a table: got {}", type_name(value)),
                    ));
                }
            };
            let parsed =
                WebTableConfig::parse(table).map_err(|(key, reason)| (format!("tables.{kind}.{key}"), reason))?;
            if table.is_empty() {
                tables.remove(kind);
            }
            ui.tables.insert(kind.to_owned(), parsed);
        }
        if tables.is_empty() {
            data.remove("tables");
        }
        Ok(ui)
    }
}

/// The configuration of the web app, `[web]`. None of it affects the read cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebConfig {
    /// The address that the server binds to. Whoever can reach it can change the library.
    pub host: String,
    pub port: u16,
    /// When not empty, the server only answers requests whose `Host` header is one of these.
    pub allowed_hosts: Vec<String>,
    /// The entries of the sidebar, in order.
    pub views: Vec<WebViewConfig>,
    pub ui: WebUiConfig,
}

impl WebConfig {
    /// Modifies `data` by deleting any keys read.
    fn parse(cfgpath: &Path, data: &mut Table, path_templates: &PathTemplateConfig) -> Result<WebConfig, ConfigError> {
        let cfgpath = cfgpath.display();
        let invalid = |key: &str, reason: String| {
            ConfigError::InvalidValue(format!(
                "Invalid value for web.{key} in configuration file ({cfgpath}): {reason}"
            ))
        };

        let host = match data.remove("host") {
            None => "127.0.0.1".to_owned(),
            Some(Value::String(host)) if !host.is_empty() => host,
            Some(host) => return Err(invalid("host", format!("Must be an address: got {}", repr(&host)))),
        };
        let port = match data.remove("port") {
            None => 6871,
            Some(port) => match &port {
                Value::Integer(n) => u16::try_from(*n).ok(),
                _ => None,
            }
            .ok_or_else(|| invalid("port", format!("Must be a port number: got {}", repr(&port))))?,
        };
        let allowed_hosts = match data.remove("allowed_hosts") {
            None => vec![],
            Some(hosts) => {
                string_list(hosts, "Each host must be of type str").map_err(|e| invalid("allowed_hosts", e))?
            }
        };

        let mut views: Vec<WebViewConfig> = vec![];
        let rawviews = match data.remove("views") {
            None => vec![],
            Some(Value::Array(rawviews)) => rawviews,
            Some(rawviews) => {
                return Err(invalid(
                    "views",
                    format!("Must be a list of views: got {}", type_name(&rawviews)),
                ));
            }
        };
        let mut leftover_views = vec![];
        for (i, rawview) in rawviews.into_iter().enumerate() {
            let invalid_view = |reason: String| invalid("views", format!("view {}: {reason}", i + 1));
            let Value::Table(mut rawview) = rawview else {
                return Err(invalid_view(format!(
                    "Each view must be a table: got {}",
                    type_name(&rawview)
                )));
            };
            let view = WebViewConfig::parse(&mut rawview).map_err(&invalid_view)?;
            if views.iter().any(|v| v.name == view.name) {
                return Err(invalid_view(format!(
                    "`name` must be unique: got multiple views named {}",
                    repr_str(&view.name)
                )));
            }
            views.push(view);
            if !rawview.is_empty() {
                leftover_views.push(Value::Table(rawview));
            }
        }
        if !leftover_views.is_empty() {
            data.insert("views".to_owned(), Value::Array(leftover_views));
        }
        if views.is_empty() {
            views = WebViewConfig::defaults(path_templates);
        }

        let ui = match data.get_mut("ui") {
            None => WebUiConfig::default(),
            Some(Value::Table(ui)) => {
                let parsed = WebUiConfig::parse(ui).map_err(|(key, reason)| invalid(&format!("ui.{key}"), reason))?;
                if ui.is_empty() {
                    data.remove("ui");
                }
                parsed
            }
            Some(ui) => return Err(invalid("ui", format!("Must be a table: got {}", type_name(ui)))),
        };

        Ok(WebConfig {
            host,
            port,
            allowed_hosts,
            views,
            ui,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub music_source_dir: PathBuf,
    pub cache_dir: PathBuf,
    /// The number of threads that cache updates and tag writes run on. Defaults to nproc.
    pub max_proc: usize,
    pub ignore_release_directories: Vec<String>,

    pub rename_source_files: bool,
    pub extract_embedded_cover_arts: bool,
    pub max_filename_bytes: usize,
    pub cover_art_stems: Vec<String>,
    pub valid_art_exts: Vec<String>,
    pub write_parent_genres: bool,

    /// A map from parent artist -> subartists.
    pub artist_aliases_map: IndexMap<String, Vec<String>>,
    /// A map from subartist -> parent artists.
    pub artist_aliases_parents_map: IndexMap<String, Vec<String>>,

    /// A map from parent label -> sublabels.
    pub label_aliases_map: IndexMap<String, Vec<String>>,
    /// A map from sublabel -> parent labels.
    pub label_aliases_parents_map: IndexMap<String, Vec<String>>,

    pub path_templates: PathTemplateConfig,
    pub stored_metadata_rules: Vec<Rule>,

    pub vfs: VirtualFSConfig,
    pub web: WebConfig,
}

impl Config {
    /// Read the configuration file at `config_path_override`, or at the default path if None.
    pub fn parse(config_path_override: Option<&Path>) -> Result<Config, ConfigError> {
        let cfgpath = config_path_override.map_or_else(config_path, Path::to_path_buf);
        let cfgbytes = std::fs::read(&cfgpath).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                ConfigError::NotFound(format!("Configuration file not found ({})", cfgpath.display()))
            }
            _ => ConfigError::Io(e),
        })?;
        let cfgtext = String::from_utf8(cfgbytes)
            .map_err(|e| ConfigError::Decode(format!("Failed to decode configuration file: invalid UTF-8: {e}")))?;
        Self::parse_text(&cfgpath, &cfgtext)
    }

    /// Parse the text of the configuration file at `cfgpath`, which the errors name.
    pub(crate) fn parse_text(cfgpath: &Path, cfgtext: &str) -> Result<Config, ConfigError> {
        // As we parse, delete consumed values from the data table. If any are left over at the end
        // of the config, warn that unknown config keys were found.
        let mut data: Table = cfgtext
            .parse()
            .map_err(|e| ConfigError::Decode(format!("Failed to decode configuration file: invalid TOML: {e}")))?;

        let cfgdisplay = cfgpath.display();
        let invalid = |key: &str, reason: &str| {
            ConfigError::InvalidValue(format!(
                "Invalid value for {key} in configuration file ({cfgdisplay}): {reason}"
            ))
        };

        let music_source_dir = match data.remove("music_source_dir") {
            Some(Value::String(music_source_dir)) => expanduser(&music_source_dir),
            Some(_) => None,
            None => {
                return Err(ConfigError::MissingKey(format!(
                    "Missing key music_source_dir in configuration file ({cfgdisplay})"
                )));
            }
        }
        .ok_or_else(|| invalid("music_source_dir", "must be a path"))?;

        let cache_dir = match data.remove("cache_dir") {
            None => default_cache_dir(),
            Some(Value::String(cache_dir)) => expanduser(&cache_dir),
            Some(_) => None,
        }
        .ok_or_else(|| invalid("cache_dir", "must be a path"))?;
        std::fs::create_dir_all(&cache_dir).map_err(ConfigError::Io)?;

        let max_proc = match data.remove("max_proc") {
            None => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
            Some(max_proc) => {
                // A number in any of the forms that can be converted to an integer.
                let max_proc = match max_proc {
                    Value::Integer(n) => Some(n),
                    Value::Boolean(b) => Some(i64::from(b)),
                    Value::Float(f) if f.is_finite() => Some(f as i64),
                    Value::String(s) => parse_int(&s),
                    _ => None,
                };
                max_proc
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid("max_proc", "must be a positive integer"))?
            }
        };

        let (artist_aliases_map, artist_aliases_parents_map) = parse_aliases(data.remove("artist_aliases"), "artist")
            .ok_or_else(|| {
            invalid(
                "artist_aliases",
                "must be a list of { artist = str, aliases = list[str] } records",
            )
        })?;
        let (label_aliases_map, label_aliases_parents_map) = parse_aliases(data.remove("label_aliases"), "label")
            .ok_or_else(|| {
                invalid(
                    "label_aliases",
                    "must be a list of { label = str, aliases = list[str] } records",
                )
            })?;

        let parse_string_list =
            |data: &mut Table, key: &str, default: &[&str], each: &str| -> Result<Vec<String>, ConfigError> {
                match data.remove(key) {
                    None => Ok(default.iter().map(|x| (*x).to_owned()).collect()),
                    Some(value) => string_list(value, each).map_err(|e| invalid(key, &e)),
                }
            };
        let parse_bool = |data: &mut Table, key: &str| -> Result<bool, ConfigError> {
            match data.remove(key) {
                None => Ok(false),
                Some(Value::Boolean(value)) => Ok(value),
                Some(value) => Err(invalid(key, &format!("Must be a bool: got {}", type_name(&value)))),
            }
        };

        let cover_art_stems = parse_string_list(
            &mut data,
            "cover_art_stems",
            &["folder", "cover", "art", "front"],
            "Each cover art stem must be of type str",
        )?;
        let valid_art_exts = parse_string_list(
            &mut data,
            "valid_art_exts",
            &["jpg", "jpeg", "png"],
            "Each art extension must be of type str",
        )?;
        let cover_art_stems = cover_art_stems.iter().map(|x| x.to_lowercase()).collect();
        let valid_art_exts = valid_art_exts.iter().map(|x| x.to_lowercase()).collect();

        let write_parent_genres = parse_bool(&mut data, "write_parent_genres")?;
        let max_filename_bytes = match data.remove("max_filename_bytes") {
            None => 180,
            Some(Value::Integer(n)) => usize::try_from(n)
                .map_err(|_| invalid("max_filename_bytes", &format!("Must not be negative: got {n}")))?,
            Some(value) => {
                return Err(invalid(
                    "max_filename_bytes",
                    &format!("Must be an int: got {}", type_name(&value)),
                ));
            }
        };
        let rename_source_files = parse_bool(&mut data, "rename_source_files")?;
        let extract_embedded_cover_arts = parse_bool(&mut data, "extract_embedded_cover_arts")?;
        let ignore_release_directories = parse_string_list(
            &mut data,
            "ignore_release_directories",
            &[],
            "Each release directory must be of type str",
        )?;

        let stored_metadata_rules = match data.remove("stored_metadata_rules") {
            None => vec![],
            Some(Value::Array(rules)) => rules
                .iter()
                .map(|rule| parse_stored_rule(cfgpath, rule))
                .collect::<Result<Vec<_>, _>>()?,
            Some(rules) => {
                return Err(invalid(
                    "stored_metadata_rules",
                    &format!("Must be a list of rules: got {}", type_name(&rules)),
                ));
            }
        };

        let path_templates = parse_path_templates(cfgpath, &mut data)?;

        let vfs = match data.get_mut("vfs") {
            Some(Value::Table(vfs)) => VirtualFSConfig::parse(cfgpath, vfs, &path_templates)?,
            None => VirtualFSConfig::parse(cfgpath, &mut Table::new(), &path_templates)?,
            Some(vfs) => return Err(invalid("vfs", &format!("Must be a table: got {}", type_name(vfs)))),
        };

        let web = match data.get_mut("web") {
            Some(Value::Table(web)) => WebConfig::parse(cfgpath, web, &path_templates)?,
            None => WebConfig::parse(cfgpath, &mut Table::new(), &path_templates)?,
            Some(web) => return Err(invalid("web", &format!("Must be a table: got {}", type_name(web)))),
        };

        let unrecognized = unrecognized_accessors(data);
        if !unrecognized.is_empty() {
            log::warn!(
                "Unrecognized options found in configuration file: {}",
                unrecognized.join(", ")
            );
        }

        Ok(Config {
            music_source_dir,
            cache_dir,
            max_proc,
            ignore_release_directories,
            rename_source_files,
            extract_embedded_cover_arts,
            max_filename_bytes,
            cover_art_stems,
            valid_art_exts,
            write_parent_genres,
            artist_aliases_map,
            artist_aliases_parents_map,
            label_aliases_map,
            label_aliases_parents_map,
            path_templates,
            stored_metadata_rules,
            vfs,
            web,
        })
    }

    pub fn valid_cover_arts(&self) -> Vec<String> {
        let exts = &self.valid_art_exts;
        self.cover_art_stems
            .iter()
            .flat_map(|s| exts.iter().map(move |e| format!("{s}.{e}")))
            .collect()
    }

    pub fn cache_database_path(&self) -> PathBuf {
        self.cache_dir.join("cache.sqlite3")
    }

    pub fn watchdog_pid_path(&self) -> PathBuf {
        self.cache_dir.join("watchdog.pid")
    }

    /// One file per mounted virtual filesystem, named after the PID of its process.
    pub fn vfs_pids_dir(&self) -> PathBuf {
        self.cache_dir.join("vfs-pids")
    }

    pub fn web_pid_path(&self) -> PathBuf {
        self.cache_dir.join("web.pid")
    }

    /// The thumbnails that the web app makes of the cover arts. Like the read cache, they are
    /// derived from the source files and can be deleted at any time.
    pub fn web_thumbnails_dir(&self) -> PathBuf {
        self.cache_dir.join("web-thumbnails")
    }

    /// Validate all the path templates. This is expensive, so we don't do it when reading the
    /// configuration, only on demand.
    pub fn validate_path_templates_expensive(&self) -> Result<(), ConfigError> {
        self.path_templates
            .parse()
            .map_err(|e| ConfigError::InvalidValue(format!("Invalid path template in for template {}: {e}", e.key)))?;
        for (i, view) in self.vfs.views.iter().enumerate() {
            view.path_templates.parse().map_err(|e| {
                ConfigError::InvalidValue(format!(
                    "Invalid path template in vfs.views: view {} ({}): template {}: {e}",
                    i + 1,
                    view.name,
                    e.key
                ))
            })?;
        }
        Ok(())
    }
}

/// The characters that are replaced in the names of files and directories.
pub const ILLEGAL_FS_CHARS: [char; 9] = [':', '?', '<', '>', '\\', '*', '|', '"', '/'];

/// The default path of the configuration file: `config.toml` in the user's `music` config
/// directory.
pub fn config_path() -> PathBuf {
    let config_home = if cfg!(target_os = "macos") {
        home_dir().join("Library/Application Support")
    } else {
        xdg_dir("XDG_CONFIG_HOME", ".config")
    };
    config_home.join("music/config.toml")
}

/// The user's `music` cache directory. None if the user has no home directory.
fn default_cache_dir() -> Option<PathBuf> {
    let cache_home = if cfg!(target_os = "macos") {
        home_dir().join("Library/Caches")
    } else {
        xdg_dir("XDG_CACHE_HOME", ".cache")
    };
    Some(cache_home.join("music"))
}

fn xdg_dir(variable: &str, default: &str) -> PathBuf {
    match std::env::var_os(variable) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home_dir().join(default),
    }
}

fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Expand a leading `~` into the user's home directory, and drop the redundant separators and `.`
/// components. Returns None for the home directory of another user (`~name`), which we cannot look
/// up.
fn expanduser(path: &str) -> Option<PathBuf> {
    let expanded = match path.strip_prefix('~') {
        None => PathBuf::from(path),
        Some("") => home_dir(),
        // The rest must not start with a separator, or joining it would replace the home directory.
        Some(rest) => home_dir().join(rest.strip_prefix('/')?.trim_start_matches('/')),
    };
    let normalized: PathBuf = expanded.components().collect();
    Some(if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    })
}

/// A list of strings. `each` is the error for an element that is not a string.
fn string_list(value: Value, each: &str) -> Result<Vec<String>, String> {
    let Value::Array(items) = value else {
        return Err(format!("Must be a list[str]: got {}", type_name(&value)));
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::String(item) => Ok(item),
            item => Err(format!("{each}: got {}", type_name(&item))),
        })
        .collect()
}

type AliasesMap = IndexMap<String, Vec<String>>;

/// Parse a list of `{ <entity> = str, aliases = list[str] }` records into a map from the entity to
/// its aliases, and a map from each alias to the entities that it is an alias of. Returns None if
/// the value is not such a list.
fn parse_aliases(value: Option<Value>, entity: &str) -> Option<(AliasesMap, AliasesMap)> {
    let mut aliases_map = AliasesMap::new();
    let mut aliases_parents_map = AliasesMap::new();
    let entries = match value {
        None => return Some((aliases_map, aliases_parents_map)),
        Some(Value::Array(entries)) => entries,
        Some(_) => return None,
    };
    for entry in entries {
        let Value::Table(entry) = entry else {
            return None;
        };
        let Some(Value::String(name)) = entry.get(entity) else {
            return None;
        };
        let name = normalize_unicode(name).into_owned();
        let Some(Value::Array(aliases)) = entry.get("aliases") else {
            return None;
        };
        let aliases = aliases
            .iter()
            .map(|alias| match alias {
                Value::String(alias) => Some(normalize_unicode(alias).into_owned()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        for alias in &aliases {
            aliases_parents_map.entry(alias.clone()).or_default().push(name.clone());
        }
        // The last record of an entity that is listed several times is the one that counts.
        aliases_map.insert(name, aliases);
    }
    Some((aliases_map, aliases_parents_map))
}

fn parse_stored_rule(cfgpath: &Path, rule: &Value) -> Result<Rule, ConfigError> {
    let cfgpath = cfgpath.display();
    let Value::Table(table) = rule else {
        return Err(ConfigError::InvalidValue(format!(
            "Invalid value in stored_metadata_rules in configuration file ({cfgpath}): list values must be a dict: got {}",
            type_name(rule)
        )));
    };
    let missing = |key: &str| {
        ConfigError::InvalidValue(format!(
            "Missing key `{key}` in stored_metadata_rules in configuration file ({cfgpath}): rule {}",
            repr(rule)
        ))
    };
    let invalid = |key: &str, reason: &str| {
        ConfigError::InvalidValue(format!(
            "Invalid value for `{key}` in stored_metadata_rules in configuration file ({cfgpath}): rule {}: {reason}",
            repr(rule)
        ))
    };
    let strings = |key: &str, value: &Value| -> Result<Vec<String>, ConfigError> {
        let Value::Array(items) = value else {
            return Err(invalid(key, "must be a list of strings"));
        };
        items
            .iter()
            .map(|item| match item {
                Value::String(item) => Ok(item.clone()),
                item => Err(invalid(
                    key,
                    &format!("must be a list of strings: got {}", type_name(item)),
                )),
            })
            .collect()
    };

    let matcher = match table.get("matcher").ok_or_else(|| missing("matcher"))? {
        Value::String(matcher) => matcher.clone(),
        _ => return Err(invalid("matcher", "must be a string")),
    };
    let actions = strings("actions", table.get("actions").ok_or_else(|| missing("actions"))?)?;
    let ignore = match table.get("ignore") {
        Some(ignore) => strings("ignore", ignore)?,
        None => vec![],
    };

    Rule::parse(&matcher, &actions, &ignore).map_err(|e| {
        ConfigError::InvalidValue(format!(
            "Failed to parse stored_metadata_rules in configuration file ({cfgpath}): rule {}: {e}",
            repr(rule)
        ))
    })
}

/// Modifies `data` by deleting any keys read.
fn parse_path_templates(cfgpath: &Path, data: &mut Table) -> Result<PathTemplateConfig, ConfigError> {
    let cfgpath = cfgpath.display();
    let invalid = |key: &str, reason: &str, value: &Value| {
        ConfigError::InvalidValue(format!(
            "Invalid value for {key} in configuration file ({cfgpath}): Must be a {reason}: got {}",
            type_name(value)
        ))
    };
    let tmpl_config = match data.get_mut("path_templates") {
        None => return Ok(PathTemplateConfig::default()),
        Some(Value::Table(tmpl_config)) => tmpl_config,
        Some(value) => return Err(invalid("path_templates", "table", value)),
    };

    // Read the templates that are set on a triad into it, and delete the triad if nothing is left.
    let mut parse_triad = |key: &str, triad: &mut PathTemplateTriad| -> Result<(), ConfigError> {
        let table = match tmpl_config.get_mut(key) {
            None => return Ok(()),
            Some(Value::Table(table)) => table,
            Some(value) => return Err(invalid(&format!("path_templates.{key}"), "table", value)),
        };
        for (name, template) in [
            ("release", &mut triad.release),
            ("track", &mut triad.track),
            ("all_tracks", &mut triad.all_tracks),
        ] {
            match table.remove(name) {
                None => {}
                Some(Value::String(text)) => *template = PathTemplate::new(text),
                Some(value) => return Err(invalid(&format!("path_templates.{key}.{name}"), "string", &value)),
            }
        }
        if table.is_empty() {
            tmpl_config.remove(key);
        }
        Ok(())
    };

    // Get the potential default template before evaluating the rest.
    let mut default_templates = PathTemplateTriad::default();
    parse_triad("default", &mut default_templates)?;

    let mut path_templates = PathTemplateConfig::with_defaults(&default_templates);
    parse_triad("source", &mut path_templates.source)?;
    parse_triad("releases", &mut path_templates.releases)?;
    parse_triad("releases_favorite", &mut path_templates.releases_favorite)?;
    parse_triad("releases_new", &mut path_templates.releases_new)?;
    parse_triad("releases_added_on", &mut path_templates.releases_added_on)?;
    parse_triad("releases_released_on", &mut path_templates.releases_released_on)?;
    parse_triad("artists", &mut path_templates.artists)?;
    parse_triad("genres", &mut path_templates.genres)?;
    parse_triad("descriptors", &mut path_templates.descriptors)?;
    parse_triad("labels", &mut path_templates.labels)?;
    parse_triad("loose_tracks", &mut path_templates.loose_tracks)?;
    parse_triad("collages", &mut path_templates.collages)?;

    match tmpl_config.remove("playlists") {
        None => {}
        Some(Value::String(text)) => path_templates.playlists = PathTemplate::new(text),
        Some(value) => return Err(invalid("path_templates.playlists", "string", &value)),
    }
    if tmpl_config.is_empty() {
        data.remove("path_templates");
    }
    Ok(path_templates)
}

/// The dotted paths of the values that are left over in `data`, which are the ones that no option
/// consumed.
fn unrecognized_accessors(data: Table) -> Vec<String> {
    let mut unrecognized = vec![];
    // Do a DFS over the data keys to assemble the list of unknown keys. State is a tuple of
    // ("accessor", node).
    let mut dfs_state = vec![(String::new(), Value::Table(data))];
    while let Some((accessor, node)) = dfs_state.pop() {
        match node {
            Value::Table(table) => {
                for (k, v) in table {
                    let child_accessor = if accessor.is_empty() {
                        k
                    } else {
                        format!("{accessor}.{k}")
                    };
                    dfs_state.push((child_accessor, v));
                }
            }
            _ => unrecognized.push(accessor),
        }
    }
    unrecognized
}

/// The type of a value, as error messages have always named it: by its Python class.
fn type_name(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "<class 'str'>",
        Value::Integer(_) => "<class 'int'>",
        Value::Float(_) => "<class 'float'>",
        Value::Boolean(_) => "<class 'bool'>",
        Value::Datetime(datetime) => match (datetime.date, datetime.time) {
            (Some(_), None) => "<class 'datetime.date'>",
            (None, _) => "<class 'datetime.time'>",
            (Some(_), Some(_)) => "<class 'datetime.datetime'>",
        },
        Value::Array(_) => "<class 'list'>",
        Value::Table(_) => "<class 'dict'>",
    }
}

/// A value, as error messages have always shown it: as its Python repr.
fn repr(value: &Value) -> String {
    match value {
        Value::String(x) => repr_str(x),
        Value::Integer(x) => x.to_string(),
        Value::Float(x) => repr_float(*x),
        Value::Boolean(true) => "True".to_owned(),
        Value::Boolean(false) => "False".to_owned(),
        Value::Datetime(x) => repr_datetime(x),
        Value::Array(xs) => format!("[{}]", xs.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Table(xs) => {
            let items = xs.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v)));
            format!("{{{}}}", items.collect::<Vec<_>>().join(", "))
        }
    }
}

fn repr_datetime(x: &toml::value::Datetime) -> String {
    let mut args: Vec<String> = vec![];
    if let Some(date) = x.date {
        args.extend([date.year.to_string(), date.month.to_string(), date.day.to_string()]);
    }
    if let Some(time) = x.time {
        args.extend([time.hour.to_string(), time.minute.to_string()]);
        // The trailing zero parts are omitted.
        let second = time.second.unwrap_or(0);
        let microsecond = time.nanosecond.unwrap_or(0) / 1000;
        if second != 0 || microsecond != 0 {
            args.push(second.to_string());
        }
        if microsecond != 0 {
            args.push(microsecond.to_string());
        }
    }
    match x.offset {
        None => {}
        Some(toml::value::Offset::Z | toml::value::Offset::Custom { minutes: 0 }) => {
            args.push("tzinfo=datetime.timezone.utc".to_owned());
        }
        Some(toml::value::Offset::Custom { minutes }) => {
            // A negative timedelta is a negative number of days and a positive number of seconds.
            let seconds = i32::from(minutes) * 60;
            let timedelta = if seconds < 0 {
                format!("days=-1, seconds={}", seconds + 86400)
            } else {
                format!("seconds={seconds}")
            };
            args.push(format!("tzinfo=datetime.timezone(datetime.timedelta({timedelta}))"));
        }
    }
    let class = match (x.date, x.time) {
        (Some(_), None) => "date",
        (None, _) => "time",
        (Some(_), Some(_)) => "datetime",
    };
    format!("datetime.{class}({})", args.join(", "))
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
                "music-config-test-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn config_path(&self) -> PathBuf {
            self.0.join("config.toml")
        }

        /// Parse a configuration that consists of the required keys and `extra`.
        fn parse(&self, extra: &str) -> Result<Config, ConfigError> {
            let required = format!(
                "music_source_dir = \"{0}/source\"\ncache_dir = \"{0}/cache\"\nvfs.mount_dir = \"{0}/mount\"\n",
                self.0.display()
            );
            self.parse_file(&format!("{required}{extra}"))
        }

        fn parse_file(&self, text: &str) -> Result<Config, ConfigError> {
            std::fs::write(self.config_path(), text).unwrap();
            Config::parse(Some(&self.config_path()))
        }

        /// The message of the InvalidValue error that parsing `extra` fails with, without the part
        /// that names the configuration file.
        fn invalid(&self, extra: &str) -> String {
            match self.parse(extra) {
                Err(ConfigError::InvalidValue(message)) => message.replace(
                    &format!(" in configuration file ({})", self.config_path().display()),
                    "",
                ),
                Err(e) => panic!("expected an invalid value for {extra:?}, got {e:?}"),
                Ok(_) => panic!("expected an invalid value for {extra:?}, got a configuration"),
            }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_expanduser() {
        let home = home_dir();
        assert_eq!(expanduser("~"), Some(home.clone()));
        assert_eq!(expanduser("~/"), Some(home.clone()));
        assert_eq!(expanduser("~/Music"), Some(home.join("Music")));
        assert_eq!(expanduser("~//Music/./a//b/"), Some(home.join("Music/a/b")));
        assert_eq!(expanduser("~someone/Music"), None);
        assert_eq!(expanduser("/a//b/./c/"), Some(PathBuf::from("/a/b/c")));
        assert_eq!(expanduser("a/~/b"), Some(PathBuf::from("a/~/b")));
        assert_eq!(expanduser(""), Some(PathBuf::from(".")));
    }

    #[test]
    fn test_config_minimal() {
        let dir = TestDir::new();
        let c = dir.parse("").unwrap();
        assert_eq!(c.music_source_dir, dir.0.join("source"));
        assert_eq!(c.cache_dir, dir.0.join("cache"));
        // The cache directory is created.
        assert!(c.cache_dir.is_dir());
        assert!(c.max_proc >= 1);
        assert_eq!(c.ignore_release_directories, Vec::<String>::new());
        assert!(!c.rename_source_files);
        assert!(!c.extract_embedded_cover_arts);
        assert_eq!(c.max_filename_bytes, 180);
        assert_eq!(c.cover_art_stems, ["folder", "cover", "art", "front"]);
        assert_eq!(c.valid_art_exts, ["jpg", "jpeg", "png"]);
        assert!(c.artist_aliases_map.is_empty());
        assert!(c.stored_metadata_rules.is_empty());
        assert_eq!(c.path_templates, PathTemplateConfig::default());
        assert_eq!(c.vfs.mount_dir, dir.0.join("mount"));
        assert_eq!(c.vfs.views, VirtualViewConfig::defaults(&c.path_templates));
        assert_eq!(c.vfs.artists_whitelist, None);
        assert_eq!(c.vfs.pinned_prefix, "!");
        assert_eq!(c.cache_database_path(), dir.0.join("cache/cache.sqlite3"));
        assert_eq!(c.validate_path_templates_expensive().map_err(|e| e.to_string()), Ok(()));
    }

    #[test]
    fn test_config_full() {
        let dir = TestDir::new();
        let c = dir
            .parse(
                r#"
                max_proc = 8
                vfs.artists_blacklist = ["www"]
                vfs.genres_whitelist = ["xxx"]
                vfs.labels_pinned = ["zzz"]
                vfs.pinned_prefix = "@"
                vfs.hide_genres_with_only_new_releases = true
                artist_aliases = [
                    { artist = "Abakus", aliases = ["Cinnamon Chasers"] },
                    { artist = "tripleS", aliases = ["EVOLution", "LOVElution", "+(KR)ystal Eyes", "Acid Angel From Asia", "Acid Eyes"] },
                    { artist = "Cinnamon Chasers", aliases = ["Abakus"] },
                ]
                label_aliases = [{ label = "BIGHIT", aliases = ["HYBE"] }]
                cover_art_stems = ["aa", "bb"]
                valid_art_exts = ["TIFF"]
                write_parent_genres = true
                max_filename_bytes = 255
                ignore_release_directories = ["dummy boy"]
                rename_source_files = true
                extract_embedded_cover_arts = true

                [[stored_metadata_rules]]
                matcher = "tracktitle:lala"
                actions = ["replace:hihi"]

                [[stored_metadata_rules]]
                matcher = "trackartist[main]:haha"
                actions = ["replace:bibi", "split: "]
                ignore = ["releasetitle:blabla"]

                [path_templates]
                default.release = "{{ releasetitle }}"
                source.track = "{{ tracktitle }}"
                playlists = "{{ position }}"

                [[vfs.views]]
                name = "Jazz"
                entity = "release"
                matcher = "genre:Jazz"
                path_templates.release = "{{ releasetitle }} (jazz)"

                [[vfs.views]]
                name = "Collages"
                entity = "collage"
                "#,
            )
            .unwrap();
        assert_eq!(c.max_proc, 8);
        // The aliases are indexed in both directions, in the order that they are written.
        assert_eq!(
            c.artist_aliases_map.keys().collect::<Vec<_>>(),
            ["Abakus", "tripleS", "Cinnamon Chasers"]
        );
        assert_eq!(c.artist_aliases_map["Abakus"], ["Cinnamon Chasers"]);
        assert_eq!(c.artist_aliases_parents_map["Cinnamon Chasers"], ["Abakus"]);
        assert_eq!(c.artist_aliases_parents_map["Abakus"], ["Cinnamon Chasers"]);
        assert_eq!(c.artist_aliases_parents_map["Acid Eyes"], ["tripleS"]);
        assert_eq!(c.label_aliases_map["BIGHIT"], ["HYBE"]);
        assert_eq!(c.label_aliases_parents_map["HYBE"], ["BIGHIT"]);
        assert_eq!(c.cover_art_stems, ["aa", "bb"]);
        // Extensions are lowercased.
        assert_eq!(c.valid_art_exts, ["tiff"]);
        assert_eq!(c.valid_cover_arts(), ["aa.tiff", "bb.tiff"]);
        assert!(c.write_parent_genres);
        assert_eq!(c.max_filename_bytes, 255);
        assert_eq!(c.ignore_release_directories, ["dummy boy"]);
        assert!(c.rename_source_files);
        assert!(c.extract_embedded_cover_arts);
        let strings = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            c.stored_metadata_rules,
            [
                Rule::parse("tracktitle:lala", &strings(&["replace:hihi"]), &[]).unwrap(),
                Rule::parse(
                    "trackartist[main]:haha",
                    &strings(&["replace:bibi", "split: "]),
                    &strings(&["releasetitle:blabla"]),
                )
                .unwrap(),
            ]
        );
        // The default templates apply to every view, and are overridden per view.
        assert_eq!(c.path_templates.source.release.text, "{{ releasetitle }}");
        assert_eq!(c.path_templates.source.track.text, "{{ tracktitle }}");
        assert_eq!(c.path_templates.genres.release.text, "{{ releasetitle }}");
        assert_eq!(c.path_templates.genres.track, PathTemplateTriad::default().track);
        assert_eq!(
            c.path_templates.collages.release.text,
            "{{ position }}. {{ releasetitle }}"
        );
        assert_eq!(c.path_templates.playlists.text, "{{ position }}");
        assert_eq!(c.vfs.artists_blacklist, Some(strings(&["www"])));
        assert_eq!(c.vfs.genres_whitelist, Some(strings(&["xxx"])));
        assert_eq!(c.vfs.labels_pinned, ["zzz"]);
        assert_eq!(c.vfs.pinned_prefix, "@");
        assert!(c.vfs.hide_genres_with_only_new_releases);
        assert!(!c.vfs.hide_labels_with_only_new_releases);
        assert_eq!(
            c.vfs.views,
            [
                VirtualViewConfig {
                    name: "Jazz".to_owned(),
                    entity: VirtualViewEntity::Release,
                    matcher: Some(Matcher::parse("genre:Jazz", "matcher").unwrap()),
                    path_templates: PathTemplateTriad {
                        release: PathTemplate::new("{{ releasetitle }} (jazz)"),
                        ..c.path_templates.releases.clone()
                    },
                },
                VirtualViewConfig {
                    name: "Collages".to_owned(),
                    entity: VirtualViewEntity::Collage,
                    matcher: None,
                    path_templates: VirtualViewConfig::default_templates(VirtualViewEntity::Collage, &c.path_templates),
                },
            ]
        );
    }

    #[test]
    fn test_config_file_errors() {
        let dir = TestDir::new();
        let missing = dir.0.join("nope.toml");
        match Config::parse(Some(&missing)) {
            Err(ConfigError::NotFound(message)) => {
                assert_eq!(message, format!("Configuration file not found ({})", missing.display()));
            }
            result => panic!("{result:?}"),
        }
        assert!(
            matches!(dir.parse_file("music_source_dir = "), Err(ConfigError::Decode(m)) if m.starts_with("Failed to decode configuration file: invalid TOML: "))
        );
        std::fs::write(dir.config_path(), b"music_source_dir = \"\xff\"").unwrap();
        assert!(matches!(
            Config::parse(Some(&dir.config_path())),
            Err(ConfigError::Decode(m)) if m.starts_with("Failed to decode configuration file: invalid UTF-8: ")
        ));
        for text in ["", "cache_dir = '/tmp'"] {
            match dir.parse_file(text) {
                Err(ConfigError::MissingKey(message)) => assert_eq!(
                    message,
                    format!(
                        "Missing key music_source_dir in configuration file ({})",
                        dir.config_path().display()
                    )
                ),
                result => panic!("{result:?}"),
            }
        }
        match dir.parse_file("music_source_dir = '/tmp'") {
            Err(ConfigError::MissingKey(message)) => {
                assert!(message.starts_with("Missing key vfs.mount_dir "), "{message}")
            }
            result => panic!("{result:?}"),
        }
    }

    #[test]
    fn test_config_invalid_values() {
        let dir = TestDir::new();
        let cases = [
            (
                "max_proc = 'lalala'",
                "Invalid value for max_proc: must be a positive integer",
            ),
            ("max_proc = 0", "Invalid value for max_proc: must be a positive integer"),
            (
                "max_proc = -3",
                "Invalid value for max_proc: must be a positive integer",
            ),
            (
                "artist_aliases = 'lalala'",
                "Invalid value for artist_aliases: must be a list of { artist = str, aliases = list[str] } records",
            ),
            (
                "artist_aliases = [{ artist = 'a', aliases = 'b' }]",
                "Invalid value for artist_aliases: must be a list of { artist = str, aliases = list[str] } records",
            ),
            (
                "label_aliases = [{ label = 'a', aliases = [1] }]",
                "Invalid value for label_aliases: must be a list of { label = str, aliases = list[str] } records",
            ),
            (
                "cover_art_stems = 'lalala'",
                "Invalid value for cover_art_stems: Must be a list[str]: got <class 'str'>",
            ),
            (
                "cover_art_stems = ['a', 1]",
                "Invalid value for cover_art_stems: Each cover art stem must be of type str: got <class 'int'>",
            ),
            (
                "valid_art_exts = [true]",
                "Invalid value for valid_art_exts: Each art extension must be of type str: got <class 'bool'>",
            ),
            (
                "write_parent_genres = 'lalala'",
                "Invalid value for write_parent_genres: Must be a bool: got <class 'str'>",
            ),
            (
                "max_filename_bytes = 1.5",
                "Invalid value for max_filename_bytes: Must be an int: got <class 'float'>",
            ),
            (
                "rename_source_files = 1",
                "Invalid value for rename_source_files: Must be a bool: got <class 'int'>",
            ),
            (
                "ignore_release_directories = [[]]",
                "Invalid value for ignore_release_directories: Each release directory must be of type str: got <class 'list'>",
            ),
            (
                "stored_metadata_rules = 'lalala'",
                "Invalid value for stored_metadata_rules: Must be a list of rules: got <class 'str'>",
            ),
            (
                "stored_metadata_rules = ['lalala']",
                "Invalid value in stored_metadata_rules: list values must be a dict: got <class 'str'>",
            ),
            (
                "stored_metadata_rules = [{ matcher = 'tracktitle:y', actions = ['invalid'] }]",
                "Failed to parse stored_metadata_rules: rule {'matcher': 'tracktitle:y', 'actions': ['invalid']}: Failed to parse action 1, invalid syntax:\n\n    invalid\n    ^\n    Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.\n",
            ),
            (
                "vfs.artists_whitelist = ['a']\nvfs.artists_blacklist = ['b']",
                "Cannot specify both vfs.artists_whitelist and vfs.artists_blacklist: must specify only one or the other",
            ),
            (
                "vfs.descriptors_whitelist = ['a']\nvfs.descriptors_blacklist = ['b']",
                "Cannot specify both vfs.descriptors_whitelist and vfs.descriptors_blacklist: must specify only one or the other",
            ),
            (
                "vfs.genres_pinned = 'a'",
                "Invalid value for vfs.genres_pinned: Must be a list[str]: got <class 'str'>",
            ),
            (
                "vfs.pinned_prefix = ''",
                "Invalid value for vfs.pinned_prefix: Must not be empty",
            ),
            (
                "vfs.pinned_prefix = 'a/b'",
                "Invalid value for vfs.pinned_prefix: Must not contain characters that are illegal in filenames: got 'a/b'",
            ),
            (
                "vfs.hide_labels_with_only_new_releases = 'x'",
                "Invalid value for vfs.hide_labels_with_only_new_releases: Must be a bool: got <class 'str'>",
            ),
        ];
        for (extra, expected) in cases {
            assert_eq!(dir.invalid(extra), expected, "parsing {extra:?}");
        }
    }

    #[test]
    fn test_config_validate_path_templates_expensive() {
        let dir = TestDir::new();
        let validate = |extra: &str| match dir.parse(extra).unwrap().validate_path_templates_expensive() {
            Err(ConfigError::InvalidValue(message)) => message,
            result => panic!("expected an invalid template for {extra:?}, got {result:?}"),
        };
        // Templates are not validated when the configuration is read: only on demand.
        assert_eq!(
            validate("path_templates.source.release = '{% if %}'"),
            "Invalid path template in for template source.release: Failed to compile template: syntax error: unexpected end of block (line 1)"
        );
        assert_eq!(
            validate("path_templates.default.track = '{{ tracktitle | nope }}'"),
            "Invalid path template in for template source.track: Failed to compile template: unknown filter: filter nope is unknown (line 1)"
        );
        assert_eq!(
            validate("path_templates.playlists = '{{ tracktitle is nope }}'"),
            "Invalid path template in for template playlists: Failed to compile template: unknown test: test nope is unknown (line 1)"
        );
        assert_eq!(
            validate(
                "[[vfs.views]]\nname = 'a'\nentity = 'artist'\n[[vfs.views]]\nname = 'b'\nentity = 'release'\npath_templates.track = '{{ nope() }}'"
            ),
            "Invalid path template in vfs.views: view 2 (b): template track: Failed to compile template: unknown function: nope is unknown (line 1)"
        );
    }

    #[test]
    fn test_config_invalid_views() {
        let dir = TestDir::new();
        let view = |body: &str| dir.invalid(&format!("[[vfs.views]]\n{body}"));
        for (body, expected_part) in [
            ("entity = 'release'", "name"),
            ("name = 'a'", "entity"),
            ("name = 'a'\nentity = 'nope'", "entity"),
            ("name = 'a/b'\nentity = 'release'", "name"),
            (
                "name = 'a'\nentity = 'collage'\nmatcher = 'genre:x'",
                "`matcher` is not supported for collage views",
            ),
            (
                "name = 'a'\nentity = 'release'\nmatcher = 'invalid'",
                "Failed to parse matcher, invalid syntax:\n\n    invalid\n    ^\n    Invalid tag: must be one of {",
            ),
            (
                "name = 'a'\nentity = 'release'\npath_templates.release = 3",
                "`path_templates.release` must be a str",
            ),
            (
                "name = 'a'\nentity = 'release'\npath_templates = 3",
                "`path_templates` must be a table",
            ),
            (
                "name = 'a'\nentity = 'release'\n[[vfs.views]]\nname = 'a'\nentity = 'artist'",
                "a",
            ),
        ] {
            let message = view(body);
            assert!(
                message.starts_with("Invalid value for vfs.views"),
                "{body:?}: {message}"
            );
            assert!(message.contains(expected_part), "{body:?}: {message}");
        }
    }

    #[test]
    fn test_config_stored_metadata_rules_boolean_expression() {
        use crate::rule_parser::{Matcher, Pattern, Tag};

        let dir = TestDir::new();
        let m = |tag: Tag, needle: &str, case_insensitive: bool| {
            MatcherExpression::Matcher(Matcher::new([tag], Pattern::new(needle, case_insensitive)))
        };
        let not = |x: MatcherExpression| MatcherExpression::Not(Box::new(x));

        // Boolean expressions can be split over multiple lines with multi-line strings. Literal
        // strings (single quotes) keep double quotes and backslashes as they are, basic strings
        // (double quotes) need them escaped.
        let c = dir
            .parse(
                r#"
[[stored_metadata_rules]]
matcher = """
(genre:^K-Pop$ or "genre:^Dream Pop$")
and not label:"^SM Entertainment$"
"""
actions = ["genre/add:Pop"]
ignore = ["""
releasetitle:Live
or not releasetype:^album$
"""]

[[stored_metadata_rules]]
matcher = '''
not (
    tracktitle:"^Intro$" and
    not 'releaseartist:^Guns N'' Roses$'
) or
    tracktitle:'(Live)$':i
'''
actions = ["tracktitle/replace:x"]

[[stored_metadata_rules]]
matcher = "not \"tracktitle:^The \"\"Best\"\" Song$\" and genre:'not'"
actions = ["genre/replace:Best"]
"#,
            )
            .unwrap();
        let rules = &c.stored_metadata_rules;
        let parsed: Vec<_> = rules.iter().map(|r| (r.matcher.clone(), r.ignore.clone())).collect();
        assert_eq!(
            parsed,
            [
                (
                    MatcherExpression::And(vec![
                        MatcherExpression::Or(vec![
                            m(Tag::Genre, "^K-Pop$", false),
                            m(Tag::Genre, "^Dream Pop$", false)
                        ]),
                        not(m(Tag::Label, "^SM Entertainment$", false)),
                    ]),
                    vec![MatcherExpression::Or(vec![
                        m(Tag::ReleaseTitle, "Live", false),
                        not(m(Tag::ReleaseType, "^album$", false)),
                    ])],
                ),
                (
                    MatcherExpression::Or(vec![
                        not(MatcherExpression::And(vec![
                            m(Tag::TrackTitle, "^Intro$", false),
                            not(Matcher::parse("\"releaseartist:^Guns N' Roses$\"", "matcher").unwrap()),
                        ])),
                        m(Tag::TrackTitle, "(Live)$", true),
                    ]),
                    vec![],
                ),
                (
                    MatcherExpression::And(vec![
                        not(m(Tag::TrackTitle, "^The \"Best\" Song$", false)),
                        m(Tag::Genre, "not", false),
                    ]),
                    vec![],
                ),
            ]
        );
        // Stored rules print on a single line, which parses back into the same rule.
        let printed: Vec<String> = rules.iter().map(|r| r.matcher.to_string()).collect();
        assert_eq!(
            printed,
            [
                "(genre:^K-Pop$ or \"genre:^Dream Pop$\") and not \"label:^SM Entertainment$\"",
                "not (tracktitle:^Intro$ and not \"releaseartist:^Guns N' Roses$\") or \"tracktitle:(Live)$:i\"",
                "not \"tracktitle:^The \"\"Best\"\" Song$\" and genre:not",
            ]
        );
        for (rule, printed) in rules.iter().zip(&printed) {
            assert_eq!(Matcher::parse(printed, "matcher").unwrap(), rule.matcher);
        }

        // A syntax error in a multi-line matcher points into the line that it is on.
        let message = dir.invalid(
            "[[stored_metadata_rules]]\nmatcher = \"\"\"\ngenre:^K-Pop$\nand (genre:^Dream Pop$ or label:x)\n\"\"\"\nactions = [\"genre/add:Pop\"]\n",
        );
        assert_eq!(
            message.split_once("Failed to parse matcher").unwrap().1,
            ", invalid syntax:\n\n    and (genre:^Dream Pop$ or label:x)\n                      ^\n                      Expected `and` or `or` between matchers. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.\n"
        );
        // As does one in an ignore matcher.
        let message = dir.invalid(
            "[[stored_metadata_rules]]\nmatcher = \"genre:^K-Pop$\"\nactions = [\"genre/add:Pop\"]\nignore = [\"\"\"\nreleasetitle:Live or\nnot\n\"\"\"]\n",
        );
        assert_eq!(
            message.split_once("Failed to parse ignore").unwrap().1,
            ", invalid syntax:\n\n    not\n       ^\n       Expected a matcher, found end of string.\n"
        );
    }

    /// Names in the configuration file are normalized the same way as the tags.
    #[test]
    fn test_config_normalizes_unicode() {
        use crate::rule_parser::Matcher;

        let (nfc, nfd) = ("Hall\u{e9}", "Halle\u{301}");
        let dir = TestDir::new();
        let c = dir
            .parse(&format!(
                r#"
artist_aliases = [{{ artist = "{nfd}", aliases = ["{nfd} 2"] }}]
label_aliases = [{{ label = "{nfd}", aliases = ["{nfd} 2"] }}]
vfs.artists_whitelist = ["{nfd}"]
vfs.labels_blacklist = ["{nfd}"]
vfs.artists_pinned = ["{nfd}"]
vfs.views = [{{ name = "{nfd}", entity = "artist", matcher = "artist:{nfd}" }}]
"#
            ))
            .unwrap();
        let map = |key: &str, value: &str| IndexMap::from([(key.to_string(), vec![value.to_string()])]);
        let alias = format!("{nfc} 2");
        assert_eq!(c.artist_aliases_map, map(nfc, &alias));
        assert_eq!(c.artist_aliases_parents_map, map(&alias, nfc));
        assert_eq!(c.label_aliases_map, map(nfc, &alias));
        assert_eq!(c.label_aliases_parents_map, map(&alias, nfc));
        assert_eq!(c.vfs.artists_whitelist, Some(vec![nfc.to_string()]));
        assert_eq!(c.vfs.labels_blacklist, Some(vec![nfc.to_string()]));
        assert_eq!(c.vfs.artists_pinned, [nfc]);
        assert_eq!(c.vfs.views.len(), 1);
        assert_eq!(c.vfs.views[0].name, nfc);
        assert_eq!(
            c.vfs.views[0].matcher,
            Some(Matcher::parse(&format!("artist:{nfc}"), "matcher").unwrap())
        );
    }

    /// Whitelists and blacklists are mutually exclusive, so the full configuration cannot have both.
    #[test]
    fn test_config_whitelist() {
        let dir = TestDir::new();
        let c = dir
            .parse(
                r#"
vfs.artists_whitelist = [ "www" ]
vfs.genres_whitelist = [ "xxx" ]
vfs.descriptors_whitelist = [ "yyy" ]
vfs.labels_whitelist = [ "zzz" ]
"#,
            )
            .unwrap();
        let list = |x: &str| Some(vec![x.to_string()]);
        assert_eq!(c.vfs.artists_whitelist, list("www"));
        assert_eq!(c.vfs.genres_whitelist, list("xxx"));
        assert_eq!(c.vfs.descriptors_whitelist, list("yyy"));
        assert_eq!(c.vfs.labels_whitelist, list("zzz"));
        assert_eq!(c.vfs.artists_blacklist, None);
        assert_eq!(c.vfs.genres_blacklist, None);
        assert_eq!(c.vfs.descriptors_blacklist, None);
        assert_eq!(c.vfs.labels_blacklist, None);
        assert!(c.vfs.artists_pinned.is_empty());
        assert!(c.vfs.genres_pinned.is_empty());
        assert!(c.vfs.descriptors_pinned.is_empty());
        assert!(c.vfs.labels_pinned.is_empty());
        assert_eq!(c.vfs.pinned_prefix, "!");
    }

    /// The docs define the default views as a config that users can copy and modify. Keep them in
    /// sync.
    #[test]
    fn test_config_default_views_match_documentation() {
        let docs =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/VIRTUAL_FILESYSTEM.md")).unwrap();
        let (_, rest) = docs.split_once("# The default views.\n").unwrap();
        let (documented, _) = rest.split_once("```").unwrap();

        let dir = TestDir::new();
        let views = |extra: &str| -> Vec<(String, VirtualViewEntity, String, Vec<String>)> {
            let c = dir.parse(extra).unwrap();
            c.validate_path_templates_expensive().unwrap();
            c.vfs
                .views
                .iter()
                .map(|v| {
                    let t = &v.path_templates;
                    let keys = if v.entity == VirtualViewEntity::Playlist {
                        vec![&t.track]
                    } else {
                        vec![&t.release, &t.track, &t.all_tracks]
                    };
                    (
                        v.name.clone(),
                        v.entity,
                        v.matcher.as_ref().map(|m| m.to_string()).unwrap_or_default(),
                        // Whitespace is collapsed when a template is evaluated.
                        keys.iter()
                            .map(|x| x.text.split_whitespace().collect::<Vec<_>>().join(" "))
                            .collect(),
                    )
                })
                .collect()
        };
        let defaults = views("");
        assert!(!defaults.is_empty());
        assert_eq!(views(documented), defaults);
    }

    #[test]
    fn test_config_views_validation() {
        let dir = TestDir::new();
        let error = |views: &str| {
            let message = dir.invalid(views);
            message
                .strip_prefix("Invalid value for vfs.views: ")
                .unwrap_or_else(|| panic!("{message}"))
                .to_string()
        };
        let ok = "[[vfs.views]]\nname = \"x\"\nentity = \"release\"\n";
        assert_eq!(error("vfs.views = 1"), "Must be a list of views: got <class 'int'>");
        assert_eq!(
            error("vfs.views = [1]"),
            "view 1: Each view must be a table: got <class 'int'>"
        );
        assert_eq!(
            error(&format!("{ok}[[vfs.views]]\nname = \"y\"")),
            "view 2: Missing key `entity`"
        );
        assert_eq!(
            error(&format!("{ok}{ok}")),
            "view 2: `name` must be unique: got multiple views named 'x'"
        );
        assert_eq!(
            error("[[vfs.views]]\nname = \"x/y\"\nentity = \"release\""),
            "view 1: `name` must be a valid directory name: got 'x/y'"
        );
        assert_eq!(
            error("[[vfs.views]]\nname = \"x\"\nentity = \"lalala\""),
            "view 1: `entity` must be one of release, track, artist, genre, descriptor, label, collage, playlist: got 'lalala'"
        );
        assert!(
            error(&format!("{ok}matcher = \"lalala:x\"")).contains("view 1: Failed to parse matcher, invalid syntax")
        );
        for entity in ["collage", "playlist"] {
            assert_eq!(
                error(&format!(
                    "[[vfs.views]]\nname = \"x\"\nentity = \"{entity}\"\nmatcher = \"new:^true$\""
                )),
                format!("view 1: `matcher` is not supported for {entity} views")
            );
        }
        assert_eq!(
            error(&format!("{ok}path_templates.track = 1")),
            "view 1: `path_templates.track` must be a str: got <class 'int'>"
        );

        // Templates are only validated on demand.
        let c = dir.parse(&format!("{ok}path_templates.track = \"{{{{ x\"")).unwrap();
        let e = c.validate_path_templates_expensive().unwrap_err().to_string();
        assert!(
            e.contains("Invalid path template in vfs.views: view 1 (x): template track"),
            "{e}"
        );

        // Unrecognized keys are not errors. A track view has no release directories, so it has no
        // release template.
        dir.parse("[[vfs.views]]\nname = \"x\"\nentity = \"track\"\nhello = 1\npath_templates.release = \"x\"")
            .unwrap();
    }

    #[test]
    fn test_config_value_validation() {
        let dir = TestDir::new();
        // The required keys are validated too.
        let file_error = |text: &str| dir.parse_file(text).unwrap_err().to_string();
        let path = dir.config_path();
        let path = path.display();
        assert_eq!(
            file_error("music_source_dir = 123"),
            format!("Invalid value for music_source_dir in configuration file ({path}): must be a path")
        );
        assert_eq!(
            file_error("music_source_dir = '/'\nvfs.mount_dir = '/'\ncache_dir = 123"),
            format!("Invalid value for cache_dir in configuration file ({path}): must be a path")
        );
        assert_eq!(
            file_error("music_source_dir = '/'\nvfs.mount_dir = 123"),
            format!("Invalid value for vfs.mount_dir in configuration file ({path}): must be a path")
        );

        const ARTIST_ALIASES: &str =
            "Invalid value for artist_aliases: must be a list of { artist = str, aliases = list[str] } records";
        const LABEL_ALIASES: &str =
            "Invalid value for label_aliases: must be a list of { label = str, aliases = list[str] } records";
        let cases: &[(&str, &str)] = &[
            ("artist_aliases = ['lalala']", ARTIST_ALIASES),
            ("artist_aliases = [['lalala']]", ARTIST_ALIASES),
            ("artist_aliases = [{artist='lalala', aliases=[123]}]", ARTIST_ALIASES),
            ("label_aliases = 'lalala'", LABEL_ALIASES),
            ("label_aliases = ['lalala']", LABEL_ALIASES),
            ("label_aliases = [['lalala']]", LABEL_ALIASES),
            ("label_aliases = [{label='lalala', aliases='lalala'}]", LABEL_ALIASES),
            (
                "cover_art_stems = [123]",
                "Invalid value for cover_art_stems: Each cover art stem must be of type str: got <class 'int'>",
            ),
            (
                "valid_art_exts = 'lalala'",
                "Invalid value for valid_art_exts: Must be a list[str]: got <class 'str'>",
            ),
            (
                "valid_art_exts = [123]",
                "Invalid value for valid_art_exts: Each art extension must be of type str: got <class 'int'>",
            ),
            (
                "max_filename_bytes = 'lalala'",
                "Invalid value for max_filename_bytes: Must be an int: got <class 'str'>",
            ),
            (
                "ignore_release_directories = 'lalala'",
                "Invalid value for ignore_release_directories: Must be a list[str]: got <class 'str'>",
            ),
            (
                "ignore_release_directories = [123]",
                "Invalid value for ignore_release_directories: Each release directory must be of type str: got <class 'int'>",
            ),
            (
                "stored_metadata_rules = [{ matcher = 'tracktitle:hi', actions = ['delete:hi'] }]",
                "Failed to parse stored_metadata_rules: rule {'matcher': 'tracktitle:hi', 'actions': ['delete:hi']}: Failed to parse action 1, invalid syntax:\n\n    delete:hi\n           ^\n           Found another section after the action kind, but the delete action has no parameters. Please remove this section.\n",
            ),
            (
                "stored_metadata_rules = [{ matcher = 'tracktitle:hi', actions = ['delete'], ignore = ['tracktitle:bye:'] }]",
                "Failed to parse stored_metadata_rules: rule {'matcher': 'tracktitle:hi', 'actions': ['delete'], 'ignore': ['tracktitle:bye:']}: Failed to parse ignore, invalid syntax:\n\n    tracktitle:bye:\n                   ^\n                   No flags specified: Please remove this section (by deleting the colon) or specify one of the supported flags: `i` (case insensitive).\n",
            ),
            (
                "rename_source_files = 'lalala'",
                "Invalid value for rename_source_files: Must be a bool: got <class 'str'>",
            ),
            (
                "extract_embedded_cover_arts = 'lalala'",
                "Invalid value for extract_embedded_cover_arts: Must be a bool: got <class 'str'>",
            ),
            (
                "vfs.pinned_prefix = 123",
                "Invalid value for vfs.pinned_prefix: Must be a string: got <class 'int'>",
            ),
            (
                "vfs.pinned_prefix = \"a\\u0000\"",
                "Invalid value for vfs.pinned_prefix: Must not contain characters that are illegal in filenames: got 'a\\x00'",
            ),
            (
                "vfs.genres_whitelist = ['a']\nvfs.genres_blacklist = ['b']",
                "Cannot specify both vfs.genres_whitelist and vfs.genres_blacklist: must specify only one or the other",
            ),
            (
                "vfs.labels_whitelist = ['a']\nvfs.labels_blacklist = ['b']",
                "Cannot specify both vfs.labels_whitelist and vfs.labels_blacklist: must specify only one or the other",
            ),
            (
                "vfs.hide_genres_with_only_new_releases = 'lalala'",
                "Invalid value for vfs.hide_genres_with_only_new_releases: Must be a bool: got <class 'str'>",
            ),
            (
                "vfs.hide_descriptors_with_only_new_releases = 'lalala'",
                "Invalid value for vfs.hide_descriptors_with_only_new_releases: Must be a bool: got <class 'str'>",
            ),
        ];
        for (extra, expected) in cases {
            assert_eq!(dir.invalid(extra), *expected, "parsing {extra:?}");
        }

        // Every list of names of the virtual filesystem is a list of strings.
        for (key, noun) in [
            ("artists_whitelist", "artist"),
            ("genres_whitelist", "genre"),
            ("descriptors_whitelist", "descriptor"),
            ("labels_whitelist", "label"),
            ("artists_blacklist", "artist"),
            ("genres_blacklist", "genre"),
            ("descriptors_blacklist", "descriptor"),
            ("labels_blacklist", "label"),
            ("artists_pinned", "artist"),
            ("genres_pinned", "genre"),
            ("descriptors_pinned", "descriptor"),
            ("labels_pinned", "label"),
        ] {
            assert_eq!(
                dir.invalid(&format!("vfs.{key} = 'lalala'")),
                format!("Invalid value for vfs.{key}: Must be a list[str]: got <class 'str'>")
            );
            assert_eq!(
                dir.invalid(&format!("vfs.{key} = [123]")),
                format!("Invalid value for vfs.{key}: Each {noun} must be of type str: got <class 'int'>")
            );
        }
    }
}
