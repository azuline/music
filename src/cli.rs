//! The cli module defines the command line interface. It does not have any domain logic of its
//! own. It is dedicated to parsing, resolving arguments, and delegating to the appropriate module.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use crate::audiotags::{AudioTags, AudioTagsError};
use crate::cache::{CacheError, Release, get_release, maybe_invalidate_cache_database, update_cache};
use crate::collages::{
    CollagesError, add_release_to_collage, create_collage, delete_collage, remove_release_from_collage, rename_collage,
    serialize_collage, upsert_collage,
};
use crate::common::{VERSION, normalize_unicode, repr_str};
use crate::config::{Config, ConfigError, VirtualViewEntity};
use crate::playlists::{
    PlaylistsError, add_track_to_playlist, create_playlist, delete_playlist, delete_playlist_cover_art,
    remove_track_from_playlist, rename_playlist, serialize_playlist, set_playlist_cover_art, upsert_playlist,
};
use crate::releases::{
    ReleasesError, SingleReleaseType, create_single_release, delete_release, delete_release_cover_art,
    reflush_releases, run_actions_on_release, serialize_release_metadata, set_release_cover_art, set_release_favorite,
    set_release_new, set_release_rating, upsert_release_metadata,
};
use crate::rule_parser::{Action, InvalidRuleError, Matcher, MatcherExpression, Rule, RuleSyntaxError};
use crate::rules::{
    CallbackError, ExecuteOptions, MetadataMutationPlan, RulesError, TagValue, execute_metadata_rule,
    execute_stored_metadata_rules,
};
use crate::templates::InvalidPathTemplateError;
use crate::tracks::{TracksError, run_actions_on_track};
use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use log::{debug, error, info};

use crate::virtualfs::{
    VirtualFSError, mount_virtualfs, reload_virtualfs, unmount_virtualfs, validate_virtualfs_config,
};
use crate::watcher::start_watchdog;
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, setsid};

use crate::cli::completion::Shell;
use crate::cli::dump::{
    dump_all_artists, dump_all_collages, dump_all_descriptors, dump_all_genres, dump_all_labels, dump_all_playlists,
    dump_all_releases, dump_all_tracks, dump_artist, dump_collage, dump_descriptor, dump_genre, dump_label,
    dump_playlist, dump_release, dump_track, resolve,
};
use crate::cli::templates::preview_path_templates;
use crate::cli::terminal::{Color, Style, echo, echo_raw, style};

pub mod completion;
mod dump;
mod templates;
pub mod terminal;

/// How a command ends other than by succeeding.
#[derive(Debug)]
pub enum CliError {
    /// An error that the user can cause. It is printed as its class and its message, where the
    /// class is the qualified name that the error has in the Python library.
    Expected {
        class: &'static str,
        message: String,
        /// The message with terminal styling, if it has any.
        styled_message: Option<String>,
    },
    /// Any other error.
    Failure(String),
    /// The user ended a prompt without answering it.
    Abort,
}

impl CliError {
    pub fn expected(class: &'static str, message: impl Into<String>) -> CliError {
        CliError::Expected {
            class,
            message: message.into(),
            styled_message: None,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Expected { class, message, .. } => write!(f, "{class}: {message}"),
            CliError::Failure(message) => f.write_str(message),
            CliError::Abort => f.write_str("Aborted!"),
        }
    }
}

impl std::error::Error for CliError {}

impl From<io::Error> for CliError {
    fn from(e: io::Error) -> Self {
        CliError::Failure(e.to_string())
    }
}

impl From<ConfigError> for CliError {
    fn from(e: ConfigError) -> Self {
        match e {
            ConfigError::NotFound(m) => CliError::expected("music.config.ConfigNotFoundError", m),
            ConfigError::Decode(m) => CliError::expected("music.config.ConfigDecodeError", m),
            ConfigError::MissingKey(m) => CliError::expected("music.config.MissingConfigKeyError", m),
            ConfigError::InvalidValue(m) => CliError::expected("music.config.InvalidConfigValueError", m),
            ConfigError::Io(e) => e.into(),
        }
    }
}

impl From<AudioTagsError> for CliError {
    fn from(e: AudioTagsError) -> Self {
        match e {
            AudioTagsError::UnsupportedFiletype(m) => CliError::expected("music.audiotags.UnsupportedFiletypeError", m),
            AudioTagsError::UnsupportedTagValueType(m) => {
                CliError::expected("music.audiotags.UnsupportedTagValueTypeError", m)
            }
            AudioTagsError::Io(m) => CliError::Failure(m),
        }
    }
}

impl From<CacheError> for CliError {
    fn from(e: CacheError) -> Self {
        match e {
            CacheError::AudioTags(e) => e.into(),
            e => CliError::Failure(e.to_string()),
        }
    }
}

impl From<RuleSyntaxError> for CliError {
    fn from(e: RuleSyntaxError) -> Self {
        let indent = " ".repeat(e.index);
        let styled_message = format!(
            "Failed to parse {}, invalid syntax:\n\n    {}\n    {indent}{}\n    {indent}{}\n",
            e.rule_name,
            e.rule,
            style("^", Style::RED),
            style(&e.feedback, Style::BOLD),
        );
        CliError::Expected {
            class: "music.rule_parser.RuleSyntaxError",
            message: e.to_string(),
            styled_message: Some(styled_message),
        }
    }
}

impl From<InvalidRuleError> for CliError {
    fn from(e: InvalidRuleError) -> Self {
        match e {
            InvalidRuleError::Syntax(e) => e.into(),
            InvalidRuleError::Invalid(m) => CliError::expected("music.rule_parser.InvalidRuleError", m),
        }
    }
}

impl From<InvalidPathTemplateError> for CliError {
    fn from(e: InvalidPathTemplateError) -> Self {
        CliError::expected("music.templates.InvalidPathTemplateError", e.message)
    }
}

impl From<RulesError> for CliError {
    fn from(e: RulesError) -> Self {
        match e {
            RulesError::TrackTagNotAllowed(m) => CliError::expected("music.rules.TrackTagNotAllowedError", m),
            RulesError::InvalidReplacementValue(m) => CliError::expected("music.rules.InvalidReplacementValueError", m),
            RulesError::MissingConfirmer(m) | RulesError::Music(m) => CliError::Failure(m),
            RulesError::Cache(e) => e.into(),
            // The callbacks are the preview and the confirmation prompt of this module.
            RulesError::Callback(e) => match e.downcast::<CliError>() {
                Ok(e) => *e,
                Err(e) => CliError::Failure(e.to_string()),
            },
        }
    }
}

impl From<ReleasesError> for CliError {
    fn from(e: ReleasesError) -> Self {
        match e {
            ReleasesError::InvalidCoverArtFile(m) => CliError::expected("music.releases.InvalidCoverArtFileError", m),
            ReleasesError::ReleaseDoesNotExist(m) => CliError::expected("music.releases.ReleaseDoesNotExistError", m),
            ReleasesError::ReleaseEditFailed(m) => CliError::expected("music.releases.ReleaseEditFailedError", m),
            ReleasesError::InvalidReleaseEditResumeFile(m) => {
                CliError::expected("music.releases.InvalidReleaseEditResumeFileError", m)
            }
            ReleasesError::UnknownArtistRole(m) => CliError::expected("music.releases.UnknownArtistRoleError", m),
            ReleasesError::InvalidRatingValue(m) => CliError::expected("music.releases.InvalidRatingValueError", m),
            ReleasesError::Rules(e) => e.into(),
            ReleasesError::Cache(e) => e.into(),
            ReleasesError::Music(m) => CliError::Failure(m),
        }
    }
}

impl From<TracksError> for CliError {
    fn from(e: TracksError) -> Self {
        match e {
            TracksError::TrackDoesNotExist(m) => CliError::expected("music.tracks.TrackDoesNotExistError", m),
            TracksError::Rules(e) => e.into(),
        }
    }
}

impl From<CollagesError> for CliError {
    fn from(e: CollagesError) -> Self {
        match e {
            CollagesError::DescriptionMismatch(m) => CliError::expected("music.collages.DescriptionMismatchError", m),
            CollagesError::CollageModifiedDuringEdit(m) => {
                CliError::expected("music.collages.CollageModifiedDuringEditError", m)
            }
            CollagesError::CollageDoesNotExist(m) => CliError::expected("music.collages.CollageDoesNotExistError", m),
            CollagesError::CollageAlreadyExists(m) => CliError::expected("music.collages.CollageAlreadyExistsError", m),
            CollagesError::ReleaseDoesNotExist(m) => CliError::expected("music.releases.ReleaseDoesNotExistError", m),
            CollagesError::Cache(e) => e.into(),
        }
    }
}

impl From<PlaylistsError> for CliError {
    fn from(e: PlaylistsError) -> Self {
        match e {
            PlaylistsError::DescriptionMismatch(m) => CliError::expected("music.collages.DescriptionMismatchError", m),
            PlaylistsError::PlaylistModifiedDuringEdit(m) => {
                CliError::expected("music.playlists.PlaylistModifiedDuringEditError", m)
            }
            PlaylistsError::PlaylistDoesNotExist(m) => {
                CliError::expected("music.playlists.PlaylistDoesNotExistError", m)
            }
            PlaylistsError::PlaylistAlreadyExists(m) => {
                CliError::expected("music.playlists.PlaylistAlreadyExistsError", m)
            }
            PlaylistsError::TrackDoesNotExist(m) => CliError::expected("music.tracks.TrackDoesNotExistError", m),
            PlaylistsError::InvalidCoverArtFile(m) => CliError::expected("music.releases.InvalidCoverArtFileError", m),
            PlaylistsError::Cache(e) => e.into(),
        }
    }
}

type Result<T> = std::result::Result<T, CliError>;

/// Display a colored diff of the metadata changes the rules engine intends to write.
fn preview_changes(c: &Config, plan: &MetadataMutationPlan) {
    for (pathtext, changes) in plan.describe(c) {
        echo(&style(&pathtext, Style::UNDERLINE));
        for (tag, old, new) in changes {
            echo(&format!(
                "      {tag}: {} -> {}",
                style(&display_tag_value(&old), Style::RED),
                style(
                    &display_tag_value(&new),
                    Style {
                        fg: Some(Color::Green),
                        ..Style::BOLD
                    }
                ),
            ));
        }
    }
}

/// The value of a tag as the preview shows it. The Python CLI printed the Python value, and this
/// is the same text. A tag without a value is shown as nothing.
fn display_tag_value(value: &TagValue) -> String {
    match value {
        TagValue::None => String::new(),
        TagValue::Str(x) => x.clone(),
        TagValue::Int(x) => x.to_string(),
        TagValue::Bool(true) => "True".to_owned(),
        TagValue::Bool(false) => "False".to_owned(),
        TagValue::Date(x) => x.to_string(),
        TagValue::DateRange(x) => x.to_string(),
        TagValue::List(xs) => format!("[{}]", xs.iter().map(|x| repr_str(x)).collect::<Vec<_>>().join(", ")),
    }
}

const ENTER_NUMBER_TO_CONFIRM_ABOVE_COUNT: usize = 25;

/// Prompt the user to confirm writing `num_changes` changes. Returns whether to proceed.
fn confirm_changes(num_changes: usize) -> Result<bool> {
    echo("");
    let count = style(&num_changes.to_string(), Style::BOLD);
    if num_changes > ENTER_NUMBER_TO_CONFIRM_ABOVE_COUNT {
        loop {
            let userconfirmation = terminal::prompt(&format!(
                "Write changes to {num_changes} tracks? Enter {count} to confirm (or 'no' to abort)"
            ))?;
            if userconfirmation == "no" {
                return Ok(false);
            }
            if userconfirmation == num_changes.to_string() {
                echo("");
                return Ok(true);
            }
        }
    }
    if !terminal::confirm(&format!("Write changes to {count} tracks?"), true)? {
        return Ok(false);
    }
    echo("");
    Ok(true)
}

/// Run the rules engine with the preview and the confirmation prompt of this module.
fn with_execute_options<T, E: Into<CliError>>(
    dry_run: bool,
    yes: bool,
    f: impl FnOnce(&mut ExecuteOptions<'_>) -> std::result::Result<T, E>,
) -> Result<T> {
    let mut preview = |c: &Config, plan: &MetadataMutationPlan| -> std::result::Result<(), CallbackError> {
        preview_changes(c, plan);
        Ok(())
    };
    let mut confirm = |num_changes: usize| -> std::result::Result<bool, CallbackError> {
        confirm_changes(num_changes).map_err(|e| Box::new(e) as CallbackError)
    };
    let mut options = ExecuteOptions {
        dry_run,
        confirm_yes: !yes,
        preview: Some(&mut preview),
        confirm: Some(&mut confirm),
    };
    f(&mut options).map_err(Into::into)
}

/// Where `--apply` reads the edited text from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyFrom {
    Stdin,
    File(PathBuf),
}

impl ApplyFrom {
    /// Parse the value of `--apply`. A file that cannot be read is an error of the command line.
    fn parse(value: &str) -> std::result::Result<ApplyFrom, String> {
        if value == "-" {
            return Ok(ApplyFrom::Stdin);
        }
        match fs::metadata(value) {
            Ok(m) if m.is_dir() => Err(format!("'{value}': Is a directory")),
            Ok(_) => Ok(ApplyFrom::File(PathBuf::from(value))),
            Err(e) => Err(format!("'{value}': {e}")),
        }
    }

    fn read(&self) -> Result<String> {
        let text = match self {
            ApplyFrom::Stdin => {
                let mut text = String::new();
                io::stdin().lock().read_to_string(&mut text)?;
                text
            }
            ApplyFrom::File(path) => fs::read_to_string(path)?,
        };
        // Python reads text with universal newlines.
        Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
    }
}

/// Run one of the three editing workflows on `text` and return the edited text, or None if there
/// is nothing to apply. By default, the text is opened in $EDITOR. For non-interactive use (scripts
/// and agent harnesses), `print_only` writes the text to stdout and `apply_from` reads the edited
/// text from a file or stdin.
fn edit_text(text: &str, options: &EditOptions, extension: &str) -> Result<Option<String>> {
    if options.print_only && options.apply_from.is_some() {
        return Err(CliError::expected(
            "music.cli.InvalidEditOptionsError",
            "--print and --apply are mutually exclusive",
        ));
    }
    if options.print_only {
        echo_raw(text);
        if !text.ends_with('\n') {
            echo("");
        }
        return Ok(None);
    }
    if let Some(apply_from) = &options.apply_from {
        return apply_from.read().map(Some);
    }
    terminal::edit(text, extension)
}

struct Context {
    config: Config,
    config_path: Option<PathBuf>,
    /// The command line of the process.
    args: Vec<OsString>,
}

#[derive(Debug, Parser)]
#[command(
    name = "music",
    about = "A music manager with a virtual filesystem.",
    disable_help_subcommand = true,
    max_term_width = 100
)]
pub struct Cli {
    /// Emit verbose logging.
    #[arg(long, short)]
    pub verbose: bool,
    /// Override the config file location.
    #[arg(long, short, value_name = "PATH", value_hint = clap::ValueHint::FilePath)]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print version.
    Version,
    /// Utilities for configuring this project.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Manage the read cache.
    #[command(subcommand)]
    Cache(CacheCommand),
    /// Manage the virtual filesystem.
    #[command(subcommand)]
    Fs(FsCommand),
    /// Manage the web app.
    #[cfg(feature = "web")]
    #[command(subcommand)]
    Web(WebCommand),
    /// Rewrite the tags of a release's tracks in Music's canonical format, move its embedded cover
    /// arts into an external cover art file, and rename its source directory and files per the
    /// source path templates. Accepts a release's UUID/path. If no release is specified, all
    /// releases are reflushed.
    Reflush {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: Option<String>,
        /// Rename the source directories and files per the source path templates (default: the
        /// rename_source_files configuration option).
        #[arg(long, overrides_with = "no_rename")]
        rename: bool,
        /// Do not rename the source directories and files.
        #[arg(long, overrides_with = "rename")]
        no_rename: bool,
        /// Move the cover arts embedded in the tracks into external cover art files (default: the
        /// extract_embedded_cover_arts configuration option).
        #[arg(long, overrides_with = "no_extract_covers")]
        extract_covers: bool,
        /// Do not move the cover arts embedded in the tracks.
        #[arg(long, overrides_with = "extract_covers")]
        no_extract_covers: bool,
    },
    /// Manage releases.
    #[command(subcommand)]
    Releases(ReleasesCommand),
    /// Manage tracks.
    #[command(subcommand)]
    Tracks(TracksCommand),
    /// Manage collages.
    #[command(subcommand)]
    Collages(CollagesCommand),
    /// Manage playlists.
    #[command(subcommand)]
    Playlists(PlaylistsCommand),
    /// Manage artists.
    #[command(subcommand)]
    Artists(ArtistsCommand),
    /// Manage genres.
    #[command(subcommand)]
    Genres(GenresCommand),
    /// Manage labels.
    #[command(subcommand)]
    Labels(LabelsCommand),
    /// Manage descriptors.
    #[command(subcommand)]
    Descriptors(DescriptorsCommand),
    /// Run metadata update rules on the entire library.
    #[command(subcommand)]
    Rules(RulesCommand),
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Generate a shell completion script.
    GenerateCompletion {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Preview the configured path templates with sample data.
    PreviewTemplates,
}

#[derive(Debug, Subcommand)]
enum CacheCommand {
    /// Synchronize the read cache with new changes in the source directory.
    Update {
        /// Force re-read all data from disk, even for unchanged files.
        #[arg(long, short)]
        force: bool,
    },
    /// Start a watchdog to auto-update the cache when the source directory changes.
    Watch {
        /// Run the filesystem watcher in the foreground (default: daemon).
        #[arg(long, short)]
        foreground: bool,
        /// Set on the daemon process that this command starts.
        #[arg(long, hide = true)]
        daemonized: bool,
    },
    /// Stop the running watchdog.
    Unwatch,
}

#[derive(Debug, Subcommand)]
enum FsCommand {
    /// Mount the virtual filesystem.
    Mount {
        /// Run the FUSE controller in the foreground (default: daemon).
        #[arg(long, short)]
        foreground: bool,
        /// Set on the daemon process that this command starts.
        #[arg(long, hide = true)]
        daemonized: bool,
    },
    /// Reload the configuration of the mounted virtual filesystem, without remounting it.
    Reload,
    /// Unmount the virtual filesystem.
    Unmount,
}

#[cfg(feature = "web")]
#[derive(Debug, Subcommand)]
enum WebCommand {
    /// Serve the web app.
    Serve {
        /// Run the server in the foreground (default: daemon).
        #[arg(long, short)]
        foreground: bool,
        /// Set on the daemon process that this command starts.
        #[arg(long, hide = true)]
        daemonized: bool,
    },
    /// Reload the configuration of the running web app, without restarting it.
    Reload,
    /// Stop the running web app.
    Stop,
}

/// The options of the commands that edit text, for editing it without $EDITOR.
#[derive(Debug, Args)]
struct EditOptions {
    /// Print the editable text to stdout instead of opening $EDITOR.
    #[arg(long = "print", short = 'p')]
    print_only: bool,
    /// Apply the edited text from a file (or - for stdin) instead of opening $EDITOR.
    #[arg(long = "apply", short = 'a', value_name = "FILENAME", value_parser = ApplyFrom::parse, value_hint = clap::ValueHint::FilePath)]
    apply_from: Option<ApplyFrom>,
}

/// The options of the commands that run actions of the rules engine.
#[derive(Debug, Args)]
struct RunOptions {
    /// Display intended changes without applying them.
    #[arg(long, short)]
    dry_run: bool,
    /// Bypass confirmation prompts.
    #[arg(long, short)]
    yes: bool,
}

#[derive(Debug, Subcommand)]
enum ReleasesCommand {
    /// Print a single release (in JSON). Accepts a release's UUID/path.
    Print {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
    },
    /// Print all releases (in JSON). Accepts an optional rules matcher to filter the releases.
    PrintAll { matcher: Option<String> },
    /// Edit a release's metadata in $EDITOR. Accepts a release's UUID/path.
    ///
    /// For non-interactive use, --print writes the metadata TOML to stdout, and --apply submits an
    /// edited TOML from a file or stdin.
    Edit {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
        /// Resume a failed release edit.
        #[arg(long, short, value_name = "PATH", value_hint = clap::ValueHint::FilePath)]
        resume: Option<PathBuf>,
        #[command(flatten)]
        edit: EditOptions,
    },
    /// Toggle a release's "new"-ness. Accepts a release's UUID/path.
    ToggleNew {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
    },
    /// Toggle a release's "favorite" status. Accepts a release's UUID/path.
    ToggleFavorite {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
    },
    /// Set a release's rating (1-100) or clear it. Accepts a release's UUID/path.
    SetRating {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
        rating: Option<i64>,
        /// Clear the rating (set to unrated).
        #[arg(long)]
        clear: bool,
    },
    /// Delete a release from the library. The release is moved to the trash bin, following the
    /// freedesktop spec. Accepts a release's UUID/path.
    Delete {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
    },
    /// Set/replace the cover art of a release. Accepts a release's UUID/path.
    SetCover {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
        #[arg(value_hint = clap::ValueHint::FilePath)]
        cover: PathBuf,
    },
    /// Delete the cover art of a release. Accepts a release's UUID/path.
    DeleteCover {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
    },
    /// Run rule engine actions on all tracks in a release. Accepts a release's UUID/path.
    RunRule {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        release: String,
        actions: Vec<String>,
        #[command(flatten)]
        run: RunOptions,
    },
    /// Create a single release for the given track, and copy the track into it. Only accepts a
    /// track path.
    CreateSingle {
        #[arg(value_hint = clap::ValueHint::FilePath)]
        track_path: PathBuf,
        /// Set the single as a loose track.
        #[arg(long, short)]
        loose_track: bool,
        /// Update playlist references to point to the new track.
        #[arg(long, short)]
        update_references: bool,
    },
}

#[derive(Debug, Subcommand)]
enum TracksCommand {
    /// Print a single track (in JSON). Accepts a tracks's UUID/path.
    Print {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        track: String,
    },
    /// Print all tracks (in JSON). Accepts an optional rules matcher to filter the tracks.
    PrintAll { matcher: Option<String> },
    /// Run rule engine actions on a single track. Accepts a track's UUID/path.
    RunRule {
        #[arg(value_hint = clap::ValueHint::AnyPath)]
        track: String,
        actions: Vec<String>,
        #[command(flatten)]
        run: RunOptions,
    },
}

#[derive(Debug, Subcommand)]
enum CollagesCommand {
    /// Create a new collage.
    Create { name: String },
    /// Rename a collage. Accepts a collage's name/path.
    Rename { old_name: String, new_name: String },
    /// Delete a collage. Accepts a collage's name/path.
    Delete { collage: String },
    /// Add a release to a collage. Accepts a collage's name/path and a release's UUID/path.
    AddRelease { collage: String, release: String },
    /// Remove a release from a collage. Accepts a collage's name/path and a release's UUID/path.
    RemoveRelease { collage: String, release: String },
    /// Edit (reorder/remove releases from) a collage in $EDITOR. Accepts a collage's name/path.
    ///
    /// For non-interactive use, --print writes the collage's release lines to stdout, and --apply
    /// submits the edited lines from a file or stdin.
    Edit {
        collage: String,
        #[command(flatten)]
        edit: EditOptions,
    },
    /// Print a collage (in JSON). Accepts a collage's name/path.
    Print { collage: String },
    /// Print all collages (in JSON).
    PrintAll,
}

#[derive(Debug, Subcommand)]
enum PlaylistsCommand {
    /// Create a new playlist.
    Create { name: String },
    /// Rename a playlist. Accepts a playlist's name/path.
    Rename { old_name: String, new_name: String },
    /// Delete a playlist. Accepts a playlist's name/path.
    Delete { playlist: String },
    /// Add a track to a playlist. Accepts a playlist's name/path and a track's UUID/path.
    AddTrack { playlist: String, track: String },
    /// Remove a track from a playlist. Accepts a playlist's name/path and a track's UUID/path.
    RemoveTrack { playlist: String, track: String },
    /// Edit a playlist in $EDITOR. Reorder lines to update the ordering of tracks. Delete lines to
    /// delete tracks from the playlist.
    ///
    /// For non-interactive use, --print writes the playlist's track lines to stdout, and --apply
    /// submits the edited lines from a file or stdin.
    Edit {
        playlist: String,
        #[command(flatten)]
        edit: EditOptions,
    },
    /// Print a playlist (in JSON). Accepts a playlist's name/path.
    Print { playlist: String },
    /// Print all playlists (in JSON).
    PrintAll,
    /// Set the cover art of a playlist. Accepts a playlist's name/path and a path to an image.
    SetCover {
        playlist: String,
        #[arg(value_hint = clap::ValueHint::FilePath)]
        cover: PathBuf,
    },
    /// Delete the cover art of a playlist. Accepts a playlist's name/path.
    DeleteCover { playlist: String },
}

#[derive(Debug, Subcommand)]
enum ArtistsCommand {
    /// Print a artist (in JSON). Accepts a artist's name.
    Print { artist: String },
    /// Print all artists (in JSON).
    PrintAll,
}

#[derive(Debug, Subcommand)]
enum GenresCommand {
    /// Print a genre (in JSON). Accepts a genre's name.
    Print { genre: String },
    /// Print all genres (in JSON).
    PrintAll,
}

#[derive(Debug, Subcommand)]
enum LabelsCommand {
    /// Print a label (in JSON). Accepts a label's name.
    Print { label: String },
    /// Print all labels (in JSON).
    PrintAll,
}

#[derive(Debug, Subcommand)]
enum DescriptorsCommand {
    /// Print a descriptor (in JSON). Accepts a descriptor's name.
    Print { descriptor: String },
    /// Print all descriptors (in JSON).
    PrintAll,
}

#[derive(Debug, Subcommand)]
enum RulesCommand {
    /// Run an ad hoc rule.
    Run {
        matcher: String,
        actions: Vec<String>,
        #[command(flatten)]
        run: RunOptions,
        /// Ignore tracks matching this matcher.
        #[arg(long, short)]
        ignore: Vec<String>,
    },
    /// Run the rules stored in the config.
    RunStored {
        #[command(flatten)]
        run: RunOptions,
    },
}

/// Run the command line that was passed to the process.
pub fn run(args: Vec<OsString>) -> Result<()> {
    let cli = Cli::parse_from(&args);
    let config = Config::parse(cli.config.as_deref())?;
    log::set_max_level(if cli.verbose {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
    maybe_invalidate_cache_database(&config)?;
    let ctx = Context {
        config,
        config_path: cli.config,
        args,
    };

    match cli.command {
        Command::Version => {
            echo(VERSION);
            Ok(())
        }
        Command::Config(command) => config_command(&ctx, command),
        Command::Cache(command) => cache_command(&ctx, command),
        Command::Fs(command) => fs_command(ctx, command),
        #[cfg(feature = "web")]
        Command::Web(command) => web_command(ctx, command),
        Command::Reflush {
            release,
            rename,
            no_rename,
            extract_covers,
            no_extract_covers,
        } => {
            let release_ids = match release {
                Some(release) => Some(vec![parse_release_argument(&release, Some(&ctx.config))?]),
                None => None,
            };
            reflush_releases(
                &ctx.config,
                release_ids.as_deref(),
                flag_pair(rename, no_rename),
                flag_pair(extract_covers, no_extract_covers),
            )?;
            Ok(())
        }
        Command::Releases(command) => releases_command(&ctx, command),
        Command::Tracks(command) => tracks_command(&ctx, command),
        Command::Collages(command) => collages_command(&ctx, command),
        Command::Playlists(command) => playlists_command(&ctx, command),
        Command::Artists(ArtistsCommand::Print { artist }) => {
            echo(&dump_artist(&ctx.config, &artist)?);
            Ok(())
        }
        Command::Artists(ArtistsCommand::PrintAll) => {
            echo(&dump_all_artists(&ctx.config)?);
            Ok(())
        }
        Command::Genres(GenresCommand::Print { genre }) => {
            echo(&dump_genre(&ctx.config, &genre)?);
            Ok(())
        }
        Command::Genres(GenresCommand::PrintAll) => {
            echo(&dump_all_genres(&ctx.config)?);
            Ok(())
        }
        Command::Labels(LabelsCommand::Print { label }) => {
            echo(&dump_label(&ctx.config, &label)?);
            Ok(())
        }
        Command::Labels(LabelsCommand::PrintAll) => {
            echo(&dump_all_labels(&ctx.config)?);
            Ok(())
        }
        Command::Descriptors(DescriptorsCommand::Print { descriptor }) => {
            echo(&dump_descriptor(&ctx.config, &descriptor)?);
            Ok(())
        }
        Command::Descriptors(DescriptorsCommand::PrintAll) => {
            echo(&dump_all_descriptors(&ctx.config)?);
            Ok(())
        }
        Command::Rules(command) => rules_command(&ctx, command),
    }
}

/// The value of a pair of `--flag` and `--no-flag` options: None if neither was passed.
fn flag_pair(yes: bool, no: bool) -> Option<bool> {
    match (yes, no) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

fn config_command(ctx: &Context, command: ConfigCommand) -> Result<()> {
    match command {
        ConfigCommand::GenerateCompletion { shell } => {
            echo_raw(&completion::source(shell));
            Ok(())
        }
        ConfigCommand::PreviewTemplates => preview_path_templates(&ctx.config),
    }
}

fn cache_command(ctx: &Context, command: CacheCommand) -> Result<()> {
    match command {
        CacheCommand::Update { force } => Ok(update_cache(&ctx.config, force, false)?),
        CacheCommand::Watch { foreground, daemonized } => {
            if !foreground && !daemonize(ctx, daemonized, Some(&ctx.config.watchdog_pid_path()))? {
                return Ok(());
            }
            start_watchdog(&ctx.config, None)
                .map_err(|e| CliError::Failure(format!("Failed to watch the source directory: {e}")))
        }
        CacheCommand::Unwatch => {
            let pid_path = ctx.config.watchdog_pid_path();
            let Ok(pid) = fs::read_to_string(&pid_path) else {
                info!("No-Op: No known watchdog running");
                std::process::exit(1);
            };
            match pid
                .trim()
                .parse::<i32>()
                .map(|pid| (pid, kill(Pid::from_raw(pid), Signal::SIGTERM)))
            {
                Ok((pid, Ok(()))) => info!("Killed watchdog at process {pid}"),
                Ok((pid, Err(_))) => info!("No-Op: Process {pid} not found"),
                Err(_) => info!(
                    "No-Op: Ignoring improperly formatted pid file at {}",
                    pid_path.display()
                ),
            }
            Ok(fs::remove_file(&pid_path)?)
        }
    }
}

fn fs_command(ctx: Context, command: FsCommand) -> Result<()> {
    match command {
        FsCommand::Mount { foreground, daemonized } => {
            ctx.config.validate_path_templates_expensive()?;
            if !foreground && !daemonize(&ctx, daemonized, None)? {
                return Ok(());
            }

            // Trigger a cache refresh in the background when we first mount the filesystem.
            let config = ctx.config.clone();
            std::thread::spawn(move || {
                if let Err(e) = update_cache(&config, false, false) {
                    error!("Failed to update the read cache after mounting the virtual filesystem: {e}");
                }
            });
            let config_path = ctx.config_path;
            let reload_config = move || Config::parse(config_path.as_deref()).map_err(|e| e.to_string());
            match mount_virtualfs(ctx.config, Some(Box::new(reload_config))) {
                Ok(()) => Ok(()),
                Err(VirtualFSError::Config(e)) => Err(e.into()),
                Err(VirtualFSError::Cache(e)) => Err(e.into()),
                Err(e @ VirtualFSError::Io(_)) => Err(CliError::Failure(e.to_string())),
            }
        }
        FsCommand::Reload => {
            // Fail here, in front of the user, instead of in the logs of the mounted process.
            // Starting this command with the changed configuration may have invalidated the cache.
            // Signal the mounted processes anyways: they reject the configuration as we did, keep
            // their current one, and restore the cache.
            let valid = validate_virtualfs_config(&ctx.config);
            let pids = reload_virtualfs(&ctx.config);
            valid?;
            if pids.is_empty() {
                info!("No-Op: No known virtual filesystem mounted");
                std::process::exit(1);
            }
            for pid in pids {
                info!("Signalled the virtual filesystem at process {pid} to reload its configuration");
            }
            Ok(())
        }
        FsCommand::Unmount => {
            unmount_virtualfs(&ctx.config);
            Ok(())
        }
    }
}

#[cfg(feature = "web")]
fn web_command(ctx: Context, command: WebCommand) -> Result<()> {
    use crate::web::{reload_web, serve_web, stop_web};
    match command {
        WebCommand::Serve { foreground, daemonized } => {
            if !foreground && !daemonize(&ctx, daemonized, Some(&ctx.config.web_pid_path()))? {
                return Ok(());
            }
            let config_path = ctx.config_path.unwrap_or_else(crate::config::config_path);
            serve_web(ctx.config, config_path).map_err(|e| CliError::Failure(e.to_string()))
        }
        WebCommand::Reload => {
            let Some(pid) = reload_web(&ctx.config) else {
                info!("No-Op: No known web app running");
                std::process::exit(1);
            };
            info!("Signalled the web app at process {pid} to reload its configuration");
            Ok(())
        }
        WebCommand::Stop => {
            let Some(pid) = stop_web(&ctx.config) else {
                info!("No-Op: No known web app running");
                std::process::exit(1);
            };
            info!("Stopped the web app at process {pid}");
            Ok(())
        }
    }
}

/// Continue this command in a background daemon. Returns whether this process is the daemon: the
/// foreground process starts the daemon and is to exit.
///
/// The daemon is a new process that runs the same command line, as a process with threads cannot
/// safely fork. `daemonized` is the flag that tells the new process that it is the daemon.
fn daemonize(ctx: &Context, daemonized: bool, pid_path: Option<&Path>) -> Result<bool> {
    if daemonized {
        // Detach from the terminal of the foreground process.
        let _ = setsid();
        return Ok(true);
    }

    // Check whether the daemon in the PID file is running. A file that is not a PID is ignored.
    if let Some(pid_path) = pid_path
        && let Ok(existing_pid) = fs::read_to_string(pid_path)
    {
        match existing_pid.trim().parse::<i32>() {
            // Signal 0 does nothing, but errors if the process doesn't exist.
            Ok(existing_pid) if kill(Pid::from_raw(existing_pid), None).is_ok() => {
                return Err(CliError::expected(
                    "music.cli.DaemonAlreadyRunningError",
                    format!("Daemon is already running in process {existing_pid}"),
                ));
            }
            Ok(existing_pid) => debug!("Ignoring pid file with a pid that isn't running: {existing_pid}"),
            Err(_) => debug!("Ignoring improperly formatted pid file at {}", pid_path.display()),
        }
    }

    let daemon = std::process::Command::new(std::env::current_exe()?)
        .args(&ctx.args[1..])
        .arg("--daemonized")
        .stdin(std::process::Stdio::null())
        .spawn()?;
    if let Some(pid_path) = pid_path {
        fs::write(pid_path, daemon.id().to_string())?;
    }
    Ok(false)
}

fn parse_matcher(matcher: Option<&str>) -> Result<Option<MatcherExpression>> {
    match matcher {
        Some(matcher) if !matcher.is_empty() => Ok(Some(Matcher::parse(matcher, "matcher")?)),
        _ => Ok(None),
    }
}

fn parse_actions(actions: &[String]) -> Result<Vec<Action>> {
    actions
        .iter()
        .map(|a| Action::parse(a, None, None).map_err(Into::into))
        .collect()
}

/// The release whose flag a toggle command flips: toggling is an affordance of the command line over
/// the setters of the library.
fn release_to_toggle(c: &Config, release_id: &str) -> Result<Release> {
    Ok(get_release(c, release_id)?
        .ok_or_else(|| ReleasesError::ReleaseDoesNotExist(format!("Release {release_id} does not exist")))?)
}

fn releases_command(ctx: &Context, command: ReleasesCommand) -> Result<()> {
    let c = &ctx.config;
    match command {
        ReleasesCommand::Print { release } => {
            let release = parse_release_argument(&release, Some(c))?;
            echo(&dump_release(c, &release)?);
        }
        ReleasesCommand::PrintAll { matcher } => {
            let matcher = parse_matcher(matcher.as_deref())?;
            echo(&dump_all_releases(c, matcher.as_ref())?);
        }
        ReleasesCommand::Edit { release, resume, edit } => {
            let release = parse_release_argument(&release, Some(c))?;
            let original_toml = serialize_release_metadata(c, &release, resume.as_deref())?;
            let toml = edit_text(&original_toml, &edit, ".toml")?;
            if edit.print_only {
                return Ok(());
            }
            let toml = toml.unwrap_or_else(|| original_toml.clone());
            if original_toml == toml && resume.is_none() {
                info!("Aborting manual release edit: no metadata change detected.");
                return Ok(());
            }
            // An edit in $EDITOR must not undo the changes made while the editor was open. An
            // --apply or a resumed edit is submitted as is: the caller decides what the release
            // becomes.
            let interactive = edit.apply_from.is_none() && resume.is_none();
            upsert_release_metadata(
                c,
                &release,
                &toml,
                resume.as_deref(),
                interactive.then_some(original_toml.as_str()),
            )?;
        }
        ReleasesCommand::ToggleNew { release } => {
            let release = parse_release_argument(&release, Some(c))?;
            let new = release_to_toggle(c, &release)?.new;
            set_release_new(c, &release, !new)?;
        }
        ReleasesCommand::ToggleFavorite { release } => {
            let release = parse_release_argument(&release, Some(c))?;
            let favorite = release_to_toggle(c, &release)?.favorite;
            set_release_favorite(c, &release, !favorite)?;
        }
        ReleasesCommand::SetRating { release, rating, clear } => {
            let release = parse_release_argument(&release, Some(c))?;
            if clear {
                set_release_rating(c, &release, None)?;
            } else if let Some(rating) = rating {
                set_release_rating(c, &release, Some(rating))?;
            } else {
                Cli::command()
                    .error(
                        ErrorKind::MissingRequiredArgument,
                        "Must provide a rating value (1-100) or use --clear.",
                    )
                    .exit();
            }
        }
        ReleasesCommand::Delete { release } => {
            let release = parse_release_argument(&release, Some(c))?;
            delete_release(c, &release)?;
        }
        ReleasesCommand::SetCover { release, cover } => {
            let release = parse_release_argument(&release, Some(c))?;
            set_release_cover_art(c, &release, &cover)?;
        }
        ReleasesCommand::DeleteCover { release } => {
            let release = parse_release_argument(&release, Some(c))?;
            delete_release_cover_art(c, &release)?;
        }
        ReleasesCommand::RunRule { release, actions, run } => {
            let release = parse_release_argument(&release, Some(c))?;
            let actions = parse_actions(&actions)?;
            with_execute_options(run.dry_run, run.yes, |options| {
                run_actions_on_release(c, &release, &actions, options)
            })?;
        }
        ReleasesCommand::CreateSingle {
            track_path,
            loose_track,
            update_references,
        } => {
            let releasetype = if loose_track {
                SingleReleaseType::LooseTrack
            } else {
                SingleReleaseType::Single
            };
            create_single_release(c, &track_path, releasetype, update_references)?;
        }
    }
    Ok(())
}

fn tracks_command(ctx: &Context, command: TracksCommand) -> Result<()> {
    let c = &ctx.config;
    match command {
        TracksCommand::Print { track } => {
            let track = parse_track_argument(&track)?;
            echo(&dump_track(c, &track)?);
        }
        TracksCommand::PrintAll { matcher } => {
            let matcher = parse_matcher(matcher.as_deref())?;
            echo(&dump_all_tracks(c, matcher.as_ref())?);
        }
        TracksCommand::RunRule { track, actions, run } => {
            let track = parse_track_argument(&track)?;
            let actions = parse_actions(&actions)?;
            with_execute_options(run.dry_run, run.yes, |options| {
                run_actions_on_track(c, &track, &actions, options)
            })?;
        }
    }
    Ok(())
}

fn collages_command(ctx: &Context, command: CollagesCommand) -> Result<()> {
    let c = &ctx.config;
    match command {
        CollagesCommand::Create { name } => create_collage(c, &name)?,
        CollagesCommand::Rename { old_name, new_name } => {
            let old_name = parse_collage_argument(c, &old_name);
            rename_collage(c, &old_name, &new_name)?;
        }
        CollagesCommand::Delete { collage } => {
            let collage = parse_collage_argument(c, &collage);
            delete_collage(c, &collage)?;
        }
        CollagesCommand::AddRelease { collage, release } => {
            let collage = parse_collage_argument(c, &collage);
            let release = parse_release_argument(&release, Some(c))?;
            add_release_to_collage(c, &collage, &release)?;
        }
        CollagesCommand::RemoveRelease { collage, release } => {
            let collage = parse_collage_argument(c, &collage);
            let release = parse_release_argument(&release, Some(c))?;
            remove_release_from_collage(c, &collage, &release)?;
        }
        CollagesCommand::Edit { collage, edit } => {
            let collage = parse_collage_argument(c, &collage);
            let original_descriptions = serialize_collage(c, &collage)?;
            let edited_descriptions = edit_text(&original_descriptions, &edit, ".txt")?;
            if edit.print_only {
                return Ok(());
            }
            let Some(edited_descriptions) = edited_descriptions else {
                info!("Aborting: metadata file not submitted.");
                return Ok(());
            };
            // An edit in $EDITOR must not undo the changes made while the editor was open. An
            // --apply is submitted as is: the caller decides what the collage becomes.
            let interactive = edit.apply_from.is_none();
            upsert_collage(
                c,
                &collage,
                &edited_descriptions,
                interactive.then_some(original_descriptions.as_str()),
            )?;
        }
        CollagesCommand::Print { collage } => {
            let collage = parse_collage_argument(c, &collage);
            echo(&dump_collage(c, &collage)?);
        }
        CollagesCommand::PrintAll => echo(&dump_all_collages(c)?),
    }
    Ok(())
}

fn playlists_command(ctx: &Context, command: PlaylistsCommand) -> Result<()> {
    let c = &ctx.config;
    match command {
        PlaylistsCommand::Create { name } => create_playlist(c, &name)?,
        PlaylistsCommand::Rename { old_name, new_name } => {
            let old_name = parse_playlist_argument(c, &old_name);
            rename_playlist(c, &old_name, &new_name)?;
        }
        PlaylistsCommand::Delete { playlist } => {
            let playlist = parse_playlist_argument(c, &playlist);
            delete_playlist(c, &playlist)?;
        }
        PlaylistsCommand::AddTrack { playlist, track } => {
            let playlist = parse_playlist_argument(c, &playlist);
            let track = parse_track_argument(&track)?;
            add_track_to_playlist(c, &playlist, &track)?;
        }
        PlaylistsCommand::RemoveTrack { playlist, track } => {
            let playlist = parse_playlist_argument(c, &playlist);
            let track = parse_track_argument(&track)?;
            remove_track_from_playlist(c, &playlist, &track)?;
        }
        PlaylistsCommand::Edit { playlist, edit } => {
            let playlist = parse_playlist_argument(c, &playlist);
            let original_descriptions = serialize_playlist(c, &playlist)?;
            let edited_descriptions = edit_text(&original_descriptions, &edit, ".txt")?;
            if edit.print_only {
                return Ok(());
            }
            let Some(edited_descriptions) = edited_descriptions else {
                info!("Aborting: metadata file not submitted.");
                return Ok(());
            };
            // An edit in $EDITOR must not undo the changes made while the editor was open. An
            // --apply is submitted as is: the caller decides what the playlist becomes.
            let interactive = edit.apply_from.is_none();
            upsert_playlist(
                c,
                &playlist,
                &edited_descriptions,
                interactive.then_some(original_descriptions.as_str()),
            )?;
        }
        PlaylistsCommand::Print { playlist } => {
            let playlist = parse_playlist_argument(c, &playlist);
            echo(&dump_playlist(c, &playlist)?);
        }
        PlaylistsCommand::PrintAll => echo(&dump_all_playlists(c)?),
        PlaylistsCommand::SetCover { playlist, cover } => {
            let playlist = parse_playlist_argument(c, &playlist);
            set_playlist_cover_art(c, &playlist, &cover)?;
        }
        PlaylistsCommand::DeleteCover { playlist } => {
            let playlist = parse_playlist_argument(c, &playlist);
            delete_playlist_cover_art(c, &playlist)?;
        }
    }
    Ok(())
}

fn rules_command(ctx: &Context, command: RulesCommand) -> Result<()> {
    let c = &ctx.config;
    match command {
        RulesCommand::Run {
            matcher,
            actions,
            run,
            ignore,
        } => {
            if actions.is_empty() {
                info!("No-Op: No actions passed");
                return Ok(());
            }
            let rule = Rule::parse(&matcher, &actions, &ignore)?;
            with_execute_options(run.dry_run, run.yes, |options| execute_metadata_rule(c, &rule, options))
        }
        RulesCommand::RunStored { run } => with_execute_options(run.dry_run, run.yes, |options| {
            execute_stored_metadata_rules(c, options)
        }),
    }
}

/// The release ID in the name of a datafile, `.rose.{uuid}.toml`.
fn datafile_release_id(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(".rose.")?;
    let (id, rest) = rest.split_once('.')?;
    (!id.is_empty() && rest.starts_with("toml")).then_some(id)
}

/// Make a path absolute without resolving its symlinks.
fn abspath(path: &str) -> PathBuf {
    let absolute = match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => PathBuf::from(path),
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component),
        }
    }
    normalized
}

/// Takes in a release argument and normalizes it to the release ID.
///
/// If a config is passed, a path outside of the virtual filesystem must be the path of the release
/// in the cache. When multiple directories have the same release ID, only one of them is the
/// release, and acting on the release by the path of an ignored one would affect a different
/// directory.
pub fn parse_release_argument(r: &str, c: Option<&Config>) -> Result<String> {
    if valid_uuid(r) {
        debug!("Treating release argument {r} as UUID");
        return Ok(r.to_owned());
    }
    // We treat cases (2) and (3) the same way: look for a .rose.{uuid}.toml file. Parse the release
    // ID from that file.
    let p = resolve(Path::new(r));
    let names = match fs::read_dir(&p) {
        Ok(entries) => {
            let mut names = vec![];
            for entry in entries {
                names.push(entry?.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            names
        }
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => vec![],
        Err(e) => return Err(e.into()),
    };
    if let Some(release_id) = names.iter().find_map(|name| datafile_release_id(name)) {
        debug!("Parsed release ID {release_id} from release argument {r}");
        // Paths in the virtual filesystem are views of the release, not its directory.
        if let Some(c) = c
            && !abspath(r).starts_with(&c.vfs.mount_dir)
            && let Some(release) = get_release(c, release_id)?
            && resolve(&release.source_path) != p
        {
            return Err(CliError::expected(
                "music.cli.DuplicateReleaseArgError",
                format!(
                    "{r} is a duplicate of the release at {}: both have the release ID {release_id}, and Music \
                     ignores this one. Pass the other path, or remove one of the two directories.",
                    release.source_path.display()
                ),
            ));
        }
        return Ok(release_id.to_owned());
    }
    Err(CliError::expected(
        "music.cli.InvalidReleaseArgError",
        format!(
            "{r} is not a valid release argument.

Release arguments must be one of:

  1. The release UUID
  2. The path of the source directory of a release
  3. The path of the release in the virtual filesystem (from any view)

{r} is not recognized as any of the above.
"
        ),
    ))
}

/// Takes in a track argument and normalizes it to the track ID.
pub fn parse_track_argument(t: &str) -> Result<String> {
    if valid_uuid(t) {
        debug!("Treating track argument {t} as UUID");
        return Ok(t.to_owned());
    }
    // We treat cases (2) and (3) the same way: crack the track file open and parse the ID from the
    // tags.
    if Path::new(t).exists() {
        match AudioTags::from_file(Path::new(t)) {
            Ok(AudioTags { id: Some(id), .. }) => return Ok(id),
            Ok(_) | Err(AudioTagsError::UnsupportedFiletype(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(CliError::expected(
        "music.cli.InvalidTrackArgError",
        format!(
            "{t} is not a valid track argument.

Track arguments must be one of:

  1. The track UUID
  2. The path of the track in the source directory
  3. The path of the track in the virtual filesystem (from any view)

{t} is not recognized as any of the above.
"
        ),
    ))
}

/// Whether a resolved path is the directory of a view of the given entity in the virtual
/// filesystem.
fn is_view_of(c: &Config, path: &Path, entity: VirtualViewEntity) -> bool {
    if path.parent() != Some(resolve(&c.vfs.mount_dir).as_path()) {
        return false;
    }
    let Some(name) = path.file_name() else {
        return false;
    };
    // The virtual filesystem also accepts paths that are not in NFC.
    let name = name.to_string_lossy();
    let name = normalize_unicode(&name);
    c.vfs.views.iter().any(|v| v.entity == entity && v.name == name)
}

/// The name of a file without its last extension.
fn file_stem(path: &Path) -> Option<String> {
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

fn file_name(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_string_lossy().into_owned())
}

/// Takes in a collage argument and normalizes it to the collage name.
pub fn parse_collage_argument(c: &Config, collage: &str) -> String {
    let path = resolve(Path::new(collage));
    let parent = path.parent().unwrap_or(Path::new("/"));
    // Handle the case where the argument is a path to a directory in the virtual filesystem. Other
    // directories are not accepted, so that a path to something else is never mistaken for a
    // collage that happens to have the same name.
    if path.is_dir()
        && is_view_of(c, parent, VirtualViewEntity::Collage)
        && let Some(name) = file_name(&path)
    {
        return name;
    }
    // Then handle the case where the argument is a path to the TOML file.
    if path.is_file()
        && parent.file_name().is_some_and(|name| name == "!collages")
        && let Some(stem) = file_stem(&path)
    {
        return stem;
    }
    // Then handle the case where the argument is a collage name (aka everything else).
    collage.to_owned()
}

/// Takes in a playlist argument and normalizes it to the playlist name.
pub fn parse_playlist_argument(c: &Config, playlist: &str) -> String {
    let path = resolve(Path::new(playlist));
    let parent = path.parent().unwrap_or(Path::new("/"));
    // Handle the case where the argument is a path to a directory in the virtual filesystem. Other
    // directories are not accepted, so that a path to something else is never mistaken for a
    // playlist that happens to have the same name.
    if path.is_dir()
        && is_view_of(c, parent, VirtualViewEntity::Playlist)
        && let Some(name) = file_name(&path)
    {
        return name;
    }
    // Then handle the case where the argument is a path to the TOML file.
    if path.is_file()
        && parent.file_name().is_some_and(|name| name == "!playlists")
        && let Some(stem) = file_stem(&path)
    {
        return stem;
    }
    // Then handle the case where the argument is a playlist name (aka everything else).
    playlist.to_owned()
}

/// Whether the text is a UUID, in any of the forms that Python's `uuid.UUID` accepts: with or
/// without hyphens, braces, and a `urn:uuid:` prefix.
pub fn valid_uuid(x: &str) -> bool {
    let hex = x.replace("urn:", "").replace("uuid:", "");
    let hex = hex.trim_matches(['{', '}']).replace('-', "");
    hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The shells that `config generate-completion` supports.
impl ValueEnum for Shell {
    fn value_variants<'a>() -> &'a [Self] {
        &[Shell::Bash, Shell::Zsh, Shell::Fish]
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(clap::builder::PossibleValue::new(self.name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_uuid() {
        for valid in [
            "018b268e-ff1e-7a0c-9ac8-7bbb282761f2",
            "018B268E-FF1E-7A0C-9AC8-7BBB282761F2",
            "018b268eff1e7a0c9ac87bbb282761f2",
            "{018b268e-ff1e-7a0c-9ac8-7bbb282761f2}",
            "urn:uuid:018b268e-ff1e-7a0c-9ac8-7bbb282761f2",
            "018b268eff1e-7a0c9ac8-7bbb282761f2",
        ] {
            assert!(valid_uuid(valid), "{valid}");
        }
        for invalid in [
            "",
            "lalala",
            "018b268e-ff1e-7a0c-9ac8-7bbb282761f",
            "018b268e-ff1e-7a0c-9ac8-7bbb282761f2a",
            "018b268e-ff1e-7a0c-9ac8-7bbb282761fg",
            "r1",
            "Test Release 1",
        ] {
            assert!(!valid_uuid(invalid), "{invalid}");
        }
    }

    #[test]
    fn test_datafile_release_id() {
        assert_eq!(datafile_release_id(".rose.abc.toml"), Some("abc"));
        assert_eq!(
            datafile_release_id(".rose.018b268e-ff1e-7a0c-9ac8-7bbb282761f2.toml"),
            Some("018b268e-ff1e-7a0c-9ac8-7bbb282761f2")
        );
        for invalid in [
            ".rose..toml",
            ".rose.abc.txt",
            "rose.abc.toml",
            ".rose.toml",
            "01.m4a",
            "",
        ] {
            assert_eq!(datafile_release_id(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn test_abspath_does_not_resolve() {
        assert_eq!(abspath("/a/b/../c/./d"), Path::new("/a/c/d"));
        assert_eq!(abspath("/../a"), Path::new("/a"));
        assert_eq!(abspath("x/.."), std::env::current_dir().unwrap());
    }

    #[test]
    fn test_flag_pair() {
        assert_eq!(flag_pair(false, false), None);
        assert_eq!(flag_pair(true, false), Some(true));
        assert_eq!(flag_pair(false, true), Some(false));
    }

    #[test]
    fn test_display_tag_value() {
        assert_eq!(display_tag_value(&TagValue::None), "");
        assert_eq!(display_tag_value(&TagValue::Str("x y".into())), "x y");
        assert_eq!(display_tag_value(&TagValue::Int(0)), "0");
        assert_eq!(display_tag_value(&TagValue::Bool(true)), "True");
        assert_eq!(display_tag_value(&TagValue::List(vec![])), "[]");
        assert_eq!(
            display_tag_value(&TagValue::List(vec!["K-Pop".into(), "It's".into()])),
            r#"['K-Pop', "It's"]"#
        );
    }

    #[test]
    fn test_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    fn parse(args: &[&str]) -> std::result::Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("music").chain(args.iter().copied()))
    }

    #[test]
    fn test_parse_flag_pairs_last_one_wins() {
        let flags = |args: &[&str]| match parse(args).unwrap().command {
            Command::Reflush {
                rename,
                no_rename,
                extract_covers,
                no_extract_covers,
                ..
            } => (
                flag_pair(rename, no_rename),
                flag_pair(extract_covers, no_extract_covers),
            ),
            command => panic!("{command:?}"),
        };
        assert_eq!(flags(&["reflush"]), (None, None));
        assert_eq!(
            flags(&["reflush", "--rename", "--no-extract-covers"]),
            (Some(true), Some(false))
        );
        assert_eq!(flags(&["reflush", "--rename", "--no-rename"]), (Some(false), None));
        assert_eq!(flags(&["reflush", "--no-rename", "--rename", "x"]), (Some(true), None));
    }

    #[test]
    fn test_parse_options_between_positionals() {
        match parse(&[
            "rules", "run", "-d", "m", "a1", "--ignore", "i1", "a2", "-i", "i2", "-y",
        ])
        .unwrap()
        .command
        {
            Command::Rules(RulesCommand::Run {
                matcher,
                actions,
                run,
                ignore,
            }) => {
                assert_eq!(matcher, "m");
                assert_eq!(actions, ["a1", "a2"]);
                assert_eq!(ignore, ["i1", "i2"]);
                assert!(run.dry_run && run.yes);
            }
            command => panic!("{command:?}"),
        }
    }

    #[test]
    fn test_parse_usage_errors() {
        for (args, kind) in [
            (&[][..], ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand),
            (&["lalala"][..], ErrorKind::InvalidSubcommand),
            (&["releases"][..], ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand),
            (&["releases", "print"][..], ErrorKind::MissingRequiredArgument),
            (&["releases", "print", "a", "b"][..], ErrorKind::UnknownArgument),
            (&["releases", "print", "--lalala"][..], ErrorKind::UnknownArgument),
            (&["releases", "set-rating", "a", "five"][..], ErrorKind::ValueValidation),
            (
                &["releases", "edit", "a", "--apply", "/nonexistent"][..],
                ErrorKind::ValueValidation,
            ),
            (
                &["config", "generate-completion", "powershell"][..],
                ErrorKind::InvalidValue,
            ),
            (&["version", "--verbose"][..], ErrorKind::UnknownArgument),
            (&["--help"][..], ErrorKind::DisplayHelp),
            (&["rules", "run", "--help"][..], ErrorKind::DisplayHelp),
        ] {
            assert_eq!(parse(args).unwrap_err().kind(), kind, "{args:?}");
        }
    }

    #[test]
    fn test_parse_apply_from() {
        assert_eq!(ApplyFrom::parse("-"), Ok(ApplyFrom::Stdin));
        let file = std::env::current_exe().unwrap();
        assert_eq!(ApplyFrom::parse(file.to_str().unwrap()), Ok(ApplyFrom::File(file)));
        assert!(ApplyFrom::parse("/nonexistent").is_err());
        assert!(ApplyFrom::parse("/").is_err());
    }
}
