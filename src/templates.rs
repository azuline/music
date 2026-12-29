//! The templates module provides the ability to customize paths in the source directory and virtual
//! filesystem as Jinja templates. Users can specify different templates for different views in the
//! virtual filesystem.
//!
//! The templates are rendered by MiniJinja, which is configured here to print values the way that
//! Jinja2 prints them.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, LazyLock, RwLock};

use minijinja::value::{Kwargs, Object, ObjectRepr, Value, ValueKind};
use minijinja::{AutoEscape, Environment, ErrorKind, State, context};

use crate::audiotags::{MusicDate, MusicDateOrRange, MusicDateRange};
use crate::cache::{Release, Track};
use crate::common::{Artist, ArtistMapping, is_whitespace, repr_float, repr_str, strip};

fn releasetypefmt(x: &str) -> String {
    match x {
        "album" => "Album".to_owned(),
        "single" => "Single".to_owned(),
        "ep" => "EP".to_owned(),
        "compilation" => "Compilation".to_owned(),
        "anthology" => "Anthology".to_owned(),
        "soundtrack" => "Soundtrack".to_owned(),
        "live" => "Live".to_owned(),
        "remix" => "Remix".to_owned(),
        "djmix" => "DJ-Mix".to_owned(),
        "mixtape" => "Mixtape".to_owned(),
        "other" => "Other".to_owned(),
        "demo" => "Demo".to_owned(),
        "unknown" => "Unknown".to_owned(),
        _ => titlecase(x),
    }
}

/// Uppercase the first letter of every word and lowercase the other letters. A word is a run of
/// letters, so `lo-fi` becomes `Lo-Fi`.
fn titlecase(x: &str) -> String {
    let mut titled = String::with_capacity(x.len());
    let mut in_word = false;
    for c in x.chars() {
        if in_word {
            titled.extend(c.to_lowercase());
        } else {
            titled.extend(c.to_uppercase());
        }
        in_word = c.is_lowercase() || c.is_uppercase();
    }
    titled
}

/// Format an array as x, y & z.
fn arrayfmt(xs: &[String]) -> String {
    match xs {
        [] => String::new(),
        [x] => x.clone(),
        [init @ .., last] => format!("{} & {last}", init.join(", ")),
    }
}

/// Format an array of Artists.
fn artistsarrayfmt(xs: &[Artist]) -> String {
    let names: Vec<String> = xs.iter().filter(|x| !x.alias).map(|x| x.name.clone()).collect();
    if names.len() <= 3 {
        arrayfmt(&names)
    } else {
        format!("{} et al.", names[0])
    }
}

/// Format a mapping of artists. The roles in `omit` are left out.
pub fn artistsfmt(a: &ArtistMapping, omit: &[&str]) -> String {
    let shown = |role: &str, artists: &[Artist]| !artists.is_empty() && !omit.contains(&role);

    let mut r = artistsarrayfmt(&a.main);
    if shown("djmixer", &a.djmixer) {
        r = format!("{} pres. {r}", artistsarrayfmt(&a.djmixer));
    } else if shown("composer", &a.composer) {
        r = format!("{} performed by {r}", artistsarrayfmt(&a.composer));
    }
    if shown("conductor", &a.conductor) {
        r = format!("{r} under {}", artistsarrayfmt(&a.conductor));
    }
    if shown("guest", &a.guest) {
        r = format!("{r} (feat. {})", artistsarrayfmt(&a.guest));
    }
    if shown("producer", &a.producer) {
        r = format!("{r} (prod. {})", artistsarrayfmt(&a.producer));
    }
    if r.is_empty() { "Unknown Artists".to_owned() } else { r }
}

fn sortorder(x: &str) -> String {
    match x.rsplit_once(' ') {
        Some((first, last)) => format!("{last}, {first}"),
        None => x.to_owned(),
    }
}

fn lastname(x: &str) -> String {
    match x.rsplit_once(' ') {
        Some((_, last)) => last.to_owned(),
        None => x.to_owned(),
    }
}

/// Right-justify a string in a field of `width` characters, padding it with `fillchar`.
fn rjust(x: &str, width: usize, fillchar: char) -> String {
    let padding = width.saturating_sub(x.chars().count());
    let mut justified = String::with_capacity(x.len() + padding);
    justified.extend(std::iter::repeat_n(fillchar, padding));
    justified.push_str(x);
    justified
}

// The values that a template can read are MiniJinja objects that wrap our types. They expose the
// documented attributes, and print the way that the Python dataclasses that they replaced did.

#[derive(Debug)]
struct DateValue(MusicDate);

impl Object for DateValue {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        match key.as_str()? {
            "year" => Some(Value::from(self.0.year)),
            "month" => Some(Value::from(self.0.month)),
            "day" => Some(Value::from(self.0.day)),
            _ => None,
        }
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Debug)]
struct DateRangeValue(MusicDateRange);

impl Object for DateRangeValue {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        match key.as_str()? {
            "start" => Some(Value::from_object(DateValue(self.0.start))),
            "end" => Some(Value::from_object(DateValue(self.0.end))),
            // The parts of the start date, so that a template can read the year of a tag that holds
            // either a date or a date range.
            "year" => Some(Value::from(self.0.start.year)),
            "month" => Some(Value::from(self.0.start.month)),
            "day" => Some(Value::from(self.0.start.day)),
            _ => None,
        }
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

fn date_value(date: Option<MusicDate>) -> Value {
    date.map_or(Value::from(()), |date| Value::from_object(DateValue(date)))
}

fn date_or_range_value(date: Option<MusicDateOrRange>) -> Value {
    match date {
        None => Value::from(()),
        Some(MusicDateOrRange::Date(date)) => Value::from_object(DateValue(date)),
        Some(MusicDateOrRange::Range(range)) => Value::from_object(DateRangeValue(range)),
    }
}

#[derive(Debug)]
struct ArtistValue(Artist);

impl Object for ArtistValue {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        match key.as_str()? {
            "name" => Some(Value::from(self.0.name.as_str())),
            "alias" => Some(Value::from(self.0.alias)),
            _ => None,
        }
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let alias = if self.0.alias { "True" } else { "False" };
        write!(f, "Artist(name={}, alias={alias})", repr_str(&self.0.name))
    }
}

fn artists_value(artists: &[Artist]) -> Value {
    Value::from(
        artists
            .iter()
            .map(|a| Value::from_object(ArtistValue(a.clone())))
            .collect::<Vec<_>>(),
    )
}

#[derive(Debug)]
struct ArtistMappingValue(ArtistMapping);

impl Object for ArtistMappingValue {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        let key = key.as_str()?;
        if key == "all" {
            return Some(artists_value(&self.0.all()));
        }
        let (_, artists) = self.0.items().into_iter().find(|(role, _)| *role == key)?;
        Some(artists_value(artists))
    }

    fn call_method(
        self: &Arc<Self>,
        _state: &mut State<'_, '_>,
        method: &str,
        args: &[Value],
    ) -> Result<Value, minijinja::Error> {
        if method != "items" {
            return Err(minijinja::Error::from(ErrorKind::UnknownMethod));
        }
        if !args.is_empty() {
            return Err(minijinja::Error::from(ErrorKind::TooManyArguments));
        }
        let items = self.0.items().into_iter();
        Ok(Value::from(
            items
                .map(|(role, artists)| Value::from(vec![Value::from(role), artists_value(artists)]))
                .collect::<Vec<_>>(),
        ))
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ArtistMapping(")?;
        for (i, (role, artists)) in self.0.items().into_iter().enumerate() {
            let separator = if i == 0 { "" } else { ", " };
            write!(f, "{separator}{role}={}", repr(&artists_value(artists)))?;
        }
        f.write_str(")")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathContext {
    pub genre: Option<String>,
    pub artist: Option<String>,
    pub label: Option<String>,
    pub descriptor: Option<String>,
    pub collage: Option<String>,
    pub playlist: Option<String>,
}

impl PathContext {
    fn items(&self) -> [(&'static str, &Option<String>); 6] {
        [
            ("genre", &self.genre),
            ("artist", &self.artist),
            ("label", &self.label),
            ("descriptor", &self.descriptor),
            ("collage", &self.collage),
            ("playlist", &self.playlist),
        ]
    }
}

#[derive(Debug)]
struct PathContextValue(PathContext);

impl Object for PathContextValue {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn get_value(self: &Arc<Self>, key: &Value) -> Option<Value> {
        let key = key.as_str()?;
        let (_, value) = self.0.items().into_iter().find(|(name, _)| *name == key)?;
        Some(Value::from(value.clone()))
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PathContext(")?;
        for (i, (name, value)) in self.0.items().into_iter().enumerate() {
            let separator = if i == 0 { "" } else { ", " };
            write!(f, "{separator}{name}={}", repr(&Value::from(value.clone())))?;
        }
        f.write_str(")")
    }
}

/// Print a value the way that Jinja2 does, which is Python's `str`: `None`, `True`, and lists with
/// quoted strings (`['a', 'b']`), where MiniJinja would print `none`, `true`, and `["a", "b"]`.
fn str(value: &Value) -> String {
    match value.kind() {
        ValueKind::Undefined => String::new(),
        ValueKind::String => value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string()),
        _ => repr(value),
    }
}

/// Print a value that is inside of a list or a map, which is Python's `repr`.
fn repr(value: &Value) -> String {
    match value.kind() {
        ValueKind::Undefined => "Undefined".to_owned(),
        ValueKind::None => "None".to_owned(),
        ValueKind::Bool => if value.is_true() { "True" } else { "False" }.to_owned(),
        ValueKind::Number if !value.is_integer() => match f64::try_from(value.clone()) {
            Ok(x) => repr_float(x),
            Err(_) => value.to_string(),
        },
        ValueKind::String => match value.as_str() {
            Some(x) => repr_str(x),
            None => value.to_string(),
        },
        ValueKind::Seq | ValueKind::Iterable => match value.try_iter() {
            Ok(items) => format!("[{}]", items.map(|x| repr(&x)).collect::<Vec<_>>().join(", ")),
            Err(_) => value.to_string(),
        },
        ValueKind::Map => match value.try_iter() {
            Ok(keys) => {
                let items = keys.map(|k| format!("{}: {}", repr(&k), repr(&value.get_item(&k).unwrap_or_default())));
                format!("{{{}}}", items.collect::<Vec<_>>().join(", "))
            }
            Err(_) => value.to_string(),
        },
        _ => value.to_string(),
    }
}

/// Jinja2's `int` filter: a value that is not a number is the default, which defaults to 0. Track
/// and disc numbers are free text (`A1`), so templates that convert them must not fail.
fn int_filter(
    state: &State,
    value: &Value,
    default: Option<Value>,
    base: Option<u32>,
    kwargs: Kwargs,
) -> Result<Value, minijinja::Error> {
    let default = match default {
        Some(default) => default,
        None => kwargs.get::<Option<Value>>("default")?.unwrap_or(Value::from(0)),
    };
    minijinja::filters::int(state, value, Some(default), base, kwargs)
}

/// Jinja2's `float` filter: a value that is not a number is the default, which defaults to 0.0.
fn float_filter(
    state: &State,
    value: &Value,
    default: Option<Value>,
    kwargs: Kwargs,
) -> Result<Value, minijinja::Error> {
    let default = match default {
        Some(default) => default,
        None => kwargs.get::<Option<Value>>("default")?.unwrap_or(Value::from(0.0)),
    };
    minijinja::filters::float(state, value, Some(default), kwargs)
}

fn invalid_argument(filter: &str, expected: &str, value: &Value) -> minijinja::Error {
    minijinja::Error::new(
        ErrorKind::InvalidOperation,
        format!("{filter} expects {expected}, got {}", value.kind()),
    )
}

fn artists_argument(filter: &str, value: &Value) -> Result<Vec<Artist>, minijinja::Error> {
    let invalid = || invalid_argument(filter, "a list of artists", value);
    let artists = value.try_iter().map_err(|_| invalid())?;
    artists
        .map(|x| {
            x.downcast_object_ref::<ArtistValue>()
                .map(|x| x.0.clone())
                .ok_or_else(invalid)
        })
        .collect()
}

fn build_environment() -> Environment<'static> {
    let mut env = Environment::new();
    // These are paths, not HTML.
    env.set_auto_escape_callback(|_| AutoEscape::None);
    env.set_formatter(|out, _state, value| {
        out.write_str(&str(value))
            .map_err(|_| minijinja::Error::from(ErrorKind::WriteFailure))
    });
    env.add_filter("int", int_filter);
    env.add_filter("float", float_filter);

    env.add_filter("arrayfmt", |xs: Value| -> Result<String, minijinja::Error> {
        let items = xs.try_iter().map_err(|_| invalid_argument("arrayfmt", "a list", &xs))?;
        Ok(arrayfmt(&items.map(|x| str(&x)).collect::<Vec<_>>()))
    });
    env.add_filter("artistsarrayfmt", |xs: Value| -> Result<String, minijinja::Error> {
        Ok(artistsarrayfmt(&artists_argument("artistsarrayfmt", &xs)?))
    });
    env.add_filter(
        "artistsfmt",
        |a: Value, omit: Option<Value>, kwargs: Kwargs| -> Result<String, minijinja::Error> {
            let omit = match omit {
                Some(omit) => Some(omit),
                None => kwargs.get::<Option<Value>>("omit")?,
            };
            kwargs.assert_all_used()?;
            let omit: Vec<String> = match omit.filter(|omit| !omit.is_none()) {
                Some(omit) => {
                    let roles = omit
                        .try_iter()
                        .map_err(|_| invalid_argument("artistsfmt", "a list of roles to omit", &omit))?;
                    roles.map(|x| str(&x)).collect()
                }
                None => vec![],
            };
            let mapping = a
                .downcast_object_ref::<ArtistMappingValue>()
                .ok_or_else(|| invalid_argument("artistsfmt", "a mapping of artists", &a))?;
            Ok(artistsfmt(
                &mapping.0,
                &omit.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
        },
    );
    env.add_filter("releasetypefmt", |x: &str| releasetypefmt(x));
    env.add_filter("sortorder", |x: &str| sortorder(x));
    env.add_filter("lastname", |x: &str| lastname(x));
    env.add_filter(
        "rjust",
        |x: Value, width: Option<usize>, fillchar: Option<&str>, kwargs: Kwargs| -> Result<String, minijinja::Error> {
            // Both parameters can be passed by name.
            let width = match width {
                Some(width) => width,
                None => kwargs.get("width")?,
            };
            let fillchar = match fillchar {
                Some(fillchar) => fillchar,
                None if kwargs.has("fillchar") => kwargs.get("fillchar")?,
                None => " ",
            };
            kwargs.assert_all_used()?;
            let mut chars = fillchar.chars();
            match (chars.next(), chars.next()) {
                (Some(fillchar), None) => Ok(rjust(&str(&x), width, fillchar)),
                _ => Err(minijinja::Error::new(
                    ErrorKind::InvalidOperation,
                    "rjust expects the fill character to be exactly one character long",
                )),
            }
        },
    );
    env
}

// The environment holds the compiled templates, keyed by their text. Every template is compiled
// once per process, on its first use.
static ENVIRONMENT: LazyLock<RwLock<Environment<'static>>> = LazyLock::new(|| RwLock::new(build_environment()));

/// The message of a template error, without the name of the template: a template's name is its
/// text.
fn describe_error(e: &minijinja::Error) -> String {
    let mut description = e.kind().to_string();
    if let Some(detail) = e.detail() {
        description = format!("{description}: {detail}");
    }
    if let Some(line) = e.line() {
        description = format!("{description} (line {line})");
    }
    description
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidPathTemplateError {
    pub message: String,
    /// The configuration key of the template, such as `source.release`. Empty if the error was not
    /// raised by validating a configuration.
    pub key: String,
}

impl fmt::Display for InvalidPathTemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InvalidPathTemplateError {}

/// A template, stored as its text. It is compiled on its first use, and the compiled template is
/// cached for the lifetime of the process. This grants us serialization of the config.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathTemplate {
    pub text: String,
}

impl PathTemplate {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    /// Compile the template, unless it is compiled already.
    fn compile(&self) -> Result<(), InvalidPathTemplateError> {
        if ENVIRONMENT.read().unwrap().get_template(&self.text).is_ok() {
            return Ok(());
        }
        let mut env = ENVIRONMENT.write().unwrap();
        env.add_template_owned(self.text.clone(), self.text.clone())
            .map_err(|e| InvalidPathTemplateError {
                message: format!("Failed to compile template: {}", describe_error(&e)),
                key: String::new(),
            })
    }

    fn render(&self, variables: Value) -> Result<String, minijinja::Error> {
        let env = ENVIRONMENT.read().unwrap();
        env.get_template(&self.text)?.render(variables)
    }

    fn evaluate(&self, variables: Value) -> Result<String, InvalidPathTemplateError> {
        self.compile()?;
        let rendered = self.render(variables).map_err(|e| InvalidPathTemplateError {
            message: format!("Failed to render template: {}", describe_error(&e)),
            key: String::new(),
        })?;
        Ok(collapse_spacing(&rendered))
    }

    /// Check that the template compiles and that every filter, test, and function that it uses
    /// exists. MiniJinja only looks those up when it renders them, so render the template for the
    /// sample releases or tracks. Errors that depend on the values of a release are not reported:
    /// they may not occur for the releases that the template is used for.
    fn validate(&self, kind: TemplateKind) -> Result<(), InvalidPathTemplateError> {
        self.compile()?;
        for (release, track) in get_sample_music(Path::new("/")) {
            for (context, position) in [(None, None), (Some(&sample_context()), Some("1"))] {
                let variables = match kind {
                    TemplateKind::Release => release_variables(&release, context, position),
                    TemplateKind::Track => track_variables(&track, context, position),
                };
                match self.render(variables) {
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::UnknownFilter | ErrorKind::UnknownTest | ErrorKind::UnknownFunction
                        ) =>
                    {
                        return Err(InvalidPathTemplateError {
                            message: format!("Failed to compile template: {}", describe_error(&e)),
                            key: String::new(),
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// What a template is rendered for, which determines the variables that it can read.
#[derive(Debug, Clone, Copy)]
enum TemplateKind {
    Release,
    Track,
}

fn with_key(key: &str) -> impl FnOnce(InvalidPathTemplateError) -> InvalidPathTemplateError {
    move |e| InvalidPathTemplateError {
        key: key.to_owned(),
        ..e
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathTemplateTriad {
    pub release: PathTemplate,
    pub track: PathTemplate,
    pub all_tracks: PathTemplate,
}

impl PathTemplateTriad {
    /// Validate the templates. The key of the error is the name of the invalid template.
    pub fn parse(&self) -> Result<(), InvalidPathTemplateError> {
        self.release
            .validate(TemplateKind::Release)
            .map_err(with_key("release"))?;
        self.track.validate(TemplateKind::Track).map_err(with_key("track"))?;
        self.all_tracks
            .validate(TemplateKind::Track)
            .map_err(with_key("all_tracks"))
    }
}

pub const DEFAULT_RELEASE_TEMPLATE: &str = r#"
{{ releaseartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }}
{% if releasetype == "single" %}- {{ releasetype | releasetypefmt }}{% endif %}
{% if favorite %} [FAVORITE]{% endif %}{% if new %} [NEW]{% endif %}
"#;

pub const DEFAULT_TRACK_TEMPLATE: &str = r#"
{% if disctotal > 1 %}{{ discnumber | rjust(2, '0') }}-{% endif %}{{ tracknumber | rjust(2, '0') }}.
{{ tracktitle }}
{% if trackartists.guest %}(feat. {{ trackartists.guest | artistsarrayfmt }}){% endif %}
"#;

pub const DEFAULT_ALL_TRACKS_TEMPLATE: &str = r#"
{{ trackartists | artistsfmt }} -
{% if releasedate %}{{ releasedate.year }}.{% endif %}
{{ releasetitle }} -
{{ tracktitle }}
"#;

pub const DEFAULT_PLAYLIST_TEMPLATE: &str = r#"
{{ position }}.
{{ trackartists | artistsfmt }} -
{{ tracktitle }}
"#;

impl Default for PathTemplateTriad {
    fn default() -> Self {
        Self {
            release: PathTemplate::new(DEFAULT_RELEASE_TEMPLATE),
            track: PathTemplate::new(DEFAULT_TRACK_TEMPLATE),
            all_tracks: PathTemplate::new(DEFAULT_ALL_TRACKS_TEMPLATE),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathTemplateConfig {
    pub source: PathTemplateTriad,
    pub releases: PathTemplateTriad,
    pub releases_favorite: PathTemplateTriad,
    pub releases_new: PathTemplateTriad,
    pub releases_added_on: PathTemplateTriad,
    pub releases_released_on: PathTemplateTriad,
    pub artists: PathTemplateTriad,
    pub genres: PathTemplateTriad,
    pub descriptors: PathTemplateTriad,
    pub labels: PathTemplateTriad,
    pub loose_tracks: PathTemplateTriad,
    pub collages: PathTemplateTriad,
    pub playlists: PathTemplate,
}

impl PathTemplateConfig {
    /// The templates of a configuration that sets none, other than the default ones.
    pub fn with_defaults(default_triad: &PathTemplateTriad) -> Self {
        let with_release_prefix = |prefix: &str| PathTemplateTriad {
            release: PathTemplate::new(format!("{prefix}{}", default_triad.release.text)),
            ..default_triad.clone()
        };
        Self {
            source: default_triad.clone(),
            releases: default_triad.clone(),
            releases_favorite: default_triad.clone(),
            releases_new: default_triad.clone(),
            releases_added_on: with_release_prefix("[{{ added_at[:10] }}] "),
            releases_released_on: with_release_prefix("[{{ originaldate or releasedate or '0000-00-00' }}] "),
            artists: default_triad.clone(),
            genres: default_triad.clone(),
            descriptors: default_triad.clone(),
            labels: default_triad.clone(),
            loose_tracks: default_triad.clone(),
            collages: with_release_prefix("{{ position }}. "),
            playlists: PathTemplate::new(DEFAULT_PLAYLIST_TEMPLATE),
        }
    }

    /// The triads and their configuration keys, in the order that they are documented in.
    pub fn triads(&self) -> [(&'static str, &PathTemplateTriad); 12] {
        [
            ("source", &self.source),
            ("releases", &self.releases),
            ("releases_favorite", &self.releases_favorite),
            ("releases_new", &self.releases_new),
            ("releases_added_on", &self.releases_added_on),
            ("releases_released_on", &self.releases_released_on),
            ("artists", &self.artists),
            ("genres", &self.genres),
            ("descriptors", &self.descriptors),
            ("labels", &self.labels),
            ("loose_tracks", &self.loose_tracks),
            ("collages", &self.collages),
        ]
    }

    /// Validate all the templates. The key of the error is the configuration key of the invalid
    /// template, such as `source.release`.
    pub fn parse(&self) -> Result<(), InvalidPathTemplateError> {
        for (name, triad) in self.triads() {
            triad.parse().map_err(|e| InvalidPathTemplateError {
                key: format!("{name}.{}", e.key),
                ..e
            })?;
        }
        self.playlists
            .validate(TemplateKind::Track)
            .map_err(with_key("playlists"))
    }
}

impl Default for PathTemplateConfig {
    fn default() -> Self {
        Self::with_defaults(&PathTemplateTriad::default())
    }
}

pub fn evaluate_release_template(
    template: &PathTemplate,
    release: &Release,
    context: Option<&PathContext>,
    position: Option<&str>,
) -> Result<String, InvalidPathTemplateError> {
    template.evaluate(release_variables(release, context, position))
}

pub fn evaluate_track_template(
    template: &PathTemplate,
    track: &Track,
    context: Option<&PathContext>,
    position: Option<&str>,
) -> Result<String, InvalidPathTemplateError> {
    let path = template.evaluate(track_variables(track, context, position))?;
    Ok(path + &suffix(&track.source_path))
}

/// The file extension of a path, with its dot. A name that only starts or ends with a dot has none.
fn suffix(path: &Path) -> String {
    let Some(name) = path.file_name() else {
        return String::new();
    };
    let name = name.to_string_lossy();
    match name.rfind('.') {
        Some(i) if 0 < i && i < name.len() - 1 => name[i..].to_owned(),
        _ => String::new(),
    }
}

fn context_value(context: Option<&PathContext>) -> Value {
    context.map_or(Value::from(()), |context| {
        Value::from_object(PathContextValue(context.clone()))
    })
}

fn release_variables(release: &Release, context: Option<&PathContext>, position: Option<&str>) -> Value {
    context! {
        context => context_value(context),
        added_at => release.added_at.clone(),
        releasetitle => release.releasetitle.clone(),
        releasetype => release.releasetype.clone(),
        releasedate => date_value(release.releasedate),
        originaldate => date_value(release.originaldate),
        compositiondate => date_or_range_value(release.compositiondate),
        recordingdate => date_or_range_value(release.recordingdate),
        edition => release.edition.clone(),
        catalognumber => release.catalognumber.clone(),
        media => release.media.clone(),
        new => release.new,
        favorite => release.favorite,
        rating => release.rating,
        disctotal => release.disctotal,
        genres => release.genres.clone(),
        parentgenres => release.parent_genres.clone(),
        secondarygenres => release.secondary_genres.clone(),
        parentsecondarygenres => release.parent_secondary_genres.clone(),
        descriptors => release.descriptors.clone(),
        labels => release.labels.clone(),
        releaseartists => Value::from_object(ArtistMappingValue(release.releaseartists.clone())),
        position => position,
    }
}

fn track_variables(track: &Track, context: Option<&PathContext>, position: Option<&str>) -> Value {
    let release = &track.release;
    context! {
        context => context_value(context),
        added_at => release.added_at.clone(),
        tracktitle => track.tracktitle.clone(),
        tracknumber => track.tracknumber.clone(),
        tracktotal => track.tracktotal,
        discnumber => track.discnumber.clone(),
        disctotal => release.disctotal,
        duration_seconds => track.duration_seconds,
        trackartists => Value::from_object(ArtistMappingValue(track.trackartists.clone())),
        releasetitle => release.releasetitle.clone(),
        releasetype => release.releasetype.clone(),
        releasedate => date_value(release.releasedate),
        originaldate => date_value(release.originaldate),
        compositiondate => date_or_range_value(release.compositiondate),
        recordingdate => date_or_range_value(release.recordingdate),
        edition => release.edition.clone(),
        catalognumber => release.catalognumber.clone(),
        media => release.media.clone(),
        new => release.new,
        favorite => release.favorite,
        rating => release.rating,
        genres => release.genres.clone(),
        parentgenres => release.parent_genres.clone(),
        secondarygenres => release.secondary_genres.clone(),
        parentsecondarygenres => release.parent_secondary_genres.clone(),
        descriptors => release.descriptors.clone(),
        labels => release.labels.clone(),
        releaseartists => Value::from_object(ArtistMappingValue(release.releaseartists.clone())),
        position => position,
    }
}

/// All newlines and multi-spaces are replaced with a single space in the final output.
fn collapse_spacing(x: &str) -> String {
    let mut collapsed = String::with_capacity(x.len());
    let mut in_spacing = false;
    for c in strip(x).chars() {
        if !is_whitespace(c) {
            collapsed.push(c);
        } else if !in_spacing {
            collapsed.push(' ');
        }
        in_spacing = is_whitespace(c);
    }
    collapsed
}

fn sample_context() -> PathContext {
    PathContext {
        genre: Some("K-Pop".to_owned()),
        artist: Some("BTS".to_owned()),
        label: Some("BIGHIT".to_owned()),
        descriptor: Some("Melodic".to_owned()),
        collage: Some("Road Trip".to_owned()),
        playlist: Some("Shower".to_owned()),
    }
}

/// Three releases and one track of each, for previewing and validating templates. They are in the
/// source directory `music_source_dir`.
pub fn get_sample_music(music_source_dir: &Path) -> [(Release, Track); 3] {
    let strings = |xs: &[&str]| xs.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let artists = |xs: &[&str]| xs.iter().map(|x| Artist::new(*x)).collect::<Vec<_>>();

    let kimlip_rls = Arc::new(Release {
        id: "018b268e-ff1e-7a0c-9ac8-7bbb282761f2".to_owned(),
        source_path: music_source_dir.join("LOONA - 2017. Kim Lip"),
        cover_image_path: None,
        added_at: "2023-04-20:23:45Z".to_owned(),
        datafile_mtime: "999".to_owned(),
        releasetitle: "Kim Lip".to_owned(),
        releasetype: "single".to_owned(),
        releasedate: Some(MusicDate::new(2017, Some(5), Some(23))),
        originaldate: Some(MusicDate::new(2017, Some(5), Some(23))),
        compositiondate: None,
        recordingdate: None,
        edition: None,
        catalognumber: Some("CMCC11088".to_owned()),
        media: None,
        new: true,
        favorite: false,
        rating: None,
        disctotal: 1,
        genres: strings(&["K-Pop", "Dance-Pop", "Contemporary R&B"]),
        parent_genres: strings(&["Pop", "R&B / Soul / Funk"]),
        secondary_genres: strings(&["Synth Funk", "Synthpop", "Future Bass"]),
        parent_secondary_genres: strings(&["Funk", "Pop"]),
        descriptors: strings(&[
            "Female Vocalist",
            "Mellow",
            "Sensual",
            "Ethereal",
            "Love",
            "Lush",
            "Romantic",
            "Warm",
            "Melodic",
            "Passionate",
            "Nocturnal",
            "Summer",
        ]),
        labels: strings(&["BlockBerryCreative"]),
        releaseartists: ArtistMapping {
            main: artists(&["Kim Lip"]),
            ..Default::default()
        },
        metahash: "0".to_owned(),
    });
    let bts_rls = Arc::new(Release {
        id: "018b6021-f1e5-7d4b-b796-440fbbea3b13".to_owned(),
        source_path: music_source_dir.join("BTS - 2016. Young Forever (花樣年華)"),
        cover_image_path: None,
        added_at: "2023-06-09:23:45Z".to_owned(),
        datafile_mtime: "999".to_owned(),
        releasetitle: "Young Forever (花樣年華)".to_owned(),
        releasetype: "album".to_owned(),
        releasedate: Some(MusicDate::from_year(2016)),
        originaldate: Some(MusicDate::from_year(2016)),
        compositiondate: None,
        recordingdate: None,
        edition: Some("Deluxe".to_owned()),
        catalognumber: Some("L200001238".to_owned()),
        media: None,
        new: false,
        favorite: false,
        rating: None,
        disctotal: 2,
        genres: strings(&["K-Pop"]),
        parent_genres: strings(&["Pop"]),
        secondary_genres: strings(&["Pop Rap", "Electropop"]),
        parent_secondary_genres: strings(&["Hip Hop", "Electronic"]),
        descriptors: strings(&[
            "Autumn",
            "Passionate",
            "Melodic",
            "Romantic",
            "Eclectic",
            "Melancholic",
            "Male Vocalist",
            "Sentimental",
            "Uplifting",
            "Breakup",
            "Love",
            "Anthemic",
            "Lush",
            "Bittersweet",
            "Spring",
        ]),
        labels: strings(&["BIGHIT"]),
        releaseartists: ArtistMapping {
            main: artists(&["BTS"]),
            ..Default::default()
        },
        metahash: "0".to_owned(),
    });
    let debussy_artists = ArtistMapping {
        main: artists(&["Cleveland Orchestra"]),
        composer: artists(&["Claude Debussy"]),
        conductor: artists(&["Pierre Boulez"]),
        ..Default::default()
    };
    let debussy_rls = Arc::new(Release {
        id: "018b268e-de0c-7cb2-8ffa-bcc2083c94e6".to_owned(),
        source_path: music_source_dir
            .join("Debussy - 1907. Images performed by Cleveland Orchestra under Pierre Boulez (1992)"),
        cover_image_path: None,
        added_at: "2023-09-06:23:45Z".to_owned(),
        datafile_mtime: "999".to_owned(),
        releasetitle: "Images".to_owned(),
        releasetype: "album".to_owned(),
        releasedate: Some(MusicDate::from_year(1992)),
        originaldate: Some(MusicDate::from_year(1991)),
        compositiondate: Some(MusicDate::from_year(1907).into()),
        recordingdate: Some(
            MusicDateRange {
                start: MusicDate::from_year(1990),
                end: MusicDate::from_year(1991),
            }
            .into(),
        ),
        edition: None,
        catalognumber: Some("435-766 2".to_owned()),
        media: None,
        new: false,
        favorite: false,
        rating: None,
        disctotal: 2,
        genres: strings(&["Impressionism, Orchestral"]),
        parent_genres: strings(&["Modern Classical"]),
        secondary_genres: strings(&["Tone Poem"]),
        parent_secondary_genres: strings(&["Orchestral Music"]),
        descriptors: strings(&["Orchestral Music"]),
        labels: strings(&["Deustche Grammophon"]),
        releaseartists: debussy_artists.clone(),
        metahash: "0".to_owned(),
    });

    let kimlip_trk = Track {
        id: "018b268e-ff1e-7a0c-9ac8-7bbb282761f1".to_owned(),
        source_path: kimlip_rls.source_path.join("01. Eclipse.opus"),
        source_mtime: "999".to_owned(),
        tracktitle: "Eclipse".to_owned(),
        tracknumber: "1".to_owned(),
        tracktotal: 2,
        discnumber: "1".to_owned(),
        duration_seconds: 230,
        trackartists: ArtistMapping {
            main: artists(&["Kim Lip"]),
            ..Default::default()
        },
        metahash: "0".to_owned(),
        release: Arc::clone(&kimlip_rls),
    };
    let bts_trk = Track {
        id: "018b6021-f1e5-7d4b-b796-440fbbea3b15".to_owned(),
        source_path: bts_rls.source_path.join("02-05. House of Cards.opus"),
        source_mtime: "999".to_owned(),
        tracktitle: "House of Cards".to_owned(),
        tracknumber: "5".to_owned(),
        tracktotal: 8,
        discnumber: "2".to_owned(),
        duration_seconds: 226,
        trackartists: ArtistMapping {
            main: artists(&["BTS"]),
            ..Default::default()
        },
        metahash: "0".to_owned(),
        release: Arc::clone(&bts_rls),
    };
    let debussy_trk = Track {
        id: "018b6514-6e65-78cc-94a5-fdb17418f090".to_owned(),
        source_path: debussy_rls.source_path.join("01. Gigues: Modéré.opus"),
        source_mtime: "999".to_owned(),
        tracktitle: "Gigues: Modéré".to_owned(),
        tracknumber: "1".to_owned(),
        tracktotal: 6,
        discnumber: "1".to_owned(),
        duration_seconds: 444,
        trackartists: debussy_artists,
        metahash: "0".to_owned(),
        release: Arc::clone(&debussy_rls),
    };

    [
        (Arc::unwrap_or_clone(kimlip_rls), kimlip_trk),
        (Arc::unwrap_or_clone(bts_rls), bts_trk),
        (Arc::unwrap_or_clone(debussy_rls), debussy_trk),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::audiotags::MusicDateRange;

    fn kimlip() -> (Release, Track) {
        let [kimlip, _, _] = get_sample_music(Path::new("/music"));
        kimlip
    }

    fn debussy() -> (Release, Track) {
        let [_, _, debussy] = get_sample_music(Path::new("/music"));
        debussy
    }

    fn render(template: &str, release: &Release) -> Result<String, InvalidPathTemplateError> {
        let context = PathContext {
            genre: Some("K-Pop".to_owned()),
            ..Default::default()
        };
        evaluate_release_template(&PathTemplate::new(template), release, Some(&context), Some("3"))
    }

    #[test]
    fn test_default_templates() {
        let templates = PathTemplateConfig::default();
        templates.parse().unwrap();
        let (release, track) = debussy();
        assert_eq!(
            evaluate_release_template(&templates.source.release, &release, None, None).unwrap(),
            "Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images"
        );
        assert_eq!(
            evaluate_release_template(&templates.collages.release, &release, None, Some("4")).unwrap(),
            "4. Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images"
        );
        assert_eq!(
            evaluate_release_template(&templates.releases_added_on.release, &release, None, None).unwrap(),
            "[2023-09-06] Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images"
        );
        assert_eq!(
            evaluate_release_template(&templates.releases_released_on.release, &release, None, None).unwrap(),
            "[1991] Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images"
        );
        // The disc number is only written for a release of several discs.
        assert_eq!(
            evaluate_track_template(&templates.source.track, &track, None, None).unwrap(),
            "01-01. Gigues: Modéré.opus"
        );
        assert_eq!(
            evaluate_track_template(&templates.source.track, &kimlip().1, None, None).unwrap(),
            "01. Eclipse.opus"
        );
        assert_eq!(
            evaluate_track_template(&templates.source.all_tracks, &kimlip().1, None, None).unwrap(),
            "Kim Lip - 2017. Kim Lip - Eclipse.opus"
        );
        assert_eq!(
            evaluate_track_template(&templates.playlists, &kimlip().1, None, Some("7")).unwrap(),
            "7. Kim Lip - Eclipse.opus"
        );
    }

    #[test]
    fn test_values_are_formatted_like_python() {
        let (release, _) = kimlip();
        let cases = [
            ("{{ genres }}", "['K-Pop', 'Dance-Pop', 'Contemporary R&B']"),
            ("{{ edition }}|{{ rating }}|{{ compositiondate }}", "None|None|None"),
            ("{{ new }}|{{ favorite }}", "True|False"),
            ("{{ [1, 'a', none, true, 1.5] }}", "[1, 'a', None, True, 1.5]"),
            ("{{ {'a': 1, 'b': [none]} }}", "{'a': 1, 'b': [None]}"),
            (
                r#"{{ ['it\'s', 'say "hi"', 'both \' "'] }}"#,
                r#"["it's", 'say "hi"', 'both \' "']"#,
            ),
            ("{{ 1.0 }}|{{ 10 / 4 }}|{{ 10 // 4 }}", "1.0|2.5|2"),
            ("{{ releasetitle ~ 1 ~ none }}", "Kim Lip1None"),
            (
                "{{ releasedate }}|{{ releasedate.year }}|{{ releasedate.month }}|{{ releasedate.day }}",
                "2017-05-23|2017|5|23",
            ),
            (
                "{{ releasedate == originaldate }}|{{ compositiondate or 'x' }}",
                "True|x",
            ),
            (
                "{{ position }}|{{ context.genre }}|{{ context.artist }}",
                "3|K-Pop|None",
            ),
            (
                "{{ context }}",
                "PathContext(genre='K-Pop', artist=None, label=None, descriptor=None, collage=None, playlist=None)",
            ),
            ("{{ releaseartists.main }}", "[Artist(name='Kim Lip', alias=False)]"),
            (
                "{{ releaseartists.main[0].name }}|{{ releaseartists.main[0].alias }}",
                "Kim Lip|False",
            ),
            ("[{{ undefinedvar }}{{ tracktitle }}{{ releasedate.start }}]", "[]"),
        ];
        for (template, expected) in cases {
            assert_eq!(
                render(template, &release).as_deref(),
                Ok(expected),
                "rendering {template:?}"
            );
        }
    }

    #[test]
    fn test_filters() {
        let (release, _) = kimlip();
        let cases = [
            (
                "{{ releasetype | releasetypefmt }}|{{ 'djmix' | releasetypefmt }}",
                "Single|DJ-Mix",
            ),
            (
                r#"{{ 'lo-fi hip hop' | releasetypefmt }}|{{ "o'neil it's" | releasetypefmt }}"#,
                "Lo-Fi Hip Hop|O'Neil It'S",
            ),
            ("{{ genres | arrayfmt }}", "K-Pop, Dance-Pop & Contemporary R&B"),
            (
                "[{{ [] | arrayfmt }}]|{{ ['a'] | arrayfmt }}|{{ ['a', 'b'] | arrayfmt }}",
                "[]|a|a & b",
            ),
            (
                "{{ 'Claude Debussy' | sortorder }}|{{ 'BTS' | sortorder }}|{{ 'a b c' | sortorder }}",
                "Debussy, Claude|BTS|c, a b",
            ),
            (
                "{{ 'Claude Debussy' | lastname }}|{{ 'BTS' | lastname }}",
                "Debussy|BTS",
            ),
            (
                "{{ '5' | rjust(3, '0') }}|{{ '12345' | rjust(3, '0') }}|[{{ 'x' | rjust(3) }}]|{{ 7 | rjust(2, '0') }}",
                "005|12345|[ x]|07",
            ),
            (
                "{{ '5' | rjust(width=3, fillchar='0') }}|{{ '5' | rjust(3, fillchar='0') }}|[{{ '5' | rjust(width=2) }}]",
                "005|005|[ 5]",
            ),
            // The width is counted in characters.
            ("{{ 'é' | rjust(3, '花') }}", "花花é"),
            (
                "{{ 'A1' | int }}|{{ '' | int }}|{{ '12' | int }}|{{ 'x' | int(7) }}|{{ '3.9' | int }}",
                "0|0|12|7|3",
            ),
            ("{{ rating | int }}|{{ '1.5' | float }}|{{ 'x' | float }}", "0|1.5|0.0"),
            (
                "{{ releaseartists | artistsfmt }}|{{ releaseartists.main | artistsarrayfmt }}",
                "Kim Lip|Kim Lip",
            ),
            (
                "{{ releaseartists.main | map(attribute='name') | map('sortorder') | arrayfmt }}",
                "Lip, Kim",
            ),
        ];
        for (template, expected) in cases {
            assert_eq!(
                render(template, &release).as_deref(),
                Ok(expected),
                "rendering {template:?}"
            );
        }
    }

    #[test]
    fn test_artistsfmt() {
        let artists = |names: &[&str]| names.iter().map(|name| Artist::new(*name)).collect::<Vec<_>>();
        assert_eq!(artistsfmt(&ArtistMapping::default(), &[]), "Unknown Artists");
        let mut mapping = ArtistMapping {
            main: artists(&["A", "B", "C"]),
            ..Default::default()
        };
        assert_eq!(artistsfmt(&mapping, &[]), "A, B & C");
        mapping.main.push(Artist::new("D"));
        assert_eq!(artistsfmt(&mapping, &[]), "A et al.");
        // Aliases are not written.
        mapping.main = vec![
            Artist::new("A"),
            Artist {
                name: "Alias".to_owned(),
                alias: true,
            },
        ];
        assert_eq!(artistsfmt(&mapping, &[]), "A");
        mapping.djmixer = artists(&["DJ"]);
        mapping.composer = artists(&["Composer"]);
        mapping.conductor = artists(&["Conductor"]);
        mapping.guest = artists(&["Guest"]);
        mapping.producer = artists(&["Producer"]);
        mapping.remixer = artists(&["Remixer"]);
        assert_eq!(
            artistsfmt(&mapping, &[]),
            "DJ pres. A under Conductor (feat. Guest) (prod. Producer)"
        );
        // Omitting the DJ mixer reveals the composer.
        assert_eq!(
            artistsfmt(&mapping, &["djmixer"]),
            "Composer performed by A under Conductor (feat. Guest) (prod. Producer)"
        );
        assert_eq!(
            artistsfmt(&mapping, &["djmixer", "composer", "conductor", "guest", "producer"]),
            "A"
        );
    }

    #[test]
    fn test_compositiondate_range() {
        let template = "[{{ compositiondate }}] {{ compositiondate.year }} \
                        {% if compositiondate.end %}{{ compositiondate.start }} to {{ compositiondate.end.year }}{% endif %}";
        let (mut release, mut track) = debussy();
        assert_eq!(render(template, &release).as_deref(), Ok("[1907] 1907"));
        release.compositiondate = Some(
            MusicDateRange {
                start: MusicDate::new(1905, Some(10), Some(1)),
                end: MusicDate::from_year(1912),
            }
            .into(),
        );
        assert_eq!(
            render(template, &release).as_deref(),
            Ok("[1905-10-01/1912] 1905 1905-10-01 to 1912")
        );
        track.release = Arc::new(release);
        assert_eq!(
            evaluate_track_template(&PathTemplate::new(template), &track, None, None).as_deref(),
            Ok("[1905-10-01/1912] 1905 1905-10-01 to 1912.opus")
        );
    }

    #[test]
    fn test_track_suffix() {
        let (_, mut track) = kimlip();
        let template = PathTemplate::new("{{ tracknumber }}/{{ tracktotal }} {{ tracktitle }}");
        for (path, expected) in [
            ("/music/a/01.opus", "1/2 Eclipse.opus"),
            ("/music/a/01.tar.FLAC", "1/2 Eclipse.FLAC"),
            ("/music/a.b/01", "1/2 Eclipse"),
            ("/music/a/.hidden", "1/2 Eclipse"),
            ("/music/a/01.", "1/2 Eclipse"),
        ] {
            track.source_path = PathBuf::from(path);
            assert_eq!(
                evaluate_track_template(&template, &track, None, None).as_deref(),
                Ok(expected),
                "{path}"
            );
        }
    }

    #[test]
    fn test_collapse_spacing() {
        assert_eq!(
            collapse_spacing("  a\n\n  b\t\tc\x1cd \x0b e\u{a0}f\u{3000}g\u{200b}h  "),
            "a b c d e f g\u{200b}h"
        );
        assert_eq!(collapse_spacing(" \n "), "");
        assert_eq!(collapse_spacing(""), "");
    }

    #[test]
    fn test_render_errors_are_errors() {
        let (release, _) = kimlip();
        for template in [
            "{{ undefinedvar.attr }}",
            "{{ 1 + 'a' }}",
            "{{ 1 / 0 }}",
            "{{ releasetitle | artistsfmt }}",
            "{{ '5' | rjust(3, 'ab') }}",
            "{{ '5' | rjust }}",
            "{{ '5' | rjust(3, nope='0') }}",
            "{{ '5' | rjust(3, fillchar=none) }}",
            // The documented differences from Jinja2: no methods of Python values and no % formatting.
            "{{ releasetitle.upper() }}",
            "{{ '%02d' % 5 }}",
        ] {
            let e = render(template, &release).unwrap_err();
            assert!(
                e.message.starts_with("Failed to render template: "),
                "{template:?}: {e}"
            );
            assert_eq!(e.key, "");
            // Whether a template renders depends on the release, so it is not checked ahead of time.
            let template = PathTemplate::new(template);
            let triad = PathTemplateTriad {
                release: template.clone(),
                track: template.clone(),
                all_tracks: template,
            };
            assert_eq!(triad.parse(), Ok(()));
        }
    }

    #[test]
    fn test_parse_reports_the_key_of_the_invalid_template() {
        let valid = PathTemplate::new("{{ releasetitle }}");
        for invalid in [
            "{% if %}",
            "{{ releasetitle",
            "{{ releasetitle | nope }}",
            "{{ releasetitle is nope }}",
            "{{ nope() }}",
            // In a branch that the sample releases do not all take.
            "{% if compositiondate %}{{ releasetitle | nope }}{% endif %}",
            "{% if position %}{{ releasetitle | nope }}{% endif %}",
        ] {
            let invalid = PathTemplate::new(invalid);
            let mut triad = PathTemplateTriad {
                release: valid.clone(),
                track: valid.clone(),
                all_tracks: invalid.clone(),
            };
            let e = triad.parse().unwrap_err();
            assert_eq!(e.key, "all_tracks");
            assert!(e.message.starts_with("Failed to compile template: "), "{e}");
            triad.release = invalid.clone();
            assert_eq!(triad.parse().unwrap_err().key, "release");

            let mut config = PathTemplateConfig {
                playlists: invalid.clone(),
                ..Default::default()
            };
            assert_eq!(config.parse().unwrap_err().key, "playlists");
            config.loose_tracks.track = invalid.clone();
            assert_eq!(config.parse().unwrap_err().key, "loose_tracks.track");
            config.source.release = invalid.clone();
            assert_eq!(config.parse().unwrap_err().key, "source.release");

            // Rendering it also fails.
            assert!(render(&invalid.text, &debussy().0).is_err());
        }
    }

    fn empty_release() -> Release {
        Release {
            id: String::new(),
            source_path: PathBuf::new(),
            cover_image_path: None,
            added_at: "0000-01-01T00:00:00Z".to_owned(),
            datafile_mtime: "999".to_owned(),
            releasetitle: String::new(),
            releasetype: "unknown".to_owned(),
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
            metahash: "0".to_owned(),
        }
    }

    fn empty_track(release: Release) -> Track {
        Track {
            id: String::new(),
            source_path: PathBuf::from("hi.m4a"),
            source_mtime: String::new(),
            tracktitle: String::new(),
            tracknumber: String::new(),
            tracktotal: 1,
            discnumber: String::new(),
            duration_seconds: 0,
            trackartists: ArtistMapping::default(),
            metahash: "0".to_owned(),
            release: Arc::new(release),
        }
    }

    fn artists(names: &[&str]) -> Vec<Artist> {
        names.iter().map(|name| Artist::new(*name)).collect()
    }

    fn range(start: MusicDate, end: MusicDate) -> Option<MusicDateOrRange> {
        Some(MusicDateRange { start, end }.into())
    }

    #[test]
    fn test_default_templates_of_sparse_tags() {
        let templates = PathTemplateConfig::default();
        let release_of = |t: &PathTemplate, r: &Release, position: Option<&str>| {
            evaluate_release_template(t, r, None, position).unwrap()
        };
        let track_of = |t: &PathTemplate, x: &Track, position: Option<&str>| {
            evaluate_track_template(t, x, None, position).unwrap()
        };

        let mut release = empty_release();
        release.releasetitle = "Title".to_owned();
        release.releasedate = Some(MusicDate::from_year(2023));
        release.releaseartists = ArtistMapping {
            main: artists(&["A1", "A2", "A3"]),
            guest: artists(&["BB"]),
            producer: artists(&["PP"]),
            ..Default::default()
        };
        release.releasetype = "single".to_owned();
        assert_eq!(
            release_of(&templates.source.release, &release, None),
            "A1, A2 & A3 (feat. BB) (prod. PP) - 2023. Title - Single"
        );
        assert_eq!(
            release_of(&templates.collages.release, &release, Some("4")),
            "4. A1, A2 & A3 (feat. BB) (prod. PP) - 2023. Title - Single"
        );

        // A release with only a title.
        let mut release = empty_release();
        release.releasetitle = "Title".to_owned();
        assert_eq!(
            release_of(&templates.source.release, &release, None),
            "Unknown Artists - Title"
        );
        assert_eq!(
            release_of(&templates.collages.release, &release, Some("4")),
            "4. Unknown Artists - Title"
        );

        let mut track = empty_track(empty_release());
        track.tracknumber = "2".to_owned();
        track.tracktitle = "Trick".to_owned();
        assert_eq!(track_of(&templates.source.track, &track, None), "02. Trick.m4a");
        assert_eq!(
            track_of(&templates.playlists, &track, Some("4")),
            "4. Unknown Artists - Trick.m4a"
        );

        // The disc number is written for a release of several discs, and the guests of the track.
        let mut release = empty_release();
        release.disctotal = 2;
        let mut track = empty_track(release);
        track.discnumber = "4".to_owned();
        track.tracknumber = "2".to_owned();
        track.tracktitle = "Trick".to_owned();
        track.trackartists = ArtistMapping {
            main: artists(&["Main"]),
            guest: artists(&["Hi", "High", "Hye"]),
            ..Default::default()
        };
        assert_eq!(
            track_of(&templates.source.track, &track, None),
            "04-02. Trick (feat. Hi, High & Hye).m4a"
        );
        assert_eq!(
            track_of(&templates.playlists, &track, Some("4")),
            "4. Main (feat. Hi, High & Hye) - Trick.m4a"
        );
    }

    /// A complicated template for classical music.
    #[test]
    fn test_classical() {
        let template = PathTemplate::new(
            "
            {% if new %}{{ '{N}' }}{% endif %}
            {{ releaseartists.composer | map(attribute='name') | map('sortorder') | arrayfmt }} -
            {% if compositiondate %}{{ compositiondate }}.{% endif %}
            {{ releasetitle }}
            performed by {{ releaseartists | artistsfmt(omit=[\"composer\"]) }}
            {% if releasedate %}({{ releasedate }}){% endif %}
            ",
        );
        assert_eq!(
            evaluate_release_template(&template, &debussy().0, None, None).as_deref(),
            Ok("Debussy, Claude - 1907. Images performed by Cleveland Orchestra under Pierre Boulez (1992)")
        );
    }

    const DATE_TEMPLATE: &str = "
        {{ releasetitle }}
        {% if DATE %}
        [{{ DATE }}]
        {{ DATE.year }}
        {% if DATE.end %}
        {{ DATE.start }} to {{ DATE.end }}
        ({{ DATE.start.year }}-{{ DATE.end.year }})
        {% else %}
        (single)
        {% endif %}
        {% else %}
        Unknown
        {% endif %}
        ";

    #[test]
    fn test_compositiondate() {
        let template = PathTemplate::new(DATE_TEMPLATE.replace("DATE", "compositiondate"));
        let eval = |r: &Release| evaluate_release_template(&template, r, None, None).unwrap();
        let (mut release, mut track) = debussy();

        // Only a range has a start and an end.
        assert_eq!(eval(&release), "Images [1907] 1907 (single)");

        release.compositiondate = range(MusicDate::from_year(1905), MusicDate::from_year(1912));
        assert_eq!(eval(&release), "Images [1905-1912] 1905 1905 to 1912 (1905-1912)");
        track.release = Arc::new(release.clone());
        assert_eq!(
            evaluate_track_template(&template, &track, None, None).as_deref(),
            Ok("Images [1905-1912] 1905 1905 to 1912 (1905-1912).opus")
        );

        release.compositiondate = range(MusicDate::new(1905, Some(10), Some(1)), MusicDate::from_year(1912));
        assert_eq!(
            eval(&release),
            "Images [1905-10-01/1912] 1905 1905-10-01 to 1912 (1905-1912)"
        );

        release.compositiondate = None;
        assert_eq!(eval(&release), "Images Unknown");
    }

    #[test]
    fn test_recordingdate() {
        let template = PathTemplate::new(DATE_TEMPLATE.replace("DATE", "recordingdate"));
        let eval = |r: &Release| evaluate_release_template(&template, r, None, None).unwrap();
        let (mut release, track) = debussy();

        // The recording date is available in release and track templates, and can be a range.
        assert_eq!(eval(&release), "Images [1990-1991] 1990 1990 to 1991 (1990-1991)");
        assert_eq!(
            evaluate_track_template(&template, &track, None, None).as_deref(),
            Ok("Images [1990-1991] 1990 1990 to 1991 (1990-1991).opus")
        );

        release.recordingdate = range(
            MusicDate::new(1955, Some(6), Some(10)),
            MusicDate::new(1955, Some(6), Some(16)),
        );
        assert_eq!(
            eval(&release),
            "Images [1955-06-10/1955-06-16] 1955 1955-06-10 to 1955-06-16 (1955-1955)"
        );

        // Only a range has a start and an end.
        release.recordingdate = Some(MusicDate::new(1981, Some(4), Some(22)).into());
        assert_eq!(eval(&release), "Images [1981-04-22] 1981 (single)");
        // It does not change the composition date.
        assert_eq!(
            render("{{ compositiondate }} {{ recordingdate }}", &release).as_deref(),
            Ok("1907 1981-04-22")
        );

        // Most releases do not have one.
        assert_eq!(eval(&kimlip().0), "Kim Lip Unknown");
    }

    #[test]
    fn test_evaluate_release_template() {
        let (release, _) = kimlip();
        let cases = [
            ("{{ descriptors[:2] }}", "['Female Vocalist', 'Mellow']"),
            ("{{ new }}|{{ favorite }}|{{ disctotal > 1 }}", "True|False|False"),
            ("{{ none }}|{{ true }}|{{ false }}", "None|True|False"),
            (
                "{{ 1.0 }}|{{ 1.5 }}|{{ 10 / 4 }}|{{ 10 // 4 }}|{{ 2 ** 3 }}|{{ 7 % 3 }}",
                "1.0|1.5|2.5|2|8|1",
            ),
            (
                "{{ disctotal }}|{{ catalognumber }}|{{ releasetype }}",
                "1|CMCC11088|single",
            ),
            ("{{ added_at }}|{{ added_at[:10] }}", "2023-04-20:23:45Z|2023-04-20"),
            ("{{ releasedate }}|{{ originaldate }}", "2017-05-23|2017-05-23"),
            ("{{ releasedate or 'x' }}|{{ compositiondate or 'x' }}", "2017-05-23|x"),
            // Only a range has a start and an end.
            ("[{{ releasedate.start }}{{ compositiondate.end }}]", "[]"),
            (
                "{{ releaseartists.main | map(attribute='name') | list }}",
                "['Kim Lip']",
            ),
            (
                "{{ releaseartists }}",
                "ArtistMapping(main=[Artist(name='Kim Lip', alias=False)], guest=[], remixer=[], producer=[], \
                 composer=[], conductor=[], djmixer=[])",
            ),
            ("{{ 'ep' | releasetypefmt }}", "EP"),
            // The builtins of Jinja.
            (
                "{{ genres | map('lower') | list }}",
                "['k-pop', 'dance-pop', 'contemporary r&b']",
            ),
            (
                "{{ genres | length }}|{{ genres | first }}|{{ genres | join('; ') }}",
                "3|K-Pop|K-Pop; Dance-Pop; Contemporary R&B",
            ),
            (
                "{{ releasetitle | upper }}|{{ releasetitle | replace('i', 'y') }}|{{ edition | default('x') }}",
                "KIM LIP|Kym Lyp|None",
            ),
            (
                "{% for g in genres %}{{ loop.index }}:{{ g }} {% endfor %}",
                "1:K-Pop 2:Dance-Pop 3:Contemporary R&B",
            ),
            ("{{ 'K-Pop' in genres }}|{{ 'x' not in genres }}", "True|True"),
            // An undefined variable is empty, and so is a variable of tracks in a release template.
            (
                "[{{ undefinedvar }}{{ tracktitle }}]{% if undefinedvar %}a{% else %}b{% endif %}",
                "[]b",
            ),
            // Whitespace is collapsed and stripped. A zero-width space is not whitespace.
            (
                "  a\n\n  b\t\tc\x1cd \x0b e\u{a0}f\u{3000}g\u{200b}h  ",
                "a b c d e f g\u{200b}h",
            ),
            ("  {{ releasetitle }}\n", "Kim Lip"),
            ("", ""),
        ];
        for (template, expected) in cases {
            assert_eq!(
                render(template, &release).as_deref(),
                Ok(expected),
                "rendering {template:?}"
            );
        }
    }

    #[test]
    fn test_evaluate_track_template() {
        let (_, track) = debussy();
        let template = PathTemplate::new(
            "{{ tracknumber }}|{{ tracktotal }}|{{ discnumber }}|{{ disctotal }}|{{ duration_seconds }}|\
             {{ trackartists | artistsfmt }}|{{ tracktitle }}|{{ releasetitle }}|{{ compositiondate.year }}|\
             [{{ context.genre }}]|{{ position }}",
        );
        // Without a context and a position. The extension of the track's file is appended.
        assert_eq!(
            evaluate_track_template(&template, &track, None, None).as_deref(),
            Ok(
                "1|6|1|2|444|Claude Debussy performed by Cleveland Orchestra under Pierre Boulez|Gigues: Modéré|Images|\
                 1907|[]|None.opus"
            )
        );
        let context = PathContext {
            genre: Some("K-Pop".to_owned()),
            ..Default::default()
        };
        let with_context = evaluate_track_template(&template, &track, Some(&context), Some("3")).unwrap();
        assert!(with_context.ends_with("|[K-Pop]|3.opus"), "{with_context}");
    }

    #[test]
    fn test_artistsfmt_filter() {
        let (mut release, _) = kimlip();
        let mut fmt = |mapping: ArtistMapping, template: &str| {
            release.releaseartists = mapping;
            render(template, &release).unwrap()
        };
        let plain = "{{ releaseartists | artistsfmt }}";
        let of = |names: &[&str]| artists(names);
        let alias = Artist {
            name: "Alias".to_owned(),
            alias: true,
        };
        assert_eq!(fmt(ArtistMapping::default(), plain), "Unknown Artists");
        let main = |names: &[&str]| ArtistMapping {
            main: of(names),
            ..Default::default()
        };
        assert_eq!(fmt(main(&["A", "B"]), plain), "A & B");
        assert_eq!(fmt(main(&["A", "B", "C"]), plain), "A, B & C");
        assert_eq!(fmt(main(&["A", "B", "C", "D"]), plain), "A et al.");
        // Aliases are not written.
        let mut aliased = main(&["A"]);
        aliased.main.extend([alias.clone(), Artist::new("B")]);
        assert_eq!(fmt(aliased, plain), "A & B");
        let only_alias = ArtistMapping {
            main: vec![alias],
            ..Default::default()
        };
        assert_eq!(fmt(only_alias, plain), "Unknown Artists");
        let mapping = ArtistMapping {
            main: of(&["A"]),
            djmixer: of(&["B"]),
            composer: of(&["C"]),
            ..Default::default()
        };
        assert_eq!(fmt(mapping, plain), "B pres. A");
        let mapping = ArtistMapping {
            main: of(&["A"]),
            composer: of(&["C"]),
            conductor: of(&["D"]),
            ..Default::default()
        };
        assert_eq!(fmt(mapping, plain), "C performed by A under D");
        let mapping = ArtistMapping {
            main: of(&["A"]),
            guest: of(&["B"]),
            producer: of(&["C"]),
            remixer: of(&["D"]),
            ..Default::default()
        };
        assert_eq!(fmt(mapping, plain), "A (feat. B) (prod. C)");
        // The path is stripped, so only guests render without the space before them.
        let mapping = ArtistMapping {
            guest: of(&["B"]),
            ..Default::default()
        };
        assert_eq!(fmt(mapping, plain), "(feat. B)");
        let everyone = ArtistMapping {
            main: of(&["A"]),
            djmixer: of(&["B"]),
            composer: of(&["C"]),
            conductor: of(&["D"]),
            guest: of(&["B"]),
            producer: of(&["C"]),
            ..Default::default()
        };
        assert_eq!(fmt(everyone.clone(), plain), "B pres. A under D (feat. B) (prod. C)");
        // Omitting the DJ mixer reveals the composer.
        assert_eq!(
            fmt(everyone.clone(), "{{ releaseartists | artistsfmt(omit=['djmixer']) }}"),
            "C performed by A under D (feat. B) (prod. C)"
        );
        assert_eq!(
            fmt(
                everyone,
                "{{ releaseartists | artistsfmt(omit=['djmixer', 'composer', 'conductor', 'guest', 'producer']) }}"
            ),
            "A"
        );
    }

    /// A template that fails to render is an error for a track too, instead of a bogus path.
    #[test]
    fn test_evaluate_template_render_error() {
        let (release, track) = kimlip();
        for template in [
            "{{ undefinedvar.attr }}",
            "{{ releasedate.year.nope.nope }}",
            "{{ 1 + 'a' }}",
            "{{ 1 / 0 }}",
            "{{ releasetitle | int | arrayfmt }}",
            "{{ releasetitle | artistsfmt }}",
            "{{ '5' | rjust(3, 'ab') }}",
            // The documented differences from Jinja2. MiniJinja has no methods of Python values and
            // no % formatting, and not every builtin filter of Jinja2 is a builtin filter of it.
            "{{ releasetitle.upper() }}",
            "{{ tracknumber.rjust(2, '0') }}",
            "{{ '%02d' % 5 }}",
            "{{ releasetitle | wordcount }}",
        ] {
            let e = render(template, &release).unwrap_err();
            assert_eq!(e.key, "", "{template:?}");
            let e = evaluate_track_template(&PathTemplate::new(template), &track, None, None).unwrap_err();
            assert_eq!(e.key, "", "{template:?}");
        }
    }

    /// Syntax errors and unknown filters and tests are reported for every template of the
    /// configuration, with the key of the template.
    #[test]
    fn test_path_template_parse_invalid() {
        let valid = PathTemplate::new("{{ releasetitle }}");
        let valid_triad = PathTemplateTriad {
            release: valid.clone(),
            track: valid.clone(),
            all_tracks: valid,
        };
        for invalid in [
            "{% if %}",
            "{{ releasetitle",
            "{% for x in genres %}",
            "{{ releasetitle | nope }}",
            "{{ releasetitle is nope }}",
            // The filters and tests of a branch that is not rendered are validated too.
            "{% if compositiondate %}{{ releasetitle | nope }}{% endif %}",
            "{% if releasetitle is nope %}{% endif %}",
        ] {
            let invalid = PathTemplate::new(invalid);
            for key in ["release", "track", "all_tracks"] {
                let mut triad = valid_triad.clone();
                match key {
                    "release" => triad.release = invalid.clone(),
                    "track" => triad.track = invalid.clone(),
                    _ => triad.all_tracks = invalid.clone(),
                }
                let e = triad.parse().unwrap_err();
                assert_eq!(e.key, key, "{invalid:?}");
                assert!(e.message.starts_with("Failed to compile template: "), "{e}");
            }

            let names: Vec<&str> = PathTemplateConfig::default()
                .triads()
                .iter()
                .map(|(name, _)| *name)
                .collect();
            assert_eq!(names.len(), 12);
            for (i, name) in names.iter().enumerate() {
                for key in ["release", "track", "all_tracks"] {
                    let mut triad = valid_triad.clone();
                    match key {
                        "release" => triad.release = invalid.clone(),
                        "track" => triad.track = invalid.clone(),
                        _ => triad.all_tracks = invalid.clone(),
                    }
                    let mut config = PathTemplateConfig::default();
                    *triad_mut(&mut config, i) = triad;
                    assert_eq!(config.parse().unwrap_err().key, format!("{name}.{key}"));
                }
            }
        }
    }

    /// The triad of the configuration at the index of `PathTemplateConfig::triads`.
    fn triad_mut(config: &mut PathTemplateConfig, index: usize) -> &mut PathTemplateTriad {
        let PathTemplateConfig {
            source,
            releases,
            releases_favorite,
            releases_new,
            releases_added_on,
            releases_released_on,
            artists,
            genres,
            descriptors,
            labels,
            loose_tracks,
            collages,
            playlists: _,
        } = config;
        [
            source,
            releases,
            releases_favorite,
            releases_new,
            releases_added_on,
            releases_released_on,
            artists,
            genres,
            descriptors,
            labels,
            loose_tracks,
            collages,
        ]
        .into_iter()
        .nth(index)
        .unwrap()
    }

    #[test]
    fn test_path_template_value() {
        let template = PathTemplate::new("{{ releasetitle }}");
        assert_eq!(template.text, "{{ releasetitle }}");
        assert_eq!(template, PathTemplate::new("{{ releasetitle }}"));
        assert_ne!(template, PathTemplate::new("{{ tracktitle }}"));
        assert_eq!(template.clone(), template);
        // A template is not validated until it is parsed or evaluated.
        assert_eq!(PathTemplate::new("{% if %}").text, "{% if %}");
    }

    #[test]
    fn test_get_sample_music() {
        let source = Path::new("/music");
        let samples = get_sample_music(source);
        let titles: Vec<(&str, &str)> = samples
            .iter()
            .map(|(r, t)| (r.releasetitle.as_str(), t.tracktitle.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                ("Kim Lip", "Eclipse"),
                ("Young Forever (花樣年華)", "House of Cards"),
                ("Images", "Gigues: Modéré"),
            ]
        );
        for (release, track) in &samples {
            assert_eq!(&*track.release, release);
            assert_eq!(release.source_path.parent(), Some(source));
            assert_eq!(track.source_path.parent(), Some(release.source_path.as_path()));
        }
        let templates = PathTemplateConfig::default();
        let releases: Vec<String> = samples
            .iter()
            .map(|(r, _)| evaluate_release_template(&templates.source.release, r, None, None).unwrap())
            .collect();
        assert_eq!(
            releases,
            [
                "Kim Lip - 2017. Kim Lip - Single [NEW]",
                "BTS - 2016. Young Forever (花樣年華)",
                "Claude Debussy performed by Cleveland Orchestra under Pierre Boulez - 1992. Images",
            ]
        );
        let tracks: Vec<String> = samples
            .iter()
            .map(|(_, t)| evaluate_track_template(&templates.source.track, t, None, None).unwrap())
            .collect();
        assert_eq!(
            tracks,
            [
                "01. Eclipse.opus",
                "02-05. House of Cards.opus",
                "01-01. Gigues: Modéré.opus"
            ]
        );
        assert_eq!(
            evaluate_track_template(&templates.releases_added_on.release, &samples[0].1, None, None).as_deref(),
            Ok("[2023-04-20] Kim Lip - 2017. Kim Lip - Single [NEW].opus")
        );
        assert_eq!(
            evaluate_release_template(&templates.releases_released_on.release, &samples[1].0, None, None).as_deref(),
            Ok("[2016] BTS - 2016. Young Forever (花樣年華)")
        );
    }
}
