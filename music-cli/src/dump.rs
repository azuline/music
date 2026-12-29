//! The dump module prints the entities of the read cache as JSON. The output is the same, byte for
//! byte, as that of Python's `json.dumps`, which the Python CLI printed.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use music_core::cache::{
    Release, Track, artist_exists, descriptor_exists, genre_exists, get_collage, get_collage_releases, get_playlist,
    get_playlist_tracks, get_release, get_track, get_tracks_of_release, get_tracks_of_releases, label_exists,
    list_artists, list_collages, list_descriptors, list_genres, list_labels, list_playlists, list_releases,
    list_tracks,
};
use music_core::common::{ArtistMapping, normalize_unicode, uniq};
use music_core::config::Config;
use music_core::releases::find_releases_matching_rule;
use music_core::rule_parser::{Matcher, MatcherExpression, Pattern, resolve_tags};
use music_core::tracks::find_tracks_matching_rule;

use crate::cli::CliError;

type Result<T> = std::result::Result<T, CliError>;

/// A JSON value. Objects keep the order that their keys are inserted in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    /// Serialize the value in the format of Python's `json.dumps`: `, ` and `: ` as the separators,
    /// and every non-ASCII character escaped.
    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(x) => out.push_str(&x.to_string()),
            Json::Str(x) => write_string(x, out),
            Json::Array(xs) => {
                out.push('[');
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    x.write(out);
                }
                out.push(']');
            }
            Json::Object(items) => {
                out.push('{');
                for (i, (key, value)) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_string(key, out);
                    out.push_str(": ");
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_string(x: &str, out: &mut String) {
    out.push('"');
    for c in x.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' | '\u{7f}' => out.push(c),
            _ => {
                // Characters outside of the Basic Multilingual Plane are a surrogate pair.
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

impl From<&str> for Json {
    fn from(x: &str) -> Self {
        Json::Str(x.to_owned())
    }
}

impl From<String> for Json {
    fn from(x: String) -> Self {
        Json::Str(x)
    }
}

impl From<bool> for Json {
    fn from(x: bool) -> Self {
        Json::Bool(x)
    }
}

impl From<i64> for Json {
    fn from(x: i64) -> Self {
        Json::Int(x)
    }
}

impl From<usize> for Json {
    fn from(x: usize) -> Self {
        Json::Int(i64::try_from(x).unwrap_or(i64::MAX))
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(x: Option<T>) -> Self {
        x.map_or(Json::Null, Into::into)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(xs: Vec<T>) -> Self {
        Json::Array(xs.into_iter().map(Into::into).collect())
    }
}

/// Make a path absolute and resolve its symlinks. The part of the path that does not exist is kept
/// as it is, without its `.` and `..` components.
pub fn resolve(path: &Path) -> PathBuf {
    let absolute = match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => path.to_path_buf(),
    };
    if let Ok(resolved) = absolute.canonicalize() {
        return resolved;
    }
    let mut resolved = PathBuf::new();
    let mut exists = true;
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            component => {
                resolved.push(component);
                if exists {
                    match resolved.canonicalize() {
                        Ok(canonical) => resolved = canonical,
                        Err(_) => exists = false,
                    }
                }
            }
        }
    }
    resolved
}

fn path_to_json(path: &Path) -> Json {
    Json::Str(path.to_string_lossy().into_owned())
}

fn artists_to_json(mapping: &ArtistMapping) -> Json {
    Json::Object(
        mapping
            .items()
            .into_iter()
            .map(|(role, artists)| {
                let artists = artists
                    .iter()
                    .map(|a| Json::Object(vec![("name", a.name.as_str().into()), ("alias", a.alias.into())]))
                    .collect();
                (role, Json::Array(artists))
            })
            .collect(),
    )
}

fn release_to_json(r: &Release) -> Vec<(&'static str, Json)> {
    let all_genres = uniq(
        r.genres
            .iter()
            .chain(&r.parent_genres)
            .chain(&r.secondary_genres)
            .chain(&r.parent_secondary_genres)
            .cloned(),
    );
    vec![
        ("id", r.id.clone().into()),
        ("source_path", path_to_json(&resolve(&r.source_path))),
        (
            "cover_image_path",
            r.cover_image_path
                .as_ref()
                .map_or(Json::Null, |p| path_to_json(&resolve(p))),
        ),
        ("added_at", r.added_at.clone().into()),
        ("releasetitle", r.releasetitle.clone().into()),
        ("releasetype", r.releasetype.clone().into()),
        ("releasedate", r.releasedate.map(|d| d.to_string()).into()),
        ("originaldate", r.originaldate.map(|d| d.to_string()).into()),
        (
            "compositiondate",
            r.compositiondate.as_ref().map(ToString::to_string).into(),
        ),
        (
            "recordingdate",
            r.recordingdate.as_ref().map(ToString::to_string).into(),
        ),
        ("catalognumber", r.catalognumber.clone().into()),
        ("media", r.media.clone().into()),
        ("edition", r.edition.clone().into()),
        ("new", r.new.into()),
        ("favorite", r.favorite.into()),
        ("rating", r.rating.into()),
        ("disctotal", r.disctotal.into()),
        ("genres", r.genres.clone().into()),
        ("parent_genres", r.parent_genres.clone().into()),
        ("secondary_genres", r.secondary_genres.clone().into()),
        ("parent_secondary_genres", r.parent_secondary_genres.clone().into()),
        ("all_genres", all_genres.into()),
        ("descriptors", r.descriptors.clone().into()),
        ("labels", r.labels.clone().into()),
        ("releaseartists", artists_to_json(&r.releaseartists)),
    ]
}

fn track_to_json(t: &Track, with_release_info: bool) -> Vec<(&'static str, Json)> {
    let mut r = vec![
        ("id", t.id.clone().into()),
        ("source_path", path_to_json(&resolve(&t.source_path))),
        ("tracktitle", t.tracktitle.clone().into()),
        ("tracknumber", t.tracknumber.clone().into()),
        ("tracktotal", t.tracktotal.into()),
        ("discnumber", t.discnumber.clone().into()),
        ("duration_seconds", t.duration_seconds.into()),
        ("trackartists", artists_to_json(&t.trackartists)),
    ];
    if with_release_info {
        let release = &t.release;
        r.extend([
            ("release_id", release.id.clone().into()),
            ("added_at", release.added_at.clone().into()),
            ("releasetitle", release.releasetitle.clone().into()),
            ("releasetype", release.releasetype.clone().into()),
            ("disctotal", release.disctotal.into()),
            ("releasedate", release.releasedate.map(|d| d.to_string()).into()),
            ("originaldate", release.originaldate.map(|d| d.to_string()).into()),
            (
                "compositiondate",
                release.compositiondate.as_ref().map(ToString::to_string).into(),
            ),
            (
                "recordingdate",
                release.recordingdate.as_ref().map(ToString::to_string).into(),
            ),
            ("catalognumber", release.catalognumber.clone().into()),
            ("media", release.media.clone().into()),
            ("edition", release.edition.clone().into()),
            ("new", release.new.into()),
            ("favorite", release.favorite.into()),
            ("rating", release.rating.into()),
            ("genres", release.genres.clone().into()),
            ("parent_genres", release.parent_genres.clone().into()),
            ("secondary_genres", release.secondary_genres.clone().into()),
            (
                "parent_secondary_genres",
                release.parent_secondary_genres.clone().into(),
            ),
            ("descriptors", release.descriptors.clone().into()),
            ("labels", release.labels.clone().into()),
            ("releaseartists", artists_to_json(&release.releaseartists)),
        ]);
    }
    r
}

fn release_with_tracks_to_json(release: &Release, tracks: &[Track]) -> Json {
    let mut r = release_to_json(release);
    let tracks = tracks.iter().map(|t| Json::Object(track_to_json(t, false))).collect();
    r.push(("tracks", Json::Array(tracks)));
    Json::Object(r)
}

fn releases_to_json(releases: &[Release]) -> Json {
    Json::Array(releases.iter().map(|r| Json::Object(release_to_json(r))).collect())
}

/// Prefix each entry with its one-indexed position.
fn positioned(entries: impl Iterator<Item = Vec<(&'static str, Json)>>) -> Json {
    Json::Array(
        entries
            .enumerate()
            .map(|(idx, entry)| {
                let mut r = vec![("position", Json::from(idx + 1))];
                r.extend(entry);
                Json::Object(r)
            })
            .collect(),
    )
}

/// A matcher for the releases that have exactly this value for the tag.
fn strict_matcher(tag: &'static str, name: &str) -> MatcherExpression {
    let pattern = Pattern {
        needle: name.to_owned(),
        strict_start: true,
        strict_end: true,
        case_insensitive: false,
    };
    MatcherExpression::Matcher(Matcher::new(resolve_tags(&[tag]).unwrap_or_default(), pattern))
}

pub fn dump_release(c: &Config, release_id: &str) -> Result<String> {
    let Some(release) = get_release(c, release_id)? else {
        return Err(CliError::expected(
            "music.releases.ReleaseDoesNotExistError",
            format!("Release {release_id} does not exist"),
        ));
    };
    let release = Arc::new(release);
    let tracks = get_tracks_of_release(c, &release)?;
    Ok(release_with_tracks_to_json(&release, &tracks).dumps())
}

pub fn dump_all_releases(c: &Config, matcher: Option<&MatcherExpression>) -> Result<String> {
    let releases = match matcher {
        Some(matcher) => find_releases_matching_rule(c, matcher, true)?,
        None => list_releases(c, None, true)?,
    };
    let releases: Vec<Arc<Release>> = releases.into_iter().map(Arc::new).collect();
    let out = get_tracks_of_releases(c, &releases)?
        .iter()
        .map(|(release, tracks)| release_with_tracks_to_json(release, tracks))
        .collect();
    Ok(Json::Array(out).dumps())
}

pub fn dump_track(c: &Config, track_id: &str) -> Result<String> {
    let Some(track) = get_track(c, track_id)? else {
        return Err(CliError::expected(
            "music.tracks.TrackDoesNotExistError",
            format!("Track {track_id} does not exist"),
        ));
    };
    Ok(Json::Object(track_to_json(&track, true)).dumps())
}

pub fn dump_all_tracks(c: &Config, matcher: Option<&MatcherExpression>) -> Result<String> {
    let tracks = match matcher {
        Some(matcher) => find_tracks_matching_rule(c, matcher, None)?,
        None => list_tracks(c, None)?,
    };
    let out = tracks.iter().map(|t| Json::Object(track_to_json(t, true))).collect();
    Ok(Json::Array(out).dumps())
}

const ARTIST_ROLES: [&str; 7] = [
    "main",
    "guest",
    "remixer",
    "producer",
    "composer",
    "conductor",
    "djmixer",
];

fn artist_to_json(c: &Config, name: &str) -> Result<Json> {
    let releases = find_releases_matching_rule(c, &strict_matcher("artist", name), true)?;
    let mut roles: Vec<(&'static str, Vec<Json>)> = ARTIST_ROLES.iter().map(|role| (*role, vec![])).collect();
    for release in &releases {
        // A release is listed under the first role that the artist has on it.
        let role = release
            .releaseartists
            .items()
            .into_iter()
            .position(|(_, artists)| artists.iter().any(|a| a.name == name));
        if let Some(role) = role {
            roles[role].1.push(Json::Object(release_to_json(release)));
        }
    }
    let roles = roles.into_iter().map(|(role, xs)| (role, Json::Array(xs))).collect();
    Ok(Json::Object(vec![
        ("name", name.into()),
        ("roles", Json::Object(roles)),
    ]))
}

pub fn dump_artist(c: &Config, artist_name: &str) -> Result<String> {
    let artist_name = normalize_unicode(artist_name);
    if !artist_exists(c, &artist_name)? {
        return Err(CliError::expected(
            "music.common.ArtistDoesNotExistError",
            format!("artist {artist_name} does not exist"),
        ));
    }
    Ok(artist_to_json(c, &artist_name)?.dumps())
}

pub fn dump_all_artists(c: &Config) -> Result<String> {
    let mut out = vec![];
    for name in list_artists(c)? {
        out.push(artist_to_json(c, &name)?);
    }
    Ok(Json::Array(out).dumps())
}

pub fn dump_genre(c: &Config, genre_name: &str) -> Result<String> {
    let genre_name = normalize_unicode(genre_name);
    if !genre_exists(c, &genre_name)? {
        return Err(CliError::expected(
            "music.common.GenreDoesNotExistError",
            format!("Genre {genre_name} does not exist"),
        ));
    }
    let releases = find_releases_matching_rule(c, &strict_matcher("genre", &genre_name), true)?;
    Ok(Json::Object(vec![
        ("name", genre_name.as_ref().into()),
        ("releases", releases_to_json(&releases)),
    ])
    .dumps())
}

pub fn dump_all_genres(c: &Config) -> Result<String> {
    let mut out = vec![];
    for e in list_genres(c)? {
        let releases = find_releases_matching_rule(c, &strict_matcher("genre", &e.genre), true)?;
        out.push(Json::Object(vec![
            ("name", e.genre.into()),
            ("only_new_releases", e.only_new_releases.into()),
            ("releases", releases_to_json(&releases)),
        ]));
    }
    Ok(Json::Array(out).dumps())
}

pub fn dump_label(c: &Config, label_name: &str) -> Result<String> {
    let label_name = normalize_unicode(label_name);
    if !label_exists(c, &label_name)? {
        return Err(CliError::expected(
            "music.common.LabelDoesNotExistError",
            format!("label {label_name} does not exist"),
        ));
    }
    let releases = find_releases_matching_rule(c, &strict_matcher("label", &label_name), true)?;
    Ok(Json::Object(vec![
        ("name", label_name.as_ref().into()),
        ("releases", releases_to_json(&releases)),
    ])
    .dumps())
}

pub fn dump_all_labels(c: &Config) -> Result<String> {
    let mut out = vec![];
    for e in list_labels(c)? {
        let releases = find_releases_matching_rule(c, &strict_matcher("label", &e.label), true)?;
        out.push(Json::Object(vec![
            ("name", e.label.into()),
            ("only_new_releases", e.only_new_releases.into()),
            ("releases", releases_to_json(&releases)),
        ]));
    }
    Ok(Json::Array(out).dumps())
}

pub fn dump_descriptor(c: &Config, descriptor_name: &str) -> Result<String> {
    let descriptor_name = normalize_unicode(descriptor_name);
    if !descriptor_exists(c, &descriptor_name)? {
        return Err(CliError::expected(
            "music.common.DescriptorDoesNotExistError",
            format!("descriptor {descriptor_name} does not exist"),
        ));
    }
    let releases = find_releases_matching_rule(c, &strict_matcher("descriptor", &descriptor_name), true)?;
    Ok(Json::Object(vec![
        ("name", descriptor_name.as_ref().into()),
        ("releases", releases_to_json(&releases)),
    ])
    .dumps())
}

pub fn dump_all_descriptors(c: &Config) -> Result<String> {
    let mut out = vec![];
    for e in list_descriptors(c)? {
        let releases = find_releases_matching_rule(c, &strict_matcher("descriptor", &e.descriptor), true)?;
        out.push(Json::Object(vec![
            ("name", e.descriptor.into()),
            ("only_new_releases", e.only_new_releases.into()),
            ("releases", releases_to_json(&releases)),
        ]));
    }
    Ok(Json::Array(out).dumps())
}

fn collage_to_json(c: &Config, name: &str) -> Result<Json> {
    let releases = get_collage_releases(c, name)?;
    Ok(Json::Object(vec![
        ("name", name.into()),
        ("releases", positioned(releases.iter().map(release_to_json))),
    ]))
}

pub fn dump_collage(c: &Config, collage_name: &str) -> Result<String> {
    let collage_name = normalize_unicode(collage_name);
    if get_collage(c, &collage_name)?.is_none() {
        return Err(CliError::expected(
            "music.collages.CollageDoesNotExistError",
            format!("Collage {collage_name} does not exist"),
        ));
    }
    Ok(collage_to_json(c, &collage_name)?.dumps())
}

pub fn dump_all_collages(c: &Config) -> Result<String> {
    let mut out = vec![];
    for name in list_collages(c)? {
        out.push(collage_to_json(c, &name)?);
    }
    Ok(Json::Array(out).dumps())
}

fn playlist_to_json(c: &Config, name: &str, cover_path: Option<&Path>) -> Result<Json> {
    let tracks = get_playlist_tracks(c, name)?;
    Ok(Json::Object(vec![
        ("name", name.into()),
        ("cover_image_path", cover_path.map_or(Json::Null, path_to_json)),
        ("tracks", positioned(tracks.iter().map(|t| track_to_json(t, true)))),
    ]))
}

pub fn dump_playlist(c: &Config, playlist_name: &str) -> Result<String> {
    let playlist_name = normalize_unicode(playlist_name);
    let Some(playlist) = get_playlist(c, &playlist_name)? else {
        return Err(CliError::expected(
            "music.playlists.PlaylistDoesNotExistError",
            format!("Playlist {playlist_name} does not exist"),
        ));
    };
    Ok(playlist_to_json(c, &playlist_name, playlist.cover_path.as_deref())?.dumps())
}

pub fn dump_all_playlists(c: &Config) -> Result<String> {
    let mut out = vec![];
    for name in list_playlists(c)? {
        let cover_path = get_playlist(c, &name)?.and_then(|p| p.cover_path);
        out.push(playlist_to_json(c, &name, cover_path.as_deref())?);
    }
    Ok(Json::Array(out).dumps())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_json_dumps_matches_python() {
        let value = Json::Object(vec![
            ("null", Json::Null),
            ("bools", vec![true, false].into()),
            ("int", Json::Int(-42)),
            ("empty_array", Json::Array(vec![])),
            ("empty_object", Json::Object(vec![])),
            ("nested", Json::Array(vec![Json::Object(vec![("a", 1i64.into())])])),
        ]);
        assert_eq!(
            value.dumps(),
            r#"{"null": null, "bools": [true, false], "int": -42, "empty_array": [], "empty_object": {}, "nested": [{"a": 1}]}"#
        );
    }

    #[test]
    fn test_json_string_escapes() {
        let dumps = |x: &str| Json::from(x).dumps();
        assert_eq!(dumps(""), r#""""#);
        assert_eq!(dumps("a\"b\\c/d"), r#""a\"b\\c/d""#);
        assert_eq!(dumps("\n\r\t\u{8}\u{c}"), r#""\n\r\t\b\f""#);
        // Control characters without a short escape, and DEL, which Python leaves as it is.
        assert_eq!(dumps("\u{0}\u{1f}\u{7f}"), "\"\\u0000\\u001f\u{7f}\"");
        // Non-ASCII characters are escaped, as a surrogate pair outside of the BMP.
        assert_eq!(dumps("Rosé 花樣年華"), r#""Ros\u00e9 \u82b1\u6a23\u5e74\u83ef""#);
        assert_eq!(dumps("🎵"), r#""\ud83c\udfb5""#);
        // Decomposed characters are not composed.
        assert_eq!(dumps("e\u{301}"), r#""e\u0301""#);
    }

    #[test]
    fn test_resolve() {
        let dir = std::env::temp_dir().join(format!("music-cli-resolve-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let real = dir.canonicalize().unwrap().join("real");

        assert_eq!(resolve(&dir.join("link")), real);
        assert_eq!(resolve(&dir.join("link/../link/./")), real);
        // The part that does not exist is appended to the part that is resolved.
        assert_eq!(resolve(&dir.join("link/a/../b/c")), real.join("b/c"));
        assert_eq!(resolve(Path::new("/nonexistent/a/./b/..")), Path::new("/nonexistent/a"));
        // Relative paths are relative to the working directory.
        assert_eq!(
            resolve(Path::new("")),
            std::env::current_dir().unwrap().canonicalize().unwrap()
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
