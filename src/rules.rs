//! The rules module implements the Rules Engine, which provides performant substring tag querying
//! and bulk metadata updating.
//!
//! The first part of this file implements the Rule Engine pipeline, which:
//!
//! 1. Fetches a superset of possible tracks from the Read Cache.
//! 2. Filters out false positives via tags.
//! 3. Executes actions to update metadata.
//!
//! Release tags are matched and acted on once per release; track tags once per track.
//!
//! The second part of this file provides performant release/track querying entirely from the read
//! cache, which is used by other modules to provide release/track filtering capabilities.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use log::{debug, info};
use rayon::prelude::*;

use crate::audiotags::{AudioTags, AudioTagsError, MusicDate, MusicDateOrRange, MusicDateRange, WrittenTrack};
use crate::cache::{
    CacheError, Release, StoredDataFile, Track, connect, find_release_datafile, init_thread_pool, list_collages,
    list_playlists, list_release_ids_in_collages, list_releases_of_tracks, list_track_ids_in_playlists, list_tracks,
    update_cache_for_releases, update_releases_of_written_tracks, write_lock,
};
use crate::common::{Artist, ArtistMapping, parse_int, strip, toml_dumps, uniq};
use crate::config::Config;
use crate::rule_parser::{
    Action, ActionBehavior, ArtistRole, Matcher, MatcherExpression, Pattern, Rule, SedAction, Tag, shell_quote,
};

/// An error raised by a previewer or a confirmer, which the engine passes through to its caller.
pub type CallbackError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug)]
pub enum RulesError {
    TrackTagNotAllowed(String),
    MissingConfirmer(String),
    InvalidReplacementValue(String),
    Cache(CacheError),
    /// The library is not in the state that the engine expects it to be in.
    Music(String),
    Callback(CallbackError),
}

impl fmt::Display for RulesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrackTagNotAllowed(m)
            | Self::MissingConfirmer(m)
            | Self::InvalidReplacementValue(m)
            | Self::Music(m) => f.write_str(m),
            Self::Cache(e) => e.fmt(f),
            Self::Callback(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for RulesError {}

impl From<CacheError> for RulesError {
    fn from(e: CacheError) -> Self {
        Self::Cache(e)
    }
}

impl From<AudioTagsError> for RulesError {
    fn from(e: AudioTagsError) -> Self {
        Self::Cache(e.into())
    }
}

impl From<std::io::Error> for RulesError {
    fn from(e: std::io::Error) -> Self {
        Self::Cache(e.into())
    }
}

impl From<rusqlite::Error> for RulesError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Cache(e.into())
    }
}

type Result<T> = std::result::Result<T, RulesError>;

/// Presents the computed change plan to the user (e.g. a colored diff). Called before confirmation.
pub type ChangesPreviewer<'a> =
    dyn FnMut(&Config, &MetadataMutationPlan) -> std::result::Result<(), CallbackError> + 'a;
/// Asks the user to confirm writing a number of changes; returns whether to proceed.
pub type ChangesConfirmer<'a> = dyn FnMut(usize) -> std::result::Result<bool, CallbackError> + 'a;

/// How to run the actions of a rule: steps 4 and 5 of `execute_metadata_rule`.
#[derive(Default)]
pub struct ExecuteOptions<'a> {
    pub dry_run: bool,
    pub confirm_yes: bool,
    pub preview: Option<&'a mut ChangesPreviewer<'a>>,
    pub confirm: Option<&'a mut ChangesConfirmer<'a>>,
}

pub fn execute_stored_metadata_rules(c: &Config, options: &mut ExecuteOptions<'_>) -> Result<()> {
    for rule in &c.stored_metadata_rules {
        info!("Executing stored metadata rule {rule}");
        execute_metadata_rule(c, rule, options)?;
    }
    Ok(())
}

/// This function executes a metadata update rule. It runs in five parts:
///
/// 1. Run a search query on our Full Text Search index. This is far more performant than the SQL
///    LIKE operation; however, it is also less precise. It produces false positives, but should not
///    produce false negatives. So we then run:
/// 2. Read the files returned from the search query and remove all false positives.
/// 3. We then run the actions on each valid matched file and store all the intended changes
///    in-memory. No changes are written to disk.
/// 4. We then prompt the user to confirm the changes, assuming confirm_yes is true. Presentation
///    and confirmation are delegated to the frontend via the `preview` and `confirm` callbacks.
/// 5. We then flush the intended changes to disk.
///
/// Tags are either release tags or track tags. Release tags are matched and acted on once per
/// release, and a change to a release tag is written to every track of the release. Track tags are
/// matched and acted on once per track. See `RuleRelease`.
pub fn execute_metadata_rule(c: &Config, rule: &Rule, options: &mut ExecuteOptions<'_>) -> Result<()> {
    let mut fast_search_results = fast_search_for_matching_tracks(c, &rule.matcher, None)?;
    if fast_search_results.is_empty() {
        info!("No matching tracks found");
        return Ok(());
    }
    // If there are more than 400 tracks matched, first filter the matched tracks using the cache,
    // has a sublinear time complexity (but higher baseline). Only then run the tag filter, which has
    // linear time complexity. We also emulate the actions on the cached values and drop the tracks
    // that the actions would not change, so that a broad matcher with a specific action does not
    // read every matched file from disk. This assumes that the cache is up to date; the tracks that
    // remain are still verified against their on-disk tags before anything is written.
    if fast_search_results.len() > READ_CACHE_FILTER_THRESHOLD {
        let ids: Vec<String> = fast_search_results.iter().map(|t| t.id.clone()).collect();
        let mut tracks = list_tracks(c, Some(&ids))?;
        // The cached values are normalized, so a cached match may not be a match on the tags. That
        // is a false positive for the tag filter to drop, but a negated matcher turns it into a
        // track that is wrongly dropped here. So leave negated matchers to the tag filter.
        if rule.matcher.list_matchers(false).len() == rule.matcher.list_matchers(true).len() {
            tracks = filter_track_false_positives_using_read_cache(c, &rule.matcher, tracks)?;
        }
        let tracks = filter_track_noops_using_read_cache(&rule.actions, tracks);
        let track_ids: HashSet<&str> = tracks.iter().map(|x| x.id.as_str()).collect();
        fast_search_results.retain(|t| track_ids.contains(t.id.as_str()));
    }
    if fast_search_results.is_empty() {
        info!("No matching tracks found");
        return Ok(());
    }

    let matcher_audiotags =
        filter_track_false_positives_using_tags(c, &rule.matcher, &fast_search_results, &rule.ignore)?;
    if matcher_audiotags.is_empty() {
        info!("No matching tracks found");
        return Ok(());
    }

    execute_metadata_actions(c, &rule.actions, matcher_audiotags, options)
}

/// The number of matched tracks above which the read cache is used to filter out false positives and
/// no-ops before reading tags from disk.
pub const READ_CACHE_FILTER_THRESHOLD: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastSearchResult {
    pub id: String,
    pub path: PathBuf,
}

/// The members of the collages and playlists that a matcher matches. Empty if the matcher does not
/// have the `collage` or `playlist` tag. Unlike the other tags, these are not stored on the release
/// or track, so they are always looked up in the read cache.
#[derive(Debug, Default)]
struct CollectionMembers {
    release_ids: HashSet<String>,
    track_ids: HashSet<String>,
}

/// Find the names of the collages and of the playlists that a matcher matches.
fn find_matching_collections(c: &Config, matcher: &Matcher) -> Result<(Vec<String>, Vec<String>)> {
    let matching = |names: Vec<String>| -> Vec<String> {
        names
            .into_iter()
            .filter(|x| matches_pattern(&matcher.pattern, x))
            .collect()
    };
    let collages = if matcher.tags.contains(&Tag::Collage) {
        matching(list_collages(c)?)
    } else {
        vec![]
    };
    let playlists = if matcher.tags.contains(&Tag::Playlist) {
        matching(list_playlists(c)?)
    } else {
        vec![]
    };
    Ok((collages, playlists))
}

fn find_collection_members(
    c: &Config,
    matcher: &Matcher,
    // Leave as None to find all members.
    release_ids: Option<&[String]>,
    track_ids: Option<&[String]>,
) -> Result<CollectionMembers> {
    let (collages, playlists) = find_matching_collections(c, matcher)?;
    Ok(CollectionMembers {
        release_ids: if collages.is_empty() {
            HashSet::new()
        } else {
            list_release_ids_in_collages(c, &collages, release_ids)?
        },
        track_ids: if playlists.is_empty() {
            HashSet::new()
        } else {
            list_track_ids_in_playlists(c, &playlists, track_ids)?
        },
    })
}

/// The key of a matcher in a map. Two equal matchers of an expression are separate keys.
fn matcher_key(m: &Matcher) -> usize {
    std::ptr::from_ref(m) as usize
}

/// Find the collection members of every matcher in the expressions.
fn find_collection_members_of_matchers(
    c: &Config,
    expressions: &[&MatcherExpression],
    // Leave as None to find all members.
    release_ids: Option<&[String]>,
    track_ids: Option<&[String]>,
) -> Result<HashMap<usize, CollectionMembers>> {
    let mut rval = HashMap::new();
    for e in expressions {
        for m in e.list_matchers(true) {
            rval.insert(matcher_key(m), find_collection_members(c, m, release_ids, track_ids)?);
        }
    }
    Ok(rval)
}

/// Build the SQL condition, and its arguments, that selects a superset of the matching tracks from
/// the tracks table `t`. Set `few_tracks` if the query is already restricted to specific tracks.
///
/// The condition of a single matcher has false positives, so its negation would have false
/// negatives. Negations are therefore pushed down to the single matchers (`not (a and b)` is
/// `not a or not b`), and a negated single matcher selects every track.
fn build_fast_search_condition(
    c: &Config,
    matcher: &MatcherExpression,
    few_tracks: bool,
    negated: bool,
) -> Result<(String, Vec<String>)> {
    let (operands, is_and) = match matcher {
        MatcherExpression::Not(operand) => return build_fast_search_condition(c, operand, few_tracks, !negated),
        MatcherExpression::Matcher(m) => {
            return if negated {
                Ok(("true".to_string(), vec![]))
            } else {
                build_matcher_fast_search_condition(c, m, few_tracks)
            };
        }
        MatcherExpression::And(operands) => (operands, true),
        MatcherExpression::Or(operands) => (operands, false),
    };
    let mut sqls = vec![];
    let mut args = vec![];
    for x in operands {
        let (sql, a) = build_fast_search_condition(c, x, few_tracks, negated)?;
        sqls.push(sql);
        args.extend(a);
    }
    let operator = if is_and != negated { " AND " } else { " OR " };
    Ok((format!("({})", sqls.join(operator)), args))
}

/// The column of the full text search index that holds a tag. The index does not track the role of
/// an artist: the false positives should be minimal enough that performance should be roughly the
/// same if we filter them out in the tag checking step.
fn fts_column(tag: Tag) -> &'static str {
    match tag {
        Tag::TrackArtist(_) => "trackartist",
        Tag::ReleaseArtist(_) => "releaseartist",
        _ => tag.as_str(),
    }
}

fn build_matcher_fast_search_condition(
    c: &Config,
    matcher: &Matcher,
    few_tracks: bool,
) -> Result<(String, Vec<String>)> {
    let mut conditions: Vec<String> = vec![];
    let mut args: Vec<String> = vec![];

    // Note that we directly use string interpolation here instead of prepared queries, because we are
    // constructing a complex match string and everything is escaped and spaced-out with a random
    // paragraph character, so there's no risk of SQL being interpreted.
    let columns = uniq(
        matcher
            .tags
            .iter()
            .filter(|t| !t.is_collection_tag())
            .map(|t| fts_column(*t)),
    );
    if !columns.is_empty() && !matcher.pattern.needle.is_empty() {
        let matchsql = convert_matcher_to_fts_query(&matcher.pattern);
        debug!("Converted match matcher={matcher:?} to matchsql={matchsql}");
        let ftsquery = format!("{{{}}} : {matchsql}", columns.join(" "));
        conditions.push(format!(
            "t.rowid IN (SELECT rowid FROM rules_engine_fts WHERE rules_engine_fts MATCH '{ftsquery}')"
        ));
    } else if !columns.is_empty() {
        // An empty needle (e.g. `^$`, which matches unset tags) has no tokens to search for, so the
        // FTS index cannot narrow it down. Fetch every track and let the false positive filters do
        // the work.
        conditions.push("true".to_string());
    }

    // Collages and playlists are not in the FTS index, because they change independently of their
    // releases and tracks.
    //
    // When searching all tracks, start from the members, so that a small collection does not scan the
    // whole library. When searching a few tracks, check each one against the collection, so that a
    // large collection is not read in full for each lookup.
    let (collages, playlists) = find_matching_collections(c, matcher)?;
    for (names, table, name_column, id_column, track_column) in [
        (
            collages,
            "collages_releases",
            "collage_name",
            "release_id",
            "t.release_id",
        ),
        (playlists, "playlists_tracks", "playlist_name", "track_id", "t.id"),
    ] {
        if names.is_empty() {
            continue;
        }
        let placeholders = vec!["?"; names.len()].join(",");
        let correlate = if few_tracks {
            format!("AND m.{id_column} = {track_column}")
        } else {
            String::new()
        };
        conditions.push(format!(
            "
                {track_column} IN (
                    SELECT m.{id_column} FROM {table} m
                    WHERE m.{name_column} IN ({placeholders}) AND m.missing = false
                    {correlate}
                )
            "
        ));
        args.extend(names);
    }

    let condition = if conditions.is_empty() {
        "false".to_string()
    } else {
        conditions.join(" OR ")
    };
    Ok((format!("({condition})"), args))
}

/// Resolve a path like Python's `Path.resolve`: a path that does not exist is returned as it is.
fn resolve(path: &str) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

fn run_fast_search(c: &Config, query: &str, args: &[String]) -> Result<Vec<FastSearchResult>> {
    debug!("Constructed matching query {query}");
    let conn = connect(c)?;
    let mut stmt = conn.prepare(query)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
    let mut results = vec![];
    while let Some(row) = rows.next()? {
        results.push(FastSearchResult {
            id: row.get(0)?,
            path: resolve(&row.get::<_, String>(1)?),
        });
    }
    Ok(results)
}

/// Run a search for tracks with the matcher on the Full Text Search index. This is _fast_, but will
/// produce false positives. The caller must filter out the false positives after pulling the
/// results. Leave `track_ids` as None to search all tracks.
pub fn fast_search_for_matching_tracks(
    c: &Config,
    matcher: &MatcherExpression,
    track_ids: Option<&[String]>,
) -> Result<Vec<FastSearchResult>> {
    let (condition, mut args) = build_fast_search_condition(c, matcher, track_ids.is_some(), false)?;
    let mut query = format!("SELECT t.id, t.source_path FROM tracks t WHERE {condition}");
    if let Some(track_ids) = track_ids {
        query += &format!(" AND t.id IN ({})", vec!["?"; track_ids.len()].join(","));
        args.extend(track_ids.iter().cloned());
    }
    query += " ORDER BY t.source_path";
    // Note that we don't pull the tag values here. This query is only used to identify the matching
    // tracks. Afterwards, we will read each track's tags from disk and apply the action on those
    // tag values.
    let results = run_fast_search(c, &query, &args)?;
    debug!("Matched {} tracks from the read cache", results.len());
    Ok(results)
}

fn convert_matcher_to_fts_query(pattern: &Pattern) -> String {
    // Convert the matcher to a SQL expression for SQLite FTS. We won't be doing the precise
    // prefix/suffix matching here: for performance, we abuse SQLite FTS by making every character
    // its own token, which grants us the ability to search for arbitrary substrings. However, FTS
    // cannot guarantee ordering, which means that a search for `BLACKPINK` will also match
    // `PINKBLACK`. So we first pull all matching results, and then we use the precise matcher to
    // ignore the false positives and only modify the tags we care about.
    //
    // Construct the SQL string for the matcher. Escape quotes in the match string.
    let chars: Vec<String> = pattern.needle.chars().map(String::from).collect();
    let matchsql = chars.join("¬").replace('\'', "''").replace('"', "\"\"");
    // NEAR restricts the query such that the # of tokens in between the first and last tokens of the
    // matched substring must be less than or equal to a given number. For us, that number is the
    // length of the needle - 2, as we subtract the first and last characters.
    format!("NEAR(\"{matchsql}\", {})", chars.len().saturating_sub(2))
}

/// The value of a tag. The value of a multi-value tag is a list of strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagValue {
    None,
    Str(String),
    Int(i64),
    Bool(bool),
    Date(MusicDate),
    DateRange(MusicDateRange),
    List(Vec<String>),
}

impl TagValue {
    fn from_str(x: Option<String>) -> TagValue {
        x.map_or(TagValue::None, TagValue::Str)
    }

    fn from_int(x: Option<i64>) -> TagValue {
        x.map_or(TagValue::None, TagValue::Int)
    }

    fn from_date(x: Option<MusicDate>) -> TagValue {
        x.map_or(TagValue::None, TagValue::Date)
    }

    fn from_date_or_range(x: Option<MusicDateOrRange>) -> TagValue {
        match x {
            None => TagValue::None,
            Some(MusicDateOrRange::Date(d)) => TagValue::Date(d),
            Some(MusicDateOrRange::Range(r)) => TagValue::DateRange(r),
        }
    }

    fn into_str(self) -> Option<String> {
        match self {
            TagValue::None => None,
            other => Some(other.to_str()),
        }
    }

    /// The value as the rules engine matches on it and as the actions transform it. An unset value
    /// and a zero are the empty string. A list has no string value of its own.
    pub fn to_str(&self) -> String {
        match self {
            TagValue::None | TagValue::List(_) | TagValue::Int(0) => String::new(),
            TagValue::Str(x) => x.clone(),
            TagValue::Int(x) => x.to_string(),
            TagValue::Bool(x) => x.to_string(),
            TagValue::Date(x) => x.to_string(),
            TagValue::DateRange(x) => x.to_string(),
        }
    }
}

/// A change to a tag: the tag, its old value, and its new value.
pub type Change = (Tag, TagValue, TagValue);

/// Whether the tag is stored in the release's datafile instead of in the audio files.
fn is_datafile_tag(tag: Tag) -> bool {
    matches!(tag, Tag::New | Tag::Favorite | Tag::Rating)
}

fn is_date_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::ReleaseDate | Tag::OriginalDate | Tag::CompositionDate | Tag::RecordingDate
    )
}

fn parse_date_tag(tag: Tag, value: Option<&str>) -> TagValue {
    let Some(value) = value else {
        return TagValue::None;
    };
    let parsed = MusicDateRange::parse(value);
    // Only the composition and recording dates can be ranges: works are composed and recorded over
    // several days or years, while a release has a single date.
    if matches!(tag, Tag::CompositionDate | Tag::RecordingDate) {
        return TagValue::from_date_or_range(parsed);
    }
    // A date parses leniently and ignores what trails it, which would take the start of a range.
    if matches!(parsed, Some(MusicDateOrRange::Range(_))) {
        return TagValue::None;
    }
    TagValue::from_date(MusicDate::parse(value))
}

fn artists_of_role(mapping: &ArtistMapping, role: ArtistRole) -> &Vec<Artist> {
    match role {
        ArtistRole::Main => &mapping.main,
        ArtistRole::Guest => &mapping.guest,
        ArtistRole::Remixer => &mapping.remixer,
        ArtistRole::Producer => &mapping.producer,
        ArtistRole::Composer => &mapping.composer,
        ArtistRole::Conductor => &mapping.conductor,
        ArtistRole::Djmixer => &mapping.djmixer,
    }
}

fn artists_of_role_mut(mapping: &mut ArtistMapping, role: ArtistRole) -> &mut Vec<Artist> {
    match role {
        ArtistRole::Main => &mut mapping.main,
        ArtistRole::Guest => &mut mapping.guest,
        ArtistRole::Remixer => &mut mapping.remixer,
        ArtistRole::Producer => &mut mapping.producer,
        ArtistRole::Composer => &mut mapping.composer,
        ArtistRole::Conductor => &mut mapping.conductor,
        ArtistRole::Djmixer => &mut mapping.djmixer,
    }
}

fn artist_names(artists: &[Artist], aliases: bool) -> TagValue {
    TagValue::List(
        artists
            .iter()
            .filter(|a| aliases || !a.alias)
            .map(|a| a.name.clone())
            .collect(),
    )
}

/// The value of a tag that is stored in the audio tags.
pub fn get_audiotags_value(tags: &AudioTags, tag: Tag) -> TagValue {
    match tag {
        // NOTE: Nothing should be an alias here because we get data from tags.
        Tag::TrackArtist(role) => artist_names(artists_of_role(&tags.trackartists, role), true),
        Tag::ReleaseArtist(role) => artist_names(artists_of_role(&tags.releaseartists, role), true),
        Tag::TrackTitle => TagValue::from_str(tags.tracktitle.clone()),
        Tag::TrackNumber => TagValue::from_str(tags.tracknumber.clone()),
        Tag::TrackTotal => TagValue::from_int(tags.tracktotal),
        Tag::DiscNumber => TagValue::from_str(tags.discnumber.clone()),
        Tag::DiscTotal => TagValue::from_int(tags.disctotal),
        Tag::ReleaseTitle => TagValue::from_str(tags.releasetitle.clone()),
        Tag::ReleaseType => TagValue::Str(tags.releasetype.clone()),
        Tag::ReleaseDate => TagValue::from_date(tags.releasedate),
        Tag::OriginalDate => TagValue::from_date(tags.originaldate),
        Tag::CompositionDate => TagValue::from_date_or_range(tags.compositiondate),
        Tag::RecordingDate => TagValue::from_date_or_range(tags.recordingdate),
        Tag::CatalogNumber => TagValue::from_str(tags.catalognumber.clone()),
        Tag::Media => TagValue::from_str(tags.media.clone()),
        Tag::Edition => TagValue::from_str(tags.edition.clone()),
        Tag::Genre => TagValue::List(tags.genre.clone()),
        Tag::SecondaryGenre => TagValue::List(tags.secondarygenre.clone()),
        Tag::Descriptor => TagValue::List(tags.descriptor.clone()),
        Tag::Label => TagValue::List(tags.label.clone()),
        // These are not stored in the audio tags.
        Tag::New | Tag::Favorite | Tag::Rating | Tag::Collage | Tag::Playlist => TagValue::None,
    }
}

fn set_audiotags_value(tags: &mut AudioTags, tag: Tag, value: TagValue) {
    let list = |value: TagValue| match value {
        TagValue::List(xs) => xs,
        _ => vec![],
    };
    let date = |value: TagValue| match value {
        TagValue::Date(d) => Some(d),
        _ => None,
    };
    let date_or_range = |value: TagValue| match value {
        TagValue::Date(d) => Some(d.into()),
        TagValue::DateRange(r) => Some(r.into()),
        _ => None,
    };
    match tag {
        Tag::TrackArtist(role) => {
            *artists_of_role_mut(&mut tags.trackartists, role) = list(value).into_iter().map(Artist::new).collect();
        }
        Tag::ReleaseArtist(role) => {
            *artists_of_role_mut(&mut tags.releaseartists, role) = list(value).into_iter().map(Artist::new).collect();
        }
        Tag::TrackTitle => tags.tracktitle = value.into_str(),
        Tag::TrackNumber => tags.tracknumber = value.into_str(),
        Tag::DiscNumber => tags.discnumber = value.into_str(),
        Tag::ReleaseTitle => tags.releasetitle = value.into_str(),
        Tag::ReleaseType => tags.releasetype = value.to_str(),
        Tag::ReleaseDate => tags.releasedate = date(value),
        Tag::OriginalDate => tags.originaldate = date(value),
        Tag::CompositionDate => tags.compositiondate = date_or_range(value),
        Tag::RecordingDate => tags.recordingdate = date_or_range(value),
        Tag::CatalogNumber => tags.catalognumber = value.into_str(),
        Tag::Media => tags.media = value.into_str(),
        Tag::Edition => tags.edition = value.into_str(),
        Tag::Genre => tags.genre = list(value),
        Tag::SecondaryGenre => tags.secondarygenre = list(value),
        Tag::Descriptor => tags.descriptor = list(value),
        Tag::Label => tags.label = list(value),
        // These cannot be modified, or are not stored in the audio tags.
        Tag::TrackTotal | Tag::DiscTotal | Tag::New | Tag::Favorite | Tag::Rating | Tag::Collage | Tag::Playlist => {}
    }
}

/// A release, as the rules engine operates on it.
///
/// The rules engine matches and acts on tracks, but the release tags belong to the release rather
/// than to any one track. They are stored in the release's datafile or redundantly in every audio
/// file of the release. This struct makes them a single unit: a release tag is read once per
/// release (from the release's first track by path, which is the track that the read cache treats
/// as the source of truth) and written to every track of the release.
///
/// The audio files and datafile are only read on first access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRelease {
    pub id: String,
    pub source_path: PathBuf,
    /// The tracks of the release, as a map of track ID to path, ordered by path.
    pub track_paths: IndexMap<String, PathBuf>,
    /// The number of discs is computed by the read cache from the tracks of the release. The
    /// `disctotal` embedded in the audio files is not a source of truth.
    pub disctotal: i64,
    tags: Option<AudioTags>,
    datafile: Option<(PathBuf, StoredDataFile)>,
}

impl RuleRelease {
    /// The audio tags that hold the release tags. Only the release tags on it are meaningful.
    fn tags(&mut self) -> Result<&mut AudioTags> {
        if self.tags.is_none() {
            let first =
                self.track_paths.values().next().ok_or_else(|| {
                    RulesError::Music(format!("Release {} has no tracks", self.source_path.display()))
                })?;
            self.tags = Some(AudioTags::from_file(first)?);
        }
        Ok(self.tags.as_mut().expect("the tags were just read"))
    }

    fn datafile(&mut self) -> Result<&mut StoredDataFile> {
        if self.datafile.is_none() {
            let Some(f) = find_release_datafile(&self.source_path)? else {
                return Err(RulesError::Music(format!(
                    "Release data file not found in {}. How is it in the library?",
                    self.source_path.display()
                )));
            };
            let table: toml::Table = fs::read_to_string(&f)?
                .parse()
                .map_err(|e| CacheError::Decode(format!("Failed to read datafile {}: {e}", f.display())))?;
            self.datafile = Some((f, StoredDataFile::parse(&table)?));
        }
        Ok(&mut self.datafile.as_mut().expect("the datafile was just read").1)
    }

    fn write_datafile(&self) -> Result<()> {
        if let Some((path, datafile)) = &self.datafile {
            fs::write(path, toml_dumps(&datafile.serialize()))?;
        }
        Ok(())
    }

    fn get(&mut self, tag: Tag) -> Result<TagValue> {
        Ok(match tag {
            Tag::New => TagValue::Bool(self.datafile()?.new),
            Tag::Favorite => TagValue::Bool(self.datafile()?.favorite),
            Tag::Rating => TagValue::from_int(self.datafile()?.rating),
            Tag::DiscTotal => TagValue::Int(self.disctotal),
            _ => get_audiotags_value(self.tags()?, tag),
        })
    }

    fn set(&mut self, tag: Tag, value: TagValue) -> Result<()> {
        match (tag, value) {
            (Tag::New, TagValue::Bool(x)) => self.datafile()?.new = x,
            (Tag::Favorite, TagValue::Bool(x)) => self.datafile()?.favorite = x,
            (Tag::Rating, TagValue::Int(x)) => self.datafile()?.rating = Some(x),
            (Tag::Rating, _) => self.datafile()?.rating = None,
            (Tag::New | Tag::Favorite, _) => {}
            (tag, value) => set_audiotags_value(self.tags()?, tag, value),
        }
        Ok(())
    }
}

/// Fetch the releases of the given tracks from the read cache: the releases by their ID, and the
/// release ID of each track.
fn fetch_releases_of_tracks(
    c: &Config,
    track_ids: &[String],
) -> Result<(IndexMap<String, RuleRelease>, HashMap<String, String>)> {
    let mut releases = IndexMap::new();
    let mut release_of_track = HashMap::new();
    let requested: HashSet<&String> = track_ids.iter().collect();
    for r in list_releases_of_tracks(c, track_ids)? {
        for track_id in r.tracks.keys() {
            if requested.contains(track_id) {
                release_of_track.insert(track_id.clone(), r.release_id.clone());
            }
        }
        releases.insert(
            r.release_id.clone(),
            RuleRelease {
                id: r.release_id,
                source_path: r.source_path,
                track_paths: r.tracks,
                disctotal: r.disctotal,
                tags: None,
                datafile: None,
            },
        );
    }
    Ok((releases, release_of_track))
}

/// Read the tags of the tracks returned by the fast search and return the tracks that match the
/// matcher and do not match any of the ignore matchers.
///
/// Release tags are tested once per release: a release that matches on a release tag matches with
/// all of its tracks. Track tags are tested on each track.
pub fn filter_track_false_positives_using_tags(
    c: &Config,
    matcher: &MatcherExpression,
    fast_search_results: &[FastSearchResult],
    ignore: &[MatcherExpression],
) -> Result<Vec<AudioTags>> {
    let ids: Vec<String> = fast_search_results.iter().map(|x| x.id.clone()).collect();
    let (mut releases, release_of_track) = fetch_releases_of_tracks(c, &ids)?;
    let expressions: Vec<&MatcherExpression> = std::iter::once(matcher).chain(ignore).collect();
    let members = find_collection_members_of_matchers(c, &expressions, None, None)?;
    // Whether a release matches the release tags of a matcher, by release ID and matcher.
    let mut release_matches: HashMap<(String, usize), bool> = HashMap::new();

    let mut rval = vec![];
    for fsr in fast_search_results {
        let release = release_of_track
            .get(&fsr.id)
            .and_then(|id| releases.get_mut(id))
            .ok_or_else(|| RulesError::Music(format!("Track {} is not in the read cache", fsr.path.display())))?;
        // The track's tags are only read once a matcher needs them, which avoids reading the track
        // if the release tags have already decided the result.
        let mut tags: Option<AudioTags> = None;

        let mut test = |m: &Matcher| -> Result<bool> {
            let key = (release.id.clone(), matcher_key(m));
            let matched = match release_matches.get(&key) {
                Some(matched) => *matched,
                None => {
                    let matched = release_matches_matcher(m, release, &members[&matcher_key(m)])?;
                    release_matches.insert(key, matched);
                    matched
                }
            };
            if matched {
                return Ok(true);
            }
            if m.tags.iter().all(|t| t.is_release_tag()) {
                return Ok(false);
            }
            if tags.is_none() {
                tags = Some(AudioTags::from_file(&fsr.path)?);
            }
            Ok(track_matches_matcher(
                m,
                tags.as_ref().expect("the tags were just read"),
                &members[&matcher_key(m)],
            ))
        };

        if !matcher.evaluate(&mut test)? {
            continue;
        }
        let mut ignored = false;
        for i in ignore {
            if i.evaluate(&mut test)? {
                ignored = true;
                break;
            }
        }
        if ignored {
            continue;
        }
        rval.push(match tags {
            Some(tags) => tags,
            None => AudioTags::from_file(&fsr.path)?,
        });
    }
    debug!(
        "Filtered {} tracks down to {} tracks",
        fast_search_results.len(),
        rval.len()
    );
    Ok(rval)
}

/// Test the release tags of the matcher.
fn release_matches_matcher(matcher: &Matcher, release: &mut RuleRelease, members: &CollectionMembers) -> Result<bool> {
    if members.release_ids.contains(&release.id) {
        return Ok(true);
    }
    for t in &matcher.tags {
        if t.is_release_tag() && !t.is_collection_tag() && value_matches(&matcher.pattern, &release.get(*t)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Test the track tags of the matcher.
fn track_matches_matcher(matcher: &Matcher, tags: &AudioTags, members: &CollectionMembers) -> bool {
    tags.id.as_ref().is_some_and(|id| members.track_ids.contains(id))
        || matcher.tags.iter().any(|t| {
            !t.is_release_tag()
                && !t.is_collection_tag()
                && value_matches(&matcher.pattern, &get_audiotags_value(tags, *t))
        })
}

fn value_matches(pattern: &Pattern, value: &TagValue) -> bool {
    match value {
        TagValue::List(xs) => xs.iter().any(|x| matches_pattern(pattern, x)),
        value => matches_pattern(pattern, &value.to_str()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedReleaseChanges {
    pub release: RuleRelease,
    /// Changes to the release tags, including the ones in the datafile.
    pub release_changes: Vec<Change>,
    /// Changes to the track tags of each track.
    pub track_changes: Vec<(AudioTags, Vec<Change>)>,
    /// The tracks to flush to disk: the tracks whose track tags changed, and, if the release tags
    /// changed, every track of the release that does not already have the new release tags.
    pub tracks_to_write: Vec<AudioTags>,
    pub write_datafile: bool,
}

/// The set of computed-but-not-yet-written metadata changes produced by the rules engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataMutationPlan {
    pub releases: Vec<PlannedReleaseChanges>,
}

impl MetadataMutationPlan {
    pub fn num_tracks(&self) -> usize {
        self.releases.iter().map(|plan| plan.tracks_to_write.len()).sum()
    }

    pub fn num_changes(&self) -> usize {
        self.num_tracks() + self.releases.iter().filter(|plan| plan.write_datafile).count()
    }

    /// Produce a per-path list of (display path, changes) tuples suitable for presentation: the
    /// release changes under the release directory, followed by the track changes under each track.
    pub fn describe(&self, c: &Config) -> Vec<(String, Vec<Change>)> {
        let mut todisplay = vec![];
        for plan in &self.releases {
            if !plan.release_changes.is_empty() {
                todisplay.push((pathtext(c, &plan.release.source_path), plan.release_changes.clone()));
            }
            for (tags, tag_changes) in &plan.track_changes {
                todisplay.push((pathtext(c, &tags.path), tag_changes.clone()));
            }
        }
        todisplay
    }
}

fn pathtext(c: &Config, path: &Path) -> String {
    let text = path.to_string_lossy();
    let prefix = format!("{}/", c.music_source_dir.to_string_lossy());
    let text = text.strip_prefix(&prefix).unwrap_or(&text);
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= 120 {
        let head: String = chars[..59].iter().collect();
        let tail: String = chars[chars.len() - 59..].iter().collect();
        return format!("{head}..{tail}");
    }
    text.to_string()
}

/// This function executes steps 3-5 of the rule executor. See that function's docs. This is split
/// out to enable running actions on known releases/tracks.
///
/// The audiotags are the matched tracks. Actions on track tags apply to each of them. Actions on
/// release tags apply once to each release that has a matched track, and are written to every track
/// of that release, matched or not.
pub fn execute_metadata_actions(
    c: &Config,
    actions: &[Action],
    audiotags: Vec<AudioTags>,
    options: &mut ExecuteOptions<'_>,
) -> Result<()> {
    if options.confirm_yes && options.confirm.is_none() && !options.dry_run {
        return Err(RulesError::MissingConfirmer(
            "confirm_yes requires a confirm callback: refusing to write without confirmation".to_string(),
        ));
    }

    // === Step 3: Prepare updates on in-memory tags ===

    let not_cached = |tags: &AudioTags| {
        RulesError::Music(format!(
            "Cannot run actions on track {}: it is not in the read cache",
            tags.path.display()
        ))
    };
    let mut track_ids: Vec<String> = vec![];
    for tags in &audiotags {
        track_ids.push(tags.id.clone().ok_or_else(|| not_cached(tags))?);
    }
    let (mut releases, release_of_track) = fetch_releases_of_tracks(c, &track_ids)?;

    // Group the matched tracks by their release.
    let mut matched_tracks: IndexMap<String, HashMap<String, AudioTags>> = IndexMap::new();
    for (track_id, tags) in track_ids.into_iter().zip(audiotags) {
        let Some(release_id) = release_of_track.get(&track_id) else {
            return Err(not_cached(&tags));
        };
        matched_tracks
            .entry(release_id.clone())
            .or_default()
            .insert(track_id, tags);
    }
    matched_tracks.sort_by(|a, _, b, _| releases[a].source_path.cmp(&releases[b].source_path));

    let mut planned: Vec<PlannedReleaseChanges> = vec![];
    for (release_id, mut tracks) in matched_tracks {
        let release = releases
            .swap_remove(&release_id)
            .expect("every matched track has a release");
        // Order the matched tracks in the release's track order.
        let tracks: IndexMap<String, AudioTags> = release
            .track_paths
            .keys()
            .filter_map(|track_id| tracks.remove(track_id).map(|tags| (track_id.clone(), tags)))
            .collect();
        let plan = plan_release_changes(release, tracks, actions)?;
        if !plan.tracks_to_write.is_empty() || plan.write_datafile {
            planned.push(plan);
        } else {
            debug!(
                "Skipping matched release {}: no changes calculated off tags and datafile",
                plan.release.source_path.display()
            );
        }
    }

    if planned.is_empty() {
        info!("No matching tracks found");
        return Ok(());
    }
    let mut mutation_plan = MetadataMutationPlan { releases: planned };

    // === Step 4: Display changes and ask for user confirmation ===

    // Presentation is a frontend concern; delegate rendering to the caller.
    if let Some(preview) = options.preview.as_mut() {
        preview(c, &mutation_plan).map_err(RulesError::Callback)?;
    }

    // If we're dry-running, then abort here.
    if options.dry_run {
        info!(
            "This is a dry run, aborting. {} tracks would have been modified.",
            mutation_plan.num_tracks()
        );
        return Ok(());
    }

    // And then let's go for the confirmation.
    let num_changes = mutation_plan.num_changes();
    if options.confirm_yes
        && let Some(confirm) = options.confirm.as_mut()
        && !confirm(num_changes).map_err(RulesError::Callback)?
    {
        debug!("Aborting planned tag changes after user confirmation");
        return Ok(());
    }

    // === Step 5: Flush writes to disk ===

    let actions_text: Vec<String> = actions.iter().map(|a| shell_quote(&a.to_string())).collect();
    info!("Writing tag changes for actions {}", actions_text.join(" "));
    // The workload takes the write lock once: for the writes to all of the files, and for the
    // update of the cache that follows them.
    let _lock = write_lock(c)?;
    init_thread_pool(c);
    // Each track is its own file, so we write them in parallel.
    // Each track is its own file, so we write them in parallel. The datafile of a release is
    // written after its tracks.
    let results: Vec<Result<Vec<WrittenTrack>>> = mutation_plan
        .releases
        .par_iter_mut()
        .map(|release_plan| {
            let written = release_plan
                .tracks_to_write
                .par_iter_mut()
                .map(|tags| Ok(tags.flush(c.write_parent_genres, true)?))
                .collect::<Result<Vec<_>>>()?;
            if release_plan.write_datafile {
                release_plan.release.write_datafile()?;
            }
            Ok(written)
        })
        .collect();
    // The writes are logged in the order of the plan, and not in the order that they ran in.
    for (release_plan, result) in mutation_plan.releases.iter().zip(&results) {
        if result.is_err() {
            continue;
        }
        for tags in &release_plan.tracks_to_write {
            info!("Wrote tag changes to {}", pathtext(c, &tags.path));
        }
        if release_plan.write_datafile {
            info!(
                "Wrote datafile changes to {}",
                pathtext(c, &release_plan.release.source_path)
            );
        }
    }
    let dirs: Vec<PathBuf> = mutation_plan
        .releases
        .iter()
        .map(|p| p.release.source_path.clone())
        .collect();
    let mut written = vec![];
    for result in results {
        match result {
            Ok(tracks) => written.extend(tracks),
            Err(e) => {
                // The other writes went through, so the cache reads the releases from their files.
                update_cache_for_releases(c, Some(&dirs), false, false)?;
                return Err(e);
            }
        }
    }

    info!("Applied tag changes to {num_changes} tracks!");

    // == Step 6: Trigger cache update ===

    // The cache takes the tags that we wrote, instead of reading the files again.
    update_releases_of_written_tracks(c, &dirs, written)?;
    Ok(())
}

/// The source of a copy action: the value of its source tag.
#[derive(Debug, Clone)]
enum CopySource {
    Str(String),
    List(Vec<String>),
}

impl From<TagValue> for CopySource {
    fn from(value: TagValue) -> Self {
        match value {
            TagValue::List(xs) => CopySource::List(xs),
            value => CopySource::Str(value.to_str()),
        }
    }
}

/// Run the actions on a release and its matched tracks (a map of track ID to tags, in the release's
/// track order). The actions are applied in-memory; nothing is written to disk.
fn plan_release_changes(
    mut release: RuleRelease,
    mut matched_tracks: IndexMap<String, AudioTags>,
    actions: &[Action],
) -> Result<PlannedReleaseChanges> {
    let action_tags = || actions.iter().flat_map(|a| a.tags.iter().copied());
    let release_tags = uniq(action_tags().filter(|t| t.is_release_tag()));
    let track_tags = uniq(action_tags().filter(|t| !t.is_release_tag()));

    // If the first track is one of the matched tracks, spare ourselves the second read. Make a copy
    // so that the release tags are independent from the track.
    if let Some(first) = release.track_paths.keys().next().and_then(|id| matched_tracks.get(id)) {
        release.tags = Some(first.clone());
    }

    let mut original_release_values: Vec<(Tag, TagValue)> = vec![];
    for t in &release_tags {
        original_release_values.push((*t, release.get(*t)?));
    }
    let original_track_values: Vec<Vec<(Tag, TagValue)>> = matched_tracks
        .values()
        .map(|tags| track_tags.iter().map(|t| (*t, get_audiotags_value(tags, *t))).collect())
        .collect();

    for act in actions {
        // A copy action reads its source tag once, before any of its destination tags are written,
        // so that a destination that is also the source does not feed into the other destinations.
        // A release tag cannot be copied from several tracks at once, so when a track tag is copied
        // to a release tag, the source is read from the first matched track.
        let mut copy_sources: Vec<Option<CopySource>> = vec![None; matched_tracks.len()];
        if let ActionBehavior::Copy(copy) = &act.behavior {
            for (i, tags) in matched_tracks.values().enumerate() {
                let value = if copy.source.is_release_tag() {
                    release.get(copy.source)?
                } else {
                    get_audiotags_value(tags, copy.source)
                };
                copy_sources[i] = Some(value.into());
            }
        }

        for tag in &act.tags {
            if tag.is_release_tag() {
                let source = copy_sources.first().and_then(Option::as_ref);
                let value = execute_action(act, *tag, source, release.get(*tag)?)?;
                release.set(*tag, value)?;
                continue;
            }
            for (i, tags) in matched_tracks.values_mut().enumerate() {
                let value = execute_action(act, *tag, copy_sources[i].as_ref(), get_audiotags_value(tags, *tag))?;
                set_audiotags_value(tags, *tag, value);
            }
        }
    }

    // Compute real changes by diffing the tags.
    let mut release_changes: Vec<Change> = vec![];
    for (t, original) in original_release_values {
        let new = release.get(t)?;
        if new != original {
            release_changes.push((t, original, new));
        }
    }
    let mut changes_of_tracks: Vec<Vec<Change>> = vec![];
    for (tags, originals) in matched_tracks.values().zip(original_track_values) {
        let mut tag_changes = vec![];
        for (t, original) in originals {
            let new = get_audiotags_value(tags, t);
            if new != original {
                tag_changes.push((t, original, new));
            }
        }
        changes_of_tracks.push(tag_changes);
    }

    // A changed release tag is written to every track of the release. Unchanged release tags are
    // left alone, even on the tracks where they differ from the release's value.
    let changed_audio_tags: Vec<Tag> = release_changes
        .iter()
        .map(|(t, _, _)| *t)
        .filter(|t| !is_datafile_tag(*t))
        .collect();
    let write_datafile = release_changes.iter().any(|(t, _, _)| is_datafile_tag(*t));
    let mut tracks_to_write: Vec<AudioTags> = vec![];
    if changed_audio_tags.is_empty() {
        for (tags, tag_changes) in matched_tracks.values().zip(&changes_of_tracks) {
            if !tag_changes.is_empty() {
                tracks_to_write.push(tags.clone());
            }
        }
    } else {
        let mut new_values = vec![];
        for tag in &changed_audio_tags {
            new_values.push((*tag, release.get(*tag)?));
        }
        for (track_id, path) in &release.track_paths {
            let matched = matched_tracks.get_index_of(track_id);
            let mut unmatched_tags = match matched {
                Some(_) => None,
                None => Some(AudioTags::from_file(path)?),
            };
            let mut dirty = matched.is_some_and(|i| !changes_of_tracks[i].is_empty());
            let tags = match matched {
                Some(i) => &mut matched_tracks[i],
                None => unmatched_tags.as_mut().expect("the tags were just read"),
            };
            for (tag, new) in &new_values {
                if get_audiotags_value(tags, *tag) != *new {
                    set_audiotags_value(tags, *tag, new.clone());
                    dirty = true;
                }
            }
            if dirty {
                tracks_to_write.push(tags.clone());
            }
        }
    }
    let track_changes = matched_tracks
        .into_values()
        .zip(changes_of_tracks)
        .filter(|(_, tag_changes)| !tag_changes.is_empty())
        .collect();

    Ok(PlannedReleaseChanges {
        release,
        release_changes,
        track_changes,
        tracks_to_write,
        write_datafile,
    })
}

pub fn matches_pattern(pattern: &Pattern, value: &str) -> bool {
    let (needle, haystack) = if pattern.case_insensitive {
        (pattern.needle.to_lowercase(), value.to_lowercase())
    } else {
        (pattern.needle.clone(), value.to_string())
    };
    match (pattern.strict_start, pattern.strict_end) {
        (true, true) => haystack == needle,
        (true, false) => haystack.starts_with(&needle),
        (false, true) => haystack.ends_with(&needle),
        (false, false) => haystack.contains(&needle),
    }
}

/// Execute an action on the value of a tag and return the tag's new value.
fn execute_action(action: &Action, tag: Tag, copy_source: Option<&CopySource>, value: TagValue) -> Result<TagValue> {
    if !tag.is_single_value() {
        let values = match value {
            TagValue::List(xs) => xs,
            _ => vec![],
        };
        return Ok(TagValue::List(execute_multi_value_action(action, copy_source, values)?));
    }

    let v = execute_single_action(action, copy_source, &value)?;
    Ok(match tag {
        Tag::New | Tag::Favorite => match v.as_deref() {
            Some("true") => TagValue::Bool(true),
            Some("false") => TagValue::Bool(false),
            _ => {
                return Err(RulesError::InvalidReplacementValue(format!(
                    "Failed to assign new value {} to {tag}: value must be string `true` or `false`",
                    v.as_deref().unwrap_or("None")
                )));
            }
        },
        Tag::Rating => {
            let Some(v) = v.filter(|v| !v.is_empty()) else {
                return Ok(TagValue::None);
            };
            let Some(rating) = parse_int(strip(&v)) else {
                return Err(RulesError::InvalidReplacementValue(format!(
                    "Failed to assign new value {v} to rating: value must be an integer 1-100 or empty to clear"
                )));
            };
            if !(1..=100).contains(&rating) {
                return Err(RulesError::InvalidReplacementValue(format!(
                    "Failed to assign new value {v} to rating: value must be between 1 and 100"
                )));
            }
            TagValue::Int(rating)
        }
        tag if is_date_tag(tag) => parse_date_tag(tag, v.as_deref()),
        Tag::ReleaseType => TagValue::Str(v.filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown".to_string())),
        _ => TagValue::from_str(v),
    })
}

/// Substitute the matches of a sed action in a value, like Python's `re.sub`.
fn sed(action: &SedAction, value: &str) -> Result<String> {
    python_sub(&action.src.regex, &action.dst, value)
        .map_err(|e| RulesError::InvalidReplacementValue(format!("Failed to run sed {}: {e}", action.src.pattern)))
}

/// `re.sub`: replace every match of the regex with the template, in which `\1` and `\g<name>` stand
/// for the groups of the match. An invalid template is an error even if the regex has no match.
fn python_sub(regex: &fancy_regex::Regex, template: &str, value: &str) -> std::result::Result<String, String> {
    let template = parse_python_template(regex, template)?;
    let mut out = String::new();
    let mut last = 0;
    for captures in regex.captures_iter(value) {
        let captures = captures.map_err(|e| e.to_string())?;
        let whole = captures.get(0).expect("a match has a group 0");
        out.push_str(&value[last..whole.start()]);
        for part in &template {
            match part {
                TemplatePart::Literal(text) => out.push_str(text),
                // A group that did not participate in the match is the empty string.
                TemplatePart::Group(index) => out.push_str(captures.get(*index).map_or("", |m| m.as_str())),
            }
        }
        last = whole.end();
    }
    out.push_str(&value[last..]);
    Ok(out)
}

enum TemplatePart {
    Literal(String),
    Group(usize),
}

/// Parse a replacement template of `re.sub` into its literal text and its group references.
fn parse_python_template(regex: &fancy_regex::Regex, template: &str) -> std::result::Result<Vec<TemplatePart>, String> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let push_group = |parts: &mut Vec<TemplatePart>, literal: &mut String, index: usize| {
        if index >= regex.captures_len() {
            return Err(format!("invalid group reference {index}"));
        }
        if !literal.is_empty() {
            parts.push(TemplatePart::Literal(std::mem::take(literal)));
        }
        parts.push(TemplatePart::Group(index));
        Ok(())
    };
    let octal = |c: &char| c.to_digit(8);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            literal.push(c);
            continue;
        }
        match chars.next() {
            None => return Err("bad escape (end of pattern)".to_string()),
            Some('g') => {
                if chars.next() != Some('<') {
                    return Err("missing <".to_string());
                }
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('>') => break,
                        Some(c) => name.push(c),
                        None => return Err("missing >, unterminated name".to_string()),
                    }
                }
                let index = match name.parse::<usize>() {
                    Ok(index) => index,
                    Err(_) => regex
                        .capture_names()
                        .position(|n| n == Some(name.as_str()))
                        .ok_or_else(|| format!("unknown group name {name:?}"))?,
                };
                push_group(&mut parts, &mut literal, index)?;
            }
            // `\0` starts an octal escape of up to three digits.
            Some('0') => {
                let mut code = 0;
                for _ in 0..2 {
                    let Some(d) = chars.peek().and_then(octal) else { break };
                    code = code * 8 + d;
                    chars.next();
                }
                literal.push(char::from_u32(code).expect("an octal escape is a character"));
            }
            Some(d1) if d1.is_ascii_digit() => {
                // A group reference is one or two digits, unless the escape is three octal digits.
                let mut index = d1.to_digit(10).expect("the character is a digit");
                if let Some(d2) = chars.peek().copied().filter(char::is_ascii_digit) {
                    chars.next();
                    if let (Some(o1), Some(o2), Some(o3)) = (octal(&d1), octal(&d2), chars.peek().and_then(octal)) {
                        chars.next();
                        let code = o1 * 64 + o2 * 8 + o3;
                        if code > 0o377 {
                            return Err(format!("octal escape value \\{d1}{d2}{o3} outside of range 0-0o377"));
                        }
                        literal.push(char::from_u32(code).expect("an octal escape is a character"));
                        continue;
                    }
                    index = index * 10 + d2.to_digit(10).expect("the character is a digit");
                }
                push_group(&mut parts, &mut literal, index as usize)?;
            }
            Some('n') => literal.push('\n'),
            Some('t') => literal.push('\t'),
            Some('r') => literal.push('\r'),
            Some('a') => literal.push('\x07'),
            Some('b') => literal.push('\x08'),
            Some('f') => literal.push('\x0c'),
            Some('v') => literal.push('\x0b'),
            Some('\\') => literal.push('\\'),
            Some(c) if c.is_ascii_alphabetic() => return Err(format!("bad escape \\{c}")),
            Some(c) => {
                literal.push('\\');
                literal.push(c);
            }
        }
    }
    if !literal.is_empty() {
        parts.push(TemplatePart::Literal(literal));
    }
    Ok(parts)
}

/// Execute an action on a single-value tag.
fn execute_single_action(
    action: &Action,
    copy_source: Option<&CopySource>,
    value: &TagValue,
) -> Result<Option<String>> {
    let strvalue = value.to_str();
    Ok(match &action.behavior {
        // The copy action ignores the destination value entirely: it writes the (optionally
        // sed-transformed) source value. The pattern, if set, filters the source value.
        ActionBehavior::Copy(copy) => {
            let source = match copy_source {
                Some(CopySource::Str(x)) => x.clone(),
                Some(CopySource::List(xs)) => xs.join("; "),
                None => String::new(),
            };
            if action.pattern.as_ref().is_some_and(|p| !matches_pattern(p, &source)) {
                return Ok(Some(strvalue));
            }
            Some(match &copy.sed {
                Some(x) => sed(x, &source)?,
                None => source,
            })
        }
        _ if action.pattern.as_ref().is_some_and(|p| !matches_pattern(p, &strvalue)) => Some(strvalue),
        ActionBehavior::Replace(x) => Some(x.replacement.clone()),
        ActionBehavior::Sed(x) => Some(sed(x, &strvalue)?),
        ActionBehavior::Delete => None,
        ActionBehavior::Split(_) | ActionBehavior::Add(_) => {
            return Err(RulesError::Music(
                "Invalid action for single-value tag: Should have been caught in parsing".to_string(),
            ));
        }
    })
}

/// Split a transformed value into the values of a multi-value tag.
fn push_stripped(rval: &mut Vec<String>, newvals: impl IntoIterator<Item = String>) {
    for nv in newvals {
        let nv = strip(&nv);
        if !nv.is_empty() {
            rval.push(nv.to_string());
        }
    }
}

/// Execute an action on a multi-value tag.
fn execute_multi_value_action(
    action: &Action,
    copy_source: Option<&CopySource>,
    values: Vec<String>,
) -> Result<Vec<String>> {
    let split = |x: &str, delimiter: &str| -> Vec<String> { x.split(delimiter).map(str::to_string).collect() };

    // The copy action overwrites the destination list wholesale with the source value. A
    // single-value source becomes a single-element list; a multi-value source is copied as a list.
    // The pattern, if set, filters which source values are copied.
    if let ActionBehavior::Copy(copy) = &action.behavior {
        let source_values = match copy_source {
            Some(CopySource::Str(x)) => vec![x.clone()],
            Some(CopySource::List(xs)) => xs.clone(),
            None => vec![],
        };
        let mut copied = vec![];
        for v in source_values {
            if action.pattern.as_ref().is_some_and(|p| !matches_pattern(p, &v)) {
                continue;
            }
            match &copy.sed {
                Some(x) => push_stripped(&mut copied, split(&sed(x, &v)?, ";")),
                None => push_stripped(&mut copied, [v]),
            }
        }
        return Ok(uniq(copied));
    }

    // If a pattern is specified, check which values match. And if none match, bail out.
    let matching: Vec<bool> = values
        .iter()
        .map(|v| action.pattern.as_ref().is_none_or(|p| matches_pattern(p, v)))
        .collect();
    if action.pattern.is_some() && !matching.contains(&true) {
        return Ok(values);
    }

    if let ActionBehavior::Add(x) = &action.behavior {
        return Ok(uniq(values.into_iter().chain([x.value.clone()])));
    }

    let mut rval = vec![];
    for (v, matched) in values.into_iter().zip(matching) {
        if !matched {
            rval.push(v);
            continue;
        }
        match &action.behavior {
            ActionBehavior::Delete => {}
            ActionBehavior::Replace(x) => push_stripped(&mut rval, split(&x.replacement, ";")),
            ActionBehavior::Sed(x) => push_stripped(&mut rval, split(&sed(x, &v)?, ";")),
            ActionBehavior::Split(x) => push_stripped(&mut rval, split(&v, &x.delimiter)),
            ActionBehavior::Add(_) | ActionBehavior::Copy(_) => push_stripped(&mut rval, [v]),
        }
    }
    Ok(uniq(rval))
}

// The following functions are for leveraging the rules engine as a performant query engine.

/// Basically the same thing as fast_search_for_matching_tracks but with releases.
pub fn fast_search_for_matching_releases(
    c: &Config,
    matcher: &MatcherExpression,
    include_loose_tracks: bool,
) -> Result<Vec<FastSearchResult>> {
    for m in matcher.list_matchers(true) {
        // Allow track tags if both trackartist and releaseartist are defined: means a shorthand was
        // used. Just ignore trackartist.
        let track_tags: Vec<&str> = m
            .tags
            .iter()
            .filter(|t| !t.is_release_tag())
            .map(|t| t.as_str())
            .collect();
        if !track_tags.is_empty() && !m.tags.iter().any(|t| matches!(t, Tag::ReleaseArtist(_))) {
            return Err(RulesError::TrackTagNotAllowed(format!(
                "Track tags are not allowed when matching against releases: {}",
                track_tags.join(", ")
            )));
        }
    }

    let (condition, args) = build_fast_search_condition(c, matcher, false, false)?;
    let mut query = format!(
        "
        SELECT DISTINCT r.id, r.source_path
        FROM tracks t
        JOIN releases r ON r.id = t.release_id
        WHERE {condition}
    "
    );
    if !include_loose_tracks {
        query += " AND r.releasetype <> 'loosetrack'";
    }
    query += " ORDER BY r.source_path";
    let results = run_fast_search(c, &query, &args)?;
    debug!("Matched {} releases from the read cache", results.len());
    Ok(results)
}

pub fn filter_track_false_positives_using_read_cache(
    c: &Config,
    matcher: &MatcherExpression,
    tracks: Vec<Track>,
) -> Result<Vec<Track>> {
    let release_ids = uniq(tracks.iter().map(|t| t.release.id.clone()));
    let track_ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
    let members = find_collection_members_of_matchers(c, &[matcher], Some(&release_ids), Some(&track_ids))?;
    let num_tracks = tracks.len();
    let mut rval = vec![];
    for t in tracks {
        let mut test = |m: &Matcher| -> Result<bool> { Ok(cached_track_matches(m, &t, &members[&matcher_key(m)])) };
        if matcher.evaluate(&mut test)? {
            rval.push(t);
        }
    }
    debug!("Filtered {num_tracks} tracks down to {} tracks", rval.len());
    Ok(rval)
}

/// The cached value of a tag of a release. None for the tags that are not on the release.
fn cached_release_value(r: &Release, tag: Tag, aliases: bool) -> Option<TagValue> {
    Some(match tag {
        Tag::ReleaseDate => TagValue::from_date(r.releasedate),
        Tag::OriginalDate => TagValue::from_date(r.originaldate),
        Tag::CompositionDate => TagValue::from_date_or_range(r.compositiondate),
        Tag::RecordingDate => TagValue::from_date_or_range(r.recordingdate),
        Tag::Edition => TagValue::from_str(r.edition.clone()),
        Tag::CatalogNumber => TagValue::from_str(r.catalognumber.clone()),
        Tag::Media => TagValue::from_str(r.media.clone()),
        Tag::DiscTotal => TagValue::Int(r.disctotal),
        Tag::ReleaseTitle => TagValue::Str(r.releasetitle.clone()),
        Tag::ReleaseType => TagValue::Str(r.releasetype.clone()),
        Tag::New => TagValue::Bool(r.new),
        Tag::Favorite => TagValue::Bool(r.favorite),
        // A rating is a number, and a number that is zero would otherwise be the empty string.
        Tag::Rating => TagValue::Str(r.rating.map(|x| x.to_string()).unwrap_or_default()),
        Tag::Genre => TagValue::List(r.genres.clone()),
        Tag::SecondaryGenre => TagValue::List(r.secondary_genres.clone()),
        Tag::Descriptor => TagValue::List(r.descriptors.clone()),
        Tag::Label => TagValue::List(r.labels.clone()),
        Tag::ReleaseArtist(role) => artist_names(artists_of_role(&r.releaseartists, role), aliases),
        _ => return None,
    })
}

/// The cached value of a tag of a track. None for the collection tags, which are not on the track.
fn cached_track_value(t: &Track, tag: Tag, aliases: bool) -> Option<TagValue> {
    Some(match tag {
        Tag::TrackTitle => TagValue::Str(t.tracktitle.clone()),
        Tag::TrackNumber => TagValue::Str(t.tracknumber.clone()),
        Tag::TrackTotal => TagValue::Int(t.tracktotal),
        Tag::DiscNumber => TagValue::Str(t.discnumber.clone()),
        Tag::TrackArtist(role) => artist_names(artists_of_role(&t.trackartists, role), aliases),
        _ => return cached_release_value(&t.release, tag, aliases),
    })
}

fn cached_track_matches(matcher: &Matcher, t: &Track, members: &CollectionMembers) -> bool {
    matcher.tags.iter().any(|tag| match tag {
        Tag::Collage => members.release_ids.contains(&t.release.id),
        Tag::Playlist => members.track_ids.contains(&t.id),
        tag => cached_track_value(t, *tag, true).is_some_and(|v| value_matches(&matcher.pattern, &v)),
    })
}

pub fn filter_release_false_positives_using_read_cache(
    c: &Config,
    matcher: &MatcherExpression,
    releases: Vec<Release>,
    include_loose_tracks: bool,
) -> Result<Vec<Release>> {
    let release_ids: Vec<String> = releases.iter().map(|r| r.id.clone()).collect();
    let members = find_collection_members_of_matchers(c, &[matcher], Some(&release_ids), None)?;
    let num_releases = releases.len();
    let mut rval = vec![];
    for r in releases {
        if !include_loose_tracks && r.releasetype == "loosetrack" {
            continue;
        }
        let mut test = |m: &Matcher| -> Result<bool> { Ok(cached_release_matches(m, &r, &members[&matcher_key(m)])) };
        if matcher.evaluate(&mut test)? {
            rval.push(r);
        }
    }
    debug!("Filtered {num_releases} releases down to {} releases", rval.len());
    Ok(rval)
}

fn cached_release_matches(matcher: &Matcher, r: &Release, members: &CollectionMembers) -> bool {
    matcher.tags.iter().any(|tag| match tag {
        Tag::Collage => members.release_ids.contains(&r.id),
        // Only attempt to match the release tags; ignore track tags.
        tag => cached_release_value(r, *tag, true).is_some_and(|v| value_matches(&matcher.pattern, &v)),
    })
}

/// Whether the cached value of the tag is normalized on the way into the cache (defaulted when
/// missing, dots stripped), so the cached value cannot stand in for the on-disk value when
/// emulating an action.
fn is_cache_normalized_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::TrackNumber | Tag::TrackTotal | Tag::DiscNumber | Tag::DiscTotal
    )
}

/// Titles are only defaulted when missing: the cached value is trustworthy unless it is the default.
fn cache_default_title(tag: Tag) -> Option<&'static str> {
    match tag {
        Tag::TrackTitle => Some("Unknown Title"),
        Tag::ReleaseTitle => Some("Unknown Release"),
        _ => None,
    }
}

/// Whether duplicate values of the tag are dropped on the way into the cache. The actions
/// deduplicate the values they touch, so an action that touches one of these tags may rewrite
/// duplicated on-disk values even if the cached values come out unchanged.
fn is_cache_deduplicated_tag(tag: Tag) -> bool {
    matches!(tag, Tag::Genre | Tag::SecondaryGenre | Tag::Descriptor | Tag::Label)
}

/// Emulate the actions on the cached values of each track and drop the tracks that the actions
/// would leave unchanged. This assumes that the read cache is up to date. Tracks whose outcome
/// cannot be determined from the cache are kept.
pub fn filter_track_noops_using_read_cache(actions: &[Action], tracks: Vec<Track>) -> Vec<Track> {
    let num_tracks = tracks.len();
    let rval: Vec<Track> = tracks
        .into_iter()
        .filter(|t| actions_may_change_cached_track(actions, t))
        .collect();
    debug!(
        "Filtered {num_tracks} tracks down to {} tracks with changes",
        rval.len()
    );
    rval
}

/// The cached value of a tag as the actions see it: a string, or a list of strings.
fn cached_tag_value(t: &Track, tag: Tag) -> Option<CopySource> {
    cached_track_value(t, tag, false).map(CopySource::from)
}

/// Mirror execute_metadata_actions on the cached values. Returns false only if the actions are
/// known to leave every tag unchanged.
fn actions_may_change_cached_track(actions: &[Action], t: &Track) -> bool {
    let trustworthy = |tag: Tag| -> Option<CopySource> {
        if is_cache_normalized_tag(tag) {
            return None;
        }
        let value = cached_tag_value(t, tag)?;
        match (&value, cache_default_title(tag)) {
            (CopySource::Str(x), Some(default)) if x == default => None,
            _ => Some(value),
        }
    };

    for act in actions {
        let mut copy_source: Option<CopySource> = None;
        if let ActionBehavior::Copy(copy) = &act.behavior {
            let Some(source) = trustworthy(copy.source) else {
                return true;
            };
            copy_source = Some(source);
        }
        for field in &act.tags {
            let Some(old) = trustworthy(*field) else {
                return true;
            };
            if let ActionBehavior::Copy(copy) = &act.behavior {
                // These live in the release's datafile, which the tracks of a release share. A copy
                // writes each track's own value into it and the last track wins, so dropping a
                // track can change the outcome.
                if is_datafile_tag(*field) {
                    return true;
                }
                // A release tag copied from a track tag takes the value of the release's first
                // matched track, so dropping a track can change which track that is.
                if field.is_release_tag() && !copy.source.is_release_tag() {
                    return true;
                }
            }
            match old {
                CopySource::List(old) => {
                    // Unless execute_multi_value_action returns the values as they are, it
                    // deduplicates them, which may change the on-disk values even if the cached
                    // values do not change.
                    if is_cache_deduplicated_tag(*field)
                        && (matches!(act.behavior, ActionBehavior::Copy(_))
                            || act
                                .pattern
                                .as_ref()
                                .is_none_or(|p| old.iter().any(|v| matches_pattern(p, v))))
                    {
                        return true;
                    }
                    match execute_multi_value_action(act, copy_source.as_ref(), old.clone()) {
                        Ok(new) if new == old => {}
                        // A failing action fails the rule: keep the track so that the executor
                        // raises.
                        _ => return true,
                    }
                }
                CopySource::Str(old) => {
                    let Ok(v) = execute_single_action(act, copy_source.as_ref(), &TagValue::Str(old.clone())) else {
                        return true;
                    };
                    let new = match *field {
                        Tag::New | Tag::Favorite => {
                            // An invalid value fails the rule: keep the track so that the executor
                            // raises.
                            if !matches!(v.as_deref(), Some("true") | Some("false")) {
                                return true;
                            }
                            v.unwrap_or_default()
                        }
                        Tag::Rating => {
                            let v = v.unwrap_or_default();
                            let valid = v.chars().all(|c| crate::common::decimal_digit_value(c).is_some())
                                && parse_int(&v).is_some_and(|x| (1..=100).contains(&x));
                            if !v.is_empty() && !valid {
                                return true;
                            }
                            v
                        }
                        tag if is_date_tag(tag) => parse_date_tag(tag, v.as_deref()).to_str(),
                        Tag::ReleaseType => v.filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown".to_string()),
                        _ => v.unwrap_or_default(),
                    };
                    if new != old {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule_parser::SedPattern;

    use crate::audiotags::{AudioTags, MusicDate, MusicDateOrRange, MusicDateRange};
    use crate::cache::{list_releases, list_tracks, update_cache};
    use crate::common::Artist;
    use crate::testing::TestLibrary;

    fn rule(matcher: &str, actions: &[&str]) -> Rule {
        let actions: Vec<String> = actions.iter().map(|a| a.to_string()).collect();
        Rule::parse(matcher, &actions, &[]).unwrap()
    }

    fn titles(library: &TestLibrary, dirname: &str) -> Vec<Option<String>> {
        library.tags(dirname).into_iter().map(|t| t.tracktitle).collect()
    }

    #[test]
    fn test_execute_metadata_rule() {
        let library = TestLibrary::new();
        let c = &library.config;
        let track = |n: usize| Some(format!("Track {n}"));

        // A dry run shows the plan and writes nothing.
        let sed = rule(
            "tracktitle:Track and not releasetitle:Carly",
            &[r"tracktitle/sed:^Track (?P<n>\d)$:\g<n>. Song \1"],
        );
        let mut planned = Vec::new();
        let mut preview = |_: &Config, plan: &MetadataMutationPlan| {
            planned.push((plan.releases.len(), plan.num_changes()));
            Ok(())
        };
        let mut options = ExecuteOptions {
            dry_run: true,
            preview: Some(&mut preview),
            ..Default::default()
        };
        execute_metadata_rule(c, &sed, &mut options).unwrap();
        assert_eq!(planned, vec![(2, 4)]);
        assert_eq!(titles(&library, "Test Release 1"), vec![track(1), track(2)]);

        // Neither does a run that the user declines.
        let mut confirm = |_: usize| Ok(false);
        let mut options = ExecuteOptions {
            confirm_yes: true,
            confirm: Some(&mut confirm),
            ..Default::default()
        };
        execute_metadata_rule(c, &sed, &mut options).unwrap();
        assert_eq!(titles(&library, "Test Release 1"), vec![track(1), track(2)]);
        // A run that asks for a confirmation needs a way to ask for it.
        let mut options = ExecuteOptions {
            confirm_yes: true,
            ..Default::default()
        };
        assert!(matches!(
            execute_metadata_rule(c, &sed, &mut options),
            Err(RulesError::MissingConfirmer(_))
        ));

        // A run writes the tags of the matched tracks and refreshes the cache.
        execute_metadata_rule(c, &sed, &mut ExecuteOptions::default()).unwrap();
        let songs = vec![Some("1. Song 1".to_string()), Some("2. Song 2".to_string())];
        assert_eq!(titles(&library, "Test Release 1"), songs);
        assert_eq!(titles(&library, "Test Release 2"), vec![track(1), track(2)]);
        assert_eq!(titles(&library, "Test Release 3"), songs);
        let mut cached: Vec<String> = list_tracks(c, None)
            .unwrap()
            .into_iter()
            .map(|t| t.tracktitle)
            .collect();
        cached.sort();
        assert_eq!(
            cached,
            ["1. Song 1", "1. Song 1", "2. Song 2", "2. Song 2", "Track 1", "Track 2"]
        );

        // A release tag is written to every track of the matched releases.
        execute_metadata_rule(
            c,
            &rule(
                "genre:^K-Pop$",
                &["genre/add:Dance", "label/copy:releasetitle", "media/replace:CD"],
            ),
            &mut ExecuteOptions::default(),
        )
        .unwrap();
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.genre, ["K-Pop", "Pop", "Dance"]);
            assert_eq!(tags.label, ["I Love Blackpink"]);
            assert_eq!(tags.media.as_deref(), Some("CD"));
        }
        for tags in library.tags("Test Release 2") {
            assert_eq!(tags.genre, ["Pop", "Dream Pop"]);
            assert_eq!(tags.label, ["A Cool Label"]);
            assert_eq!(tags.media, None);
        }

        // A rule that changes nothing does not ask for a confirmation.
        let mut asked = false;
        let mut confirm = |_: usize| {
            asked = true;
            Ok(true)
        };
        let mut options = ExecuteOptions {
            confirm_yes: true,
            confirm: Some(&mut confirm),
            ..Default::default()
        };
        execute_metadata_rule(c, &rule("media:^CD$", &["media/replace:CD"]), &mut options).unwrap();
        assert!(!asked);
    }

    #[test]
    fn test_python_sub() {
        // Each case is the result of Python's `re.sub`.
        let cases = [
            (r"(\d+)\. (.*)", r"\2 \1", "1. Song", "Song 1"),
            (
                r"(?P<n>\d+)\. (?P<t>.*)",
                r"\g<t> (\g<n>) \g<1>",
                "1. Song",
                "Song (1) 1",
            ),
            ("a", "b", "banana", "bbnbnb"),
            // A group that did not take part in the match is empty.
            ("(a)|(b)", r"[\1\2]", "abc", "[a][b]c"),
            ("é+", "e", "héél", "hel"),
            ("(?P<x>a)(?P=x)", "X", "aab", "Xb"),
            ("x*", "-", "abc", "-a-b-c-"),
            (r"\bfoo\Z", "bar", "foo foo", "foo bar"),
            (r"(.)\1", r"\1", "aabbc", "abc"),
            ("a", r"\n\t\\", "a", "\n\t\\"),
            ("a", r"\a\b\f\r\v", "a", "\x07\x08\x0c\r\x0b"),
            // Octal escapes: a leading zero, or three octal digits.
            ("(a)(b)(c)(d)", r"\040\4\0\101\08", "abcd", " d\0A\08"),
        ];
        for (pattern, template, value, expected) in cases {
            let regex = SedPattern::compile(pattern).unwrap().regex;
            assert_eq!(
                python_sub(&regex, template, value).as_deref(),
                Ok(expected),
                "{pattern}"
            );
        }
    }

    #[test]
    fn test_python_sub_invalid_template() {
        let regex = SedPattern::compile("(a)").unwrap().regex;
        for template in [r"\2", r"\g<2>", r"\g<nope>", r"\g<1", r"\g1", r"\q", "\\"] {
            assert!(python_sub(&regex, template, "a").is_err(), "{template}");
        }
        // As in Python, an invalid template is an error even if nothing matches.
        for template in [r"\2", r"\18", r"\400"] {
            assert!(python_sub(&regex, template, "b").is_err(), "{template}");
        }
    }

    #[test]
    fn test_matches_pattern() {
        let cases = [
            ("Track", false, "My Track 1", true),
            ("track", false, "My Track 1", false),
            ("track", true, "My Track 1", true),
            ("^My", false, "My Track 1", true),
            ("^Track", false, "My Track 1", false),
            ("1$", false, "My Track 1", true),
            ("Track$", false, "My Track 1", false),
            ("^My Track 1$", false, "My Track 1", true),
            ("^my track 1$", true, "My Track 1", true),
            ("^Track$", false, "My Track 1", false),
            ("^$", false, "", true),
            ("^$", false, "x", false),
            ("ÉCOLE", true, "école", true),
        ];
        for (needle, case_insensitive, value, expected) in cases {
            assert_eq!(
                matches_pattern(&Pattern::new(needle, case_insensitive), value),
                expected,
                "{needle} on {value}"
            );
        }
    }

    /// The paths of the tracks that the actions may change, as far as the read cache can tell.
    fn noop_filter(library: &TestLibrary, c: &Config, actions: &[&str]) -> Vec<String> {
        let rule = rule("label:Cool", actions);
        let source_dir = library.source_dir();
        filter_track_noops_using_read_cache(&rule.actions, list_tracks(c, None).unwrap())
            .into_iter()
            .map(|t| {
                t.source_path
                    .strip_prefix(&source_dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn all_tracks() -> Vec<String> {
        [1, 2, 3]
            .iter()
            .flat_map(|r| [1, 2].map(|t| format!("Test Release {r}/0{t}.m4a")))
            .collect()
    }

    fn release_tracks(r: usize) -> Vec<String> {
        [1, 2].map(|t| format!("Test Release {r}/0{t}.m4a")).to_vec()
    }

    #[test]
    fn test_filter_track_noops_with_read_cache() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filter = |actions: &[&str]| noop_filter(&library, c, actions);
        let none: Vec<String> = vec![];
        let (r1, r2, r3) = (release_tracks(1), release_tracks(2), release_tracks(3));

        // Single-value tags.
        assert_eq!(
            filter(&["tracktitle/replace:Track 1"]),
            [
                "Test Release 1/02.m4a",
                "Test Release 2/02.m4a",
                "Test Release 3/02.m4a"
            ]
        );
        assert_eq!(filter(&["releasetitle:Carly/sed:Carly:Carly"]), none);
        assert_eq!(filter(&["releasetitle:Carly/sed:Carly:Rae"]), r2);
        assert_eq!(filter(&["releasedate/replace:1990-02-05"]), none);
        assert_eq!(filter(&["releasedate/replace:1990"]), all_tracks());
        assert_eq!(filter(&["releasetype/replace:album"]), none);
        assert_eq!(filter(&["edition/delete"]), none);
        assert_eq!(filter(&["media/delete"]), none);
        assert_eq!(filter(&["media/replace:CD"]), all_tracks());
        // Multi-value tags.
        assert_eq!(filter(&["genre:^Dream Pop$/delete"]), r2);
        assert_eq!(filter(&["genre:^R&B$/replace:Rhythm;Blues"]), r3);
        assert_eq!(filter(&["genre:^Shoegaze$/replace:Dream Pop"]), none);
        assert_eq!(
            filter(&["trackartist[main]/add:BLACKPINK"]),
            [r2.clone(), r3.clone()].concat()
        );
        assert_eq!(filter(&["trackartist/split: & "]), none);
        assert_eq!(filter(&["trackartist:^BLACKPINK$/replace:BP"]), r1);
        // Datafile tags.
        assert_eq!(filter(&["new/replace:false"]), r1);
        assert_eq!(filter(&["rating/delete"]), none);
        assert_eq!(filter(&["rating/replace:5"]), all_tracks());
        // Copy actions.
        assert_eq!(filter(&["tracktitle/copy:tracktitle"]), none);
        assert_eq!(filter(&["trackartist[main]/copy:trackartist[main]"]), none);
        assert_eq!(filter(&["descriptor/copy:genre"]), all_tracks());
        // If any action in a chain changes a tag, the track is kept.
        assert_eq!(
            filter(&["genre:^Dream Pop$/delete", "new/replace:false"]),
            [r1.clone(), r2.clone()].concat()
        );

        // The cache drops duplicate values, so it cannot prove that an action which rewrites one of
        // these tags leaves the on-disk values unchanged.
        assert_eq!(filter(&["genre/add:K-Pop"]), all_tracks());
        assert_eq!(filter(&["genre:^Dream Pop$/replace:Dream Pop"]), r2);
        assert_eq!(filter(&["label/copy:label"]), all_tracks());
        // An action whose pattern matches none of the values returns them untouched, duplicates
        // included.
        assert_eq!(filter(&["genre:^Shoegaze$/replace:K-Pop"]), none);

        // Replacing a date range with the same range, in any accepted format, is a no-op.
        let range = rule("releasetitle:Blackpink", &["compositiondate/replace:1804-1808"]);
        execute_metadata_rule(c, &range, &mut ExecuteOptions::default()).unwrap();
        let others = [r2.clone(), r3.clone()].concat();
        assert_eq!(filter(&["compositiondate/replace:1804-1808"]), others);
        assert_eq!(filter(&["compositiondate/replace:1804/1808"]), others);
        assert_eq!(filter(&["compositiondate/replace:1804-1809"]), all_tracks());
        let range = rule("releasetitle:Blackpink", &["recordingdate/replace:1955-1959"]);
        execute_metadata_rule(c, &range, &mut ExecuteOptions::default()).unwrap();
        assert_eq!(filter(&["recordingdate/replace:1955-1959"]), others);
        assert_eq!(filter(&["recordingdate/replace:1955/1959"]), others);
        assert_eq!(filter(&["recordingdate/replace:1955-1960"]), all_tracks());
    }

    #[test]
    fn test_filter_track_noops_keeps_tags_deduplicated_by_cache() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filter = |actions: &[&str]| noop_filter(&library, c, actions);
        let none: Vec<String> = vec![];
        // The cache drops duplicate values, so it cannot prove that an action which rewrites one of
        // these tags leaves the on-disk values unchanged.
        assert_eq!(filter(&["genre/add:K-Pop"]), all_tracks());
        assert_eq!(filter(&["genre:^Dream Pop$/replace:Dream Pop"]), release_tracks(2));
        assert_eq!(filter(&["label/copy:label"]), all_tracks());
        // An action whose pattern matches none of the values returns them untouched, duplicates
        // included.
        assert_eq!(filter(&["genre:^Shoegaze$/replace:K-Pop"]), none);
    }

    #[test]
    fn test_filter_track_noops_with_read_cache_keeps_undeterminable() {
        let library = TestLibrary::new();
        let c = &library.config;
        let filter = |actions: &[&str]| noop_filter(&library, c, actions);
        let first = library.source_dir().join("Test Release 1");

        // The cache normalizes track and disc numbers, so they cannot be compared against the tags.
        assert_eq!(filter(&["discnumber/replace:1"]), all_tracks());
        assert_eq!(filter(&["tracktitle/copy:tracknumber"]), all_tracks());
        // Invalid values are kept so that the executor raises on them.
        assert_eq!(filter(&["new/replace:lalala"]), all_tracks());
        assert_eq!(filter(&["rating/replace:lalala"]), all_tracks());
        // The tracks of a release share its datafile, so a copy into it depends on every track.
        assert_eq!(filter(&["new/copy:new"]), all_tracks());
        // A missing title is cached as a default value.
        let mut af = AudioTags::from_file(&first.join("01.m4a")).unwrap();
        af.tracktitle = None;
        af.flush(false, true).unwrap();
        update_cache(c, false, false).unwrap();
        assert_eq!(filter(&["tracktitle/replace:Unknown Title"]), all_tracks());
        // A release tag copied from a track tag reads the first matched track of the release, so the
        // track whose title already equals the edition is kept.
        for f in ["01.m4a", "02.m4a"] {
            let mut af = AudioTags::from_file(&first.join(f)).unwrap();
            af.edition = Some("Track 2".to_string());
            af.flush(false, true).unwrap();
        }
        update_cache(c, false, false).unwrap();
        assert_eq!(filter(&["edition/copy:tracktitle"]), all_tracks());
    }

    #[test]
    fn test_filter_track_noops_ignores_artist_aliases() {
        let library = TestLibrary::new();
        let mut c = library.config.clone();
        c.artist_aliases_map = [("BLACKPINK".to_string(), vec!["JISOO".to_string()])].into();
        c.artist_aliases_parents_map = [("JISOO".to_string(), vec!["BLACKPINK".to_string()])].into();
        let mut af = AudioTags::from_file(&library.source_dir().join("Test Release 1/01.m4a")).unwrap();
        af.trackartists.main = vec![Artist::new("JISOO")];
        af.flush(false, true).unwrap();
        update_cache(&c, false, false).unwrap();
        // BLACKPINK is only present as an alias of JISOO on this track, so adding it is a change.
        let kept = noop_filter(&library, &c, &["trackartist[main]/add:BLACKPINK"]);
        assert!(kept.contains(&"Test Release 1/01.m4a".to_string()));
        assert!(!kept.contains(&"Test Release 1/02.m4a".to_string()));
    }

    /// The fast search may match more than the matcher does; the read cache filters those out.
    #[test]
    fn test_fast_search_and_read_cache_filters() {
        let library = TestLibrary::new();
        let c = &library.config;
        let matcher = |raw: &str| crate::rule_parser::Matcher::parse(raw, "matcher").unwrap();

        // A release tag is searched for on releases, and a track tag is not.
        let m = matcher("'releasetitle:^I Love Blackpink$'");
        let found = fast_search_for_matching_releases(c, &m, true).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, library.release_id("Test Release 1"));
        assert_eq!(found[0].path, library.source_dir().join("Test Release 1"));
        assert!(fast_search_for_matching_releases(c, &matcher("tracktitle:x"), true).is_err());
        assert!(fast_search_for_matching_releases(c, &matcher("trackartist:x"), true).is_err());
        assert!(fast_search_for_matching_releases(c, &matcher("artist:x"), true).is_ok());

        // The full text search matches substrings, so a strict pattern has false positives, which
        // the read cache then filters out.
        let m = matcher("releasetitle:^Love");
        let found = fast_search_for_matching_releases(c, &m, true).unwrap();
        assert_eq!(found.len(), 3);
        let ids: Vec<String> = found.into_iter().map(|r| r.id).collect();
        let releases = list_releases(c, Some(&ids), true).unwrap();
        assert_eq!(releases.len(), 3);
        assert!(
            filter_release_false_positives_using_read_cache(c, &m, releases, true)
                .unwrap()
                .is_empty()
        );

        let m = matcher("tracktitle:^rack");
        let found = fast_search_for_matching_tracks(c, &m, None).unwrap();
        assert_eq!(found.len(), 6);
        let ids: Vec<String> = found.into_iter().map(|r| r.id).collect();
        let tracks = list_tracks(c, Some(&ids)).unwrap();
        assert_eq!(tracks.len(), 6);
        assert!(
            filter_track_false_positives_using_read_cache(c, &m, tracks)
                .unwrap()
                .is_empty()
        );
    }

    fn execute(library: &TestLibrary, matcher: &str, actions: &[&str]) {
        execute_metadata_rule(&library.config, &rule(matcher, actions), &mut ExecuteOptions::default()).unwrap();
    }

    /// The tags of the first track of the first release.
    fn first_track(library: &TestLibrary) -> AudioTags {
        AudioTags::from_file(&library.source_dir().join("Test Release 1/01.m4a")).unwrap()
    }

    /// The tags of the first track of the first release after a rule ran on a new library.
    fn first_track_after(matcher: &str, actions: &[&str]) -> AudioTags {
        let library = TestLibrary::new();
        execute(&library, matcher, actions);
        first_track(&library)
    }

    fn set_first_tracktitle(library: &TestLibrary, title: &str) {
        let mut tags = first_track(library);
        tags.tracktitle = Some(title.to_owned());
        tags.flush(false, true).unwrap();
        update_cache(&library.config, false, false).unwrap();
    }

    #[test]
    fn test_rules_execution_match_patterns() {
        // Each case is a matcher and whether it matches the track whose title is `Track 1`.
        for (matcher, matches) in [
            // A substring.
            ("tracktitle:bbb", false),
            ("tracktitle:rack", true),
            // The start of the value.
            ("tracktitle:^rack", false),
            ("tracktitle:^Track", true),
            // The end of the value.
            ("tracktitle:rack$", false),
            ("'tracktitle:rack 1$'", true),
            // The whole value.
            ("'tracktitle:^Track $'", false),
            ("'tracktitle:^Track 1$'", true),
            // Case insensitively.
            ("tracktitle:tRaCk", false),
            ("tracktitle:tRaCk:i", true),
        ] {
            let tags = first_track_after(matcher, &["replace:lalala"]);
            assert_eq!(tags.tracktitle.as_deref() == Some("lalala"), matches, "{matcher}");
        }

        // An escaped anchor is a character of the value.
        let library = TestLibrary::new();
        set_first_tracktitle(&library, "hi^Test$bye");
        execute(&library, "tracktitle:^Test$", &["replace:lalala"]);
        assert_eq!(first_track(&library).tracktitle.as_deref(), Some("hi^Test$bye"));
        execute(&library, r"tracktitle:\^Test\$", &["replace:lalala"]);
        assert_eq!(first_track(&library).tracktitle.as_deref(), Some("lalala"));

        // So is a backslash.
        let library = TestLibrary::new();
        set_first_tracktitle(&library, r"X \\ Y");
        execute(&library, r"'tracktitle: \\ '", &[r"sed: \\\\ : // "]);
        assert_eq!(first_track(&library).tracktitle.as_deref(), Some("X / Y"));
    }

    #[test]
    fn test_rules_fields_match() {
        let eight = || Some("8".to_owned());
        assert_eq!(
            first_track_after("tracktitle:Track", &["replace:8"]).tracktitle,
            eight()
        );
        assert_eq!(
            first_track_after("releasedate:1990", &["replace:8"]).releasedate,
            Some(MusicDate::from_year(8))
        );
        assert_eq!(
            first_track_after("releasetype:album", &["replace:live"]).releasetype,
            "live"
        );
        assert_eq!(first_track_after("tracknumber:1", &["replace:8"]).tracknumber, eight());
        assert_eq!(
            first_track_after("tracktotal:2", &["tracktitle/replace:8"]).tracktitle,
            eight()
        );
        assert_eq!(first_track_after("discnumber:1", &["replace:8"]).discnumber, eight());
        assert_eq!(
            first_track_after("disctotal:1", &["tracktitle/replace:8"]).tracktitle,
            eight()
        );
        assert_eq!(
            first_track_after("'releasetitle:Love Blackpink'", &["replace:8"]).releasetitle,
            eight()
        );
        assert_eq!(first_track_after("genre:K-Pop", &["replace:8"]).genre, ["8", "Pop"]);
        assert_eq!(first_track_after("label:Cool", &["replace:8"]).label, ["8"]);
        assert_eq!(
            first_track_after("releaseartist:BLACKPINK", &["replace:8"])
                .releaseartists
                .main,
            [Artist::new("8")]
        );
        assert_eq!(
            first_track_after("trackartist:BLACKPINK", &["replace:8"])
                .trackartists
                .main,
            [Artist::new("8")]
        );
    }

    #[test]
    fn test_rules_fields_media() {
        let library = TestLibrary::new();
        let media = |release: &str| {
            AudioTags::from_file(&library.source_dir().join(release).join("01.m4a"))
                .unwrap()
                .media
        };
        // Write the tag with one rule, then match on it with a second rule, which reads from the
        // cache.
        execute(&library, "'releasetitle:Love Blackpink'", &["media/replace:CD"]);
        assert_eq!(media("Test Release 1").as_deref(), Some("CD"));
        // An unset tag has no tokens in the full-text index; `^$` must still match it and nothing
        // else.
        execute(&library, "media:^$", &["media/replace:Cassette"]);
        assert_eq!(media("Test Release 1").as_deref(), Some("CD"));
        assert_eq!(media("Test Release 2").as_deref(), Some("Cassette"));
        execute(&library, "media:^CD$", &["media/replace:Vinyl"]);
        assert_eq!(media("Test Release 1").as_deref(), Some("Vinyl"));
    }

    #[test]
    fn test_rules_fields_match_new_and_favorite() {
        let library = TestLibrary::new();
        let c = &library.config;
        let flags = |id: &str| {
            let release = crate::cache::get_release(c, id).unwrap().unwrap();
            (release.new, release.favorite)
        };
        // Neither release is new or a favorite.
        assert_eq!(flags("ilovecarly"), (false, false));
        assert_eq!(flags("ilovenewjeans"), (false, false));

        execute(&library, "new:false", &["replace:true"]);
        assert_eq!(flags("ilovecarly"), (true, false));
        assert_eq!(flags("ilovenewjeans"), (true, false));
        execute(&library, "new:true", &["replace:false"]);
        assert_eq!(flags("ilovecarly"), (false, false));
        assert_eq!(flags("ilovenewjeans"), (false, false));
        execute(&library, "releasetitle:Carly", &["new/replace:true"]);
        assert_eq!(flags("ilovecarly"), (true, false));
        assert_eq!(flags("ilovenewjeans"), (false, false));

        execute(&library, "favorite:false", &["replace:true"]);
        assert_eq!(flags("ilovecarly"), (true, true));
        assert_eq!(flags("ilovenewjeans"), (false, true));
        execute(&library, "favorite:true", &["replace:false"]);
        assert_eq!(flags("ilovecarly"), (true, false));
        assert_eq!(flags("ilovenewjeans"), (false, false));
        execute(&library, "releasetitle:Carly", &["favorite/replace:true"]);
        assert_eq!(flags("ilovecarly"), (true, true));
        assert_eq!(flags("ilovenewjeans"), (false, false));
    }

    #[test]
    fn test_actions() {
        let strings = |values: &[&str]| -> Vec<String> { values.iter().map(|v| (*v).to_owned()).collect() };
        // Each case is a rule and the genres of the first track after it. The track starts with the
        // genres K-Pop and Pop.
        for (matcher, action, genre) in [
            // A replacement with a delimiter is several values. Its empty values are dropped.
            ("genre:K-Pop", "replace:Hip-Hop;Rap", &["Hip-Hop", "Rap", "Pop"][..]),
            ("genre:K-Pop", "matched:/replace:Hip-Hop;;;;", &["Hip-Hop"]),
            // An action without a pattern acts on every value of the tag.
            ("genre:P", r"matched:/sed:^(.*)$:i\1", &["iK-Pop", "iPop"]),
            ("genre:K-Pop", "matched:/sed:P:B", &["K-Bop", "Bop"]),
            ("genre:K-Pop", "matched:/split:P", &["K-", "op"]),
            ("genre:^Pop$", "matched:/delete", &[]),
            // An action with the pattern of the matcher leaves the other values alone.
            ("genre:^Pop$", "delete", &["K-Pop"]),
            ("genre:^Pop$", "replace:lalala", &["K-Pop", "lalala"]),
            // An action on another tag than the matched one acts on every value.
            ("'label:A Cool Label'", "genre/replace:hi", &["hi"]),
        ] {
            assert_eq!(
                first_track_after(matcher, &[action]).genre,
                strings(genre),
                "{matcher} {action}"
            );
        }

        // The track starts with the label A Cool Label.
        for (matcher, action, label) in [
            ("label:Cool", "split:Cool", &["A", "Label"][..]),
            (
                "label:Cool",
                "add:Even Cooler Label",
                &["A Cool Label", "Even Cooler Label"],
            ),
            // A copy overwrites the values of the destination.
            ("tracktitle:Track", "label/copy:tracktitle", &["Track 1"]),
            ("tracktitle:Track", "label/copy:genre", &["K-Pop", "Pop"]),
        ] {
            assert_eq!(
                first_track_after(matcher, &[action]).label,
                strings(label),
                "{matcher} {action}"
            );
        }

        // The track starts without descriptors.
        for (action, descriptor) in [
            ("descriptor/copy:genre", &["K-Pop", "Pop"][..]),
            ("descriptor/copy:genre:sed:Pop:Rock", &["K-Rock", "Rock"]),
            // Only the source values that match the pattern of the action are copied.
            ("descriptor:^Pop$/copy:genre", &["Pop"]),
        ] {
            assert_eq!(
                first_track_after("tracktitle:Track", &[action]).descriptor,
                strings(descriptor),
                "{action}"
            );
        }

        for (action, edition) in [
            ("edition/copy:releasetitle", "I Love Blackpink"),
            ("edition/copy:releasetitle:sed:Blackpink:BLACKPINK", "I Love BLACKPINK"),
            // A copy reads the tags of the datafile too.
            ("edition/copy:new", "true"),
        ] {
            assert_eq!(
                first_track_after("tracktitle:Track", &[action]).edition.as_deref(),
                Some(edition),
                "{action}"
            );
        }

        assert_eq!(
            first_track_after("tracktitle:Track", &["sed:ack:ip"])
                .tracktitle
                .as_deref(),
            Some("Trip 1")
        );

        // Each action of a rule sees the changes of the actions before it.
        let tags = first_track_after(
            "'label:A Cool Label'",
            &[
                "replace:Jennie",
                "label:^Jennie$/replace:Jisoo",
                "label:nomatch/replace:Rose",
                "genre/replace:haha",
            ],
        );
        assert_eq!(tags.label, ["Jisoo"]);
        assert_eq!(tags.genre, ["haha"]);
    }

    #[test]
    fn test_confirmation_and_stored_rules() {
        let replace = rule("tracktitle:Track", &["replace:lalala"]);

        // A confirmed run writes the changes.
        let library = TestLibrary::new();
        let mut asked = Vec::new();
        let mut confirm = |num_changes: usize| {
            asked.push(num_changes);
            Ok(true)
        };
        let mut options = ExecuteOptions {
            confirm_yes: true,
            confirm: Some(&mut confirm),
            ..Default::default()
        };
        execute_metadata_rule(&library.config, &replace, &mut options).unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(first_track(&library).tracktitle.as_deref(), Some("lalala"));

        // The values that the rule ignores are not matched.
        let library = TestLibrary::new();
        let ignoring = Rule::parse(
            "tracktitle:rack",
            &["replace:lalala".to_owned()],
            &["'tracktitle:^Track 1$'".to_owned()],
        )
        .unwrap();
        execute_metadata_rule(&library.config, &ignoring, &mut ExecuteOptions::default()).unwrap();
        assert_eq!(
            titles(&library, "Test Release 1"),
            [Some("Track 1".to_owned()), Some("lalala".to_owned())]
        );

        // The rules of the configuration run without a confirmation.
        let library = TestLibrary::new();
        let mut c = library.config.clone();
        c.stored_metadata_rules = vec![replace];
        execute_stored_metadata_rules(&c, &mut ExecuteOptions::default()).unwrap();
        assert_eq!(first_track(&library).tracktitle.as_deref(), Some("lalala"));
    }

    /// The titles of the tracks of the first release and of the first track of the second.
    fn three_titles(library: &TestLibrary) -> Vec<String> {
        [
            "Test Release 1/01.m4a",
            "Test Release 1/02.m4a",
            "Test Release 2/01.m4a",
        ]
        .iter()
        .map(|path| {
            AudioTags::from_file(&library.source_dir().join(path))
                .unwrap()
                .tracktitle
                .unwrap()
        })
        .collect()
    }

    #[test]
    fn test_rules_execution_boolean_expression() {
        let library = TestLibrary::new();
        let run = |matcher: &str, value: &str, ignore: &[&str]| -> Vec<String> {
            let ignore: Vec<String> = ignore.iter().map(|i| (*i).to_owned()).collect();
            let rule = Rule::parse(matcher, &[format!("tracktitle/replace:{value}")], &ignore).unwrap();
            execute_metadata_rule(&library.config, &rule, &mut ExecuteOptions::default()).unwrap();
            three_titles(&library)
        };
        assert_eq!(three_titles(&library), ["Track 1", "Track 2", "Track 1"]);

        // Both sides of an `and` must match. A release tag and a track tag can be combined.
        assert_eq!(
            run("'tracktitle:^Track 1$' and releaseartist:BLACKPINK", "a", &[]),
            ["a", "Track 2", "Track 1"]
        );
        assert_eq!(
            run("tracktitle:^a$ and releaseartist:lalala", "x", &[]),
            ["a", "Track 2", "Track 1"]
        );
        // Either side of an `or` may match.
        assert_eq!(
            run("tracktitle:^a$ or 'tracktitle:^Track 2$'", "b", &[]),
            ["b", "b", "Track 1"]
        );
        // A `not` matches the tracks that its matcher does not match, which the fast search cannot
        // find by searching for the matcher.
        assert_eq!(
            run("not releaseartist:BLACKPINK and tracktitle:Track", "c", &[]),
            ["b", "b", "c"]
        );
        assert_eq!(run("not (tracktitle:^b$ or tracktitle:^c$)", "x", &[]), ["b", "b", "c"]);
        assert_eq!(run("not not tracktitle:^c$", "d", &[]), ["b", "b", "d"]);
        assert_eq!(run("tracktitle:b and not tracknumber:^1$", "e", &[]), ["b", "e", "d"]);
        // `and` binds tighter than `or`, unless parentheses say otherwise.
        assert_eq!(
            run("tracktitle:^d$ or tracktitle:^b$ and tracktitle:^e$", "f", &[]),
            ["b", "e", "f"]
        );
        assert_eq!(
            run(
                "(tracktitle:^f$ or tracktitle:^b$) and tracknumber:^1$ and releaseartist:BLACK",
                "g",
                &[]
            ),
            ["g", "e", "f"]
        );
        // Quoted operators and parentheses are part of the pattern.
        assert_eq!(run("tracktitle:^g$", "not (and) or", &[]), ["not (and) or", "e", "f"]);
        assert_eq!(
            run("'tracktitle:not (and) or' or tracktitle:lalala", "h", &[]),
            ["h", "e", "f"]
        );
        // Ignore matchers are expressions too.
        assert_eq!(
            run("tracktitle:^", "i", &["tracktitle:^h$ or tracktitle:^e$"]),
            ["h", "e", "i"]
        );
        assert_eq!(run("tracktitle:^", "j", &["not tracktitle:^h$"]), ["j", "e", "i"]);
    }

    #[test]
    fn test_rules_execution_boolean_expression_with_collections() {
        let library = TestLibrary::new();
        let c = &library.config;
        crate::collages::create_collage(c, "Road Trip").unwrap();
        crate::playlists::create_playlist(c, "Gym").unwrap();
        let track1 = first_track(&library);
        crate::collages::add_release_to_collage(c, "Road Trip", track1.release_id.as_deref().unwrap()).unwrap();
        crate::playlists::add_track_to_playlist(c, "Gym", track1.id.as_deref().unwrap()).unwrap();

        execute(&library, "collage:Road and not playlist:Gym", &["tracktitle/replace:a"]);
        assert_eq!(three_titles(&library), ["Track 1", "a", "Track 1"]);
        execute(&library, "not collage:Road or playlist:Gym", &["tracktitle/replace:b"]);
        assert_eq!(three_titles(&library), ["b", "a", "b"]);
    }

    #[test]
    fn test_artist_matcher_on_trackartist_only() {
        let library = TestLibrary::new();
        let mut tags = first_track(&library);
        tags.trackartists.main = vec![Artist::new("BIGBANG & 2NE1")];
        tags.releaseartists.main = vec![Artist::new("BIGBANG"), Artist::new("2NE1")];
        tags.flush(false, true).unwrap();
        update_cache(&library.config, false, false).unwrap();

        execute(&library, "'artist: & '", &["split: & "]);
        assert_eq!(
            first_track(&library).trackartists.main,
            [Artist::new("BIGBANG"), Artist::new("2NE1")]
        );
    }

    #[test]
    fn test_release_actions() {
        let both = |library: &TestLibrary| library.tags("Test Release 1");

        // Only the second track matches, but the genre is a release tag, so the whole release is
        // updated, while the track tag action only applies to the matched track.
        let library = TestLibrary::new();
        execute(
            &library,
            "'tracktitle:^Track 2$'",
            &["genre/replace:lalala", "tracktitle/replace:hahaha"],
        );
        let tags = both(&library);
        assert_eq!(tags[0].genre, ["lalala"]);
        assert_eq!(tags[1].genre, ["lalala"]);
        assert_eq!(tags[0].tracktitle.as_deref(), Some("Track 1"));
        assert_eq!(tags[1].tracktitle.as_deref(), Some("hahaha"));
        let release = crate::cache::get_release(&library.config, tags[0].release_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(release.genres, ["lalala"]);

        // So is a release tag action that runs on a single track.
        let library = TestLibrary::new();
        let second = both(&library).remove(1);
        crate::tracks::run_actions_on_track(
            &library.config,
            second.id.as_deref().unwrap(),
            &[Action::parse("releasetitle/replace:lalala", None, None).unwrap()],
            &mut ExecuteOptions::default(),
        )
        .unwrap();
        for tags in both(&library) {
            assert_eq!(tags.releasetitle.as_deref(), Some("lalala"));
        }
        let release = crate::cache::get_release(&library.config, second.release_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(release.releasetitle, "lalala");

        // A copy of a track tag to a release tag reads the first matched track.
        let library = TestLibrary::new();
        execute(&library, "'tracktitle:^Track 2$'", &["releasetitle/copy:tracktitle"]);
        for tags in both(&library) {
            assert_eq!(tags.releasetitle.as_deref(), Some("Track 2"));
        }

        // Actions run in order, so a copy reads the release title that the action before it set.
        let library = TestLibrary::new();
        execute(
            &library,
            "tracknumber:^2$",
            &["releasetitle/replace:lalala", "tracktitle/copy:releasetitle"],
        );
        assert_eq!(
            titles(&library, "Test Release 1"),
            [Some("Track 1".to_owned()), Some("lalala".to_owned())]
        );

        // The source of a copy can also be one of its destinations. The track artist is copied from
        // the release artist as it was before the action, not from the one that the action wrote.
        let library = TestLibrary::new();
        execute(
            &library,
            "artist:^BLACKPINK$",
            &["copy:releaseartist[main]:sed:BLACKPINK:BLACKPINK2"],
        );
        for tags in both(&library) {
            assert_eq!(tags.releaseartists.main, [Artist::new("BLACKPINK2")]);
            assert_eq!(tags.trackartists.main, [Artist::new("BLACKPINK2")]);
        }
    }

    #[test]
    fn test_release_tags_are_read_from_first_track() {
        let library = TestLibrary::new();
        // Make the second track disagree with the release on a release tag, behind the back of the
        // cache.
        let mut second = library.tags("Test Release 1").remove(1);
        second.label = vec!["Stray Label".to_owned()];
        second.flush(false, true).unwrap();

        // A release tag action that does not change the release leaves the stray value alone.
        execute(
            &library,
            "'releasetitle:^I Love Blackpink$'",
            &["label/add:A Cool Label"],
        );
        assert_eq!(library.tags("Test Release 1")[1].label, ["Stray Label"]);

        // The release matches on its own value with all of its tracks, and a changed release tag is
        // computed from the value of the release and written to every track.
        execute(
            &library,
            "'label:^A Cool Label$'",
            &["label/add:Another Label", "tracktitle/replace:lalala"],
        );
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.label, ["A Cool Label", "Another Label"]);
            assert_eq!(tags.tracktitle.as_deref(), Some("lalala"));
        }
    }

    #[test]
    fn test_release_changes_are_displayed_once_per_release() {
        let library = TestLibrary::new();
        let mut displayed = Vec::new();
        let mut preview = |c: &Config, plan: &MetadataMutationPlan| {
            for (path, changes) in plan.describe(c) {
                let tags: Vec<String> = changes.iter().map(|(tag, _, _)| tag.to_string()).collect();
                displayed.push((path, tags));
            }
            Ok(())
        };
        let mut options = ExecuteOptions {
            dry_run: true,
            preview: Some(&mut preview),
            ..Default::default()
        };
        execute_metadata_rule(
            &library.config,
            &rule(
                "'releasetitle:^I Love Blackpink$'",
                &["genre/add:lalala", "new/replace:false"],
            ),
            &mut options,
        )
        .unwrap();
        assert_eq!(
            displayed,
            [("Test Release 1".to_owned(), vec!["genre".to_owned(), "new".to_owned()])]
        );
    }

    #[test]
    fn test_ignore_values_on_another_tag() {
        let library = TestLibrary::new();
        let rule = Rule::parse(
            "tracktitle:rack",
            &["replace:lalala".to_owned()],
            &["'releasetitle:^I Love Blackpink$'".to_owned()],
        )
        .unwrap();
        execute_metadata_rule(&library.config, &rule, &mut ExecuteOptions::default()).unwrap();
        assert_eq!(three_titles(&library), ["Track 1", "Track 2", "lalala"]);
    }

    #[test]
    fn test_disctotal_matches_on_cached_count() {
        let library = TestLibrary::new();
        // The first track has a stale embedded disc total, but the release has two discs.
        let mut tags = library.tags("Test Release 1");
        tags[0].disctotal = Some(1);
        tags[0].flush(false, true).unwrap();
        tags[1].discnumber = Some("2".to_owned());
        tags[1].flush(false, true).unwrap();
        update_cache(&library.config, false, false).unwrap();

        execute(&library, "disctotal:^2$", &["tracktitle/replace:lalala"]);
        assert_eq!(three_titles(&library), ["lalala", "lalala", "Track 1"]);
    }

    /// The number of matched tracks above which the rules engine filters the matches with the read
    /// cache before it reads their tags.
    const READ_CACHE_FILTER_THRESHOLD: usize = 400;

    /// Add a release of enough tracks for a broad match to take the read cache path. The cache is
    /// not updated.
    fn add_big_release(library: &TestLibrary) -> PathBuf {
        let big_release = library.source_dir().join("Big Release");
        std::fs::create_dir(&big_release).unwrap();
        let source = crate::testing::testdata().join("Tagger/track5.opus.ogg");
        for i in 0..READ_CACHE_FILTER_THRESHOLD {
            std::fs::copy(&source, big_release.join(format!("{i:03}.opus"))).unwrap();
        }
        big_release
    }

    #[test]
    fn test_rules_execution_on_broad_match_writes_only_changes() {
        let library = TestLibrary::new();
        let big_release = add_big_release(&library);
        // The cache deduplicates genres, so this duplicate is only visible in the tags.
        let mut tags = first_track(&library);
        tags.genre = vec!["K-Pop".to_owned(), "K-Pop".to_owned(), "Pop".to_owned()];
        tags.flush(false, true).unwrap();
        update_cache(&library.config, false, false).unwrap();
        let big_tags = AudioTags::from_file(&big_release.join("000.opus")).unwrap();

        // Only Test Release 2 has the genre: it is rewritten, and every other track is left alone.
        execute(&library, "label:Cool", &["genre:^Dream Pop$/replace:Shoegaze"]);
        for tags in library.tags("Test Release 2") {
            assert_eq!(tags.genre, ["Pop", "Shoegaze"]);
        }
        assert_eq!(first_track(&library).genre, ["K-Pop", "K-Pop", "Pop"]);
        assert_eq!(AudioTags::from_file(&big_release.join("000.opus")).unwrap(), big_tags);

        // The cached genres are unchanged by this action, yet the write still deduplicates the
        // tags.
        execute(&library, "label:Cool", &["genre:^K-Pop$/replace:K-Pop"]);
        assert_eq!(first_track(&library).genre, ["K-Pop", "Pop"]);
        assert_eq!(AudioTags::from_file(&big_release.join("000.opus")).unwrap(), big_tags);
    }

    #[test]
    fn test_collage_and_playlist_matchers() {
        let library = TestLibrary::new();
        let c = &library.config;
        let genres =
            |release: &str| -> Vec<Vec<String>> { library.tags(release).into_iter().map(|t| t.genre).collect() };
        let run = |matcher: &str, action: &str, ignore: &[&str]| {
            let ignore: Vec<String> = ignore.iter().map(|i| (*i).to_owned()).collect();
            let rule = Rule::parse(matcher, &[action.to_owned()], &ignore).unwrap();
            execute_metadata_rule(c, &rule, &mut ExecuteOptions::default()).unwrap();
        };
        let title = |title: &str| Some(title.to_owned());

        crate::collages::create_collage(c, "Road Trip").unwrap();
        crate::playlists::create_playlist(c, "Gym").unwrap();
        let track1 = first_track(&library);
        let release_id = track1.release_id.as_deref().unwrap();
        crate::collages::add_release_to_collage(c, "Road Trip", release_id).unwrap();
        crate::playlists::add_track_to_playlist(c, "Gym", track1.id.as_deref().unwrap()).unwrap();

        // A collage matches all tracks of its releases.
        let other_genres = genres("Test Release 2");
        run("'collage:^Road Trip$'", "genre/replace:Driving", &[]);
        assert_eq!(genres("Test Release 1"), [["Driving"], ["Driving"]]);
        assert_eq!(genres("Test Release 2"), other_genres);
        // A playlist only matches its tracks.
        run("playlist:gym:i", "tracktitle/replace:Lift", &[]);
        assert_eq!(titles(&library, "Test Release 1"), [title("Lift"), title("Track 2")]);
        // And both can be ignored.
        run("genre:^Driving$", "tracktitle/replace:x", &["collage:Road"]);
        assert_eq!(titles(&library, "Test Release 1"), [title("Lift"), title("Track 2")]);
        run("genre:^Driving$", "tracktitle/replace:x", &["playlist:Gym"]);
        assert_eq!(titles(&library, "Test Release 1"), [title("Lift"), title("x")]);
        // Changes to a collage take effect immediately.
        crate::collages::remove_release_from_collage(c, "Road Trip", release_id).unwrap();
        run("'collage:^Road Trip$'", "genre/replace:Pop", &[]);
        assert_eq!(genres("Test Release 1"), [["Driving"], ["Driving"]]);
    }

    /// Run a rule that sets the track number to `value`, and return the tracks of the three test
    /// releases that it was set on.
    fn run_and_list_changed_tracks(library: &TestLibrary, matcher: &str, value: &str) -> Vec<String> {
        execute(library, matcher, &[&format!("tracknumber/replace:{value}")]);
        let mut changed = Vec::new();
        for release in ["Test Release 1", "Test Release 2", "Test Release 3"] {
            for tags in library.tags(release) {
                if tags.tracknumber.as_deref() == Some(value) {
                    let name = tags.path.file_name().unwrap().to_string_lossy();
                    changed.push(format!("{release}/{name}"));
                }
            }
        }
        changed
    }

    #[test]
    fn test_rules_execution_negated_matcher_on_missing_tags() {
        let library = TestLibrary::new();
        let c = &library.config;
        // Test Release 1 has no genres, and its first track has no title. The cache stores a
        // missing title as `Unknown Title`, but the rule engine matches on the tags, where the
        // title is empty.
        for (i, mut tags) in library.tags("Test Release 1").into_iter().enumerate() {
            if i == 0 {
                tags.tracktitle = None;
            }
            tags.genre = vec![];
            tags.flush(false, true).unwrap();
        }
        update_cache(c, false, false).unwrap();
        assert!(
            list_tracks(c, None)
                .unwrap()
                .iter()
                .any(|t| t.tracktitle == "Unknown Title")
        );

        let (r1t1, r1t2) = ("Test Release 1/01.m4a", "Test Release 1/02.m4a");
        let (r2t1, r2t2) = ("Test Release 2/01.m4a", "Test Release 2/02.m4a");
        let (r3t1, r3t2) = ("Test Release 3/01.m4a", "Test Release 3/02.m4a");
        let all = vec![r1t1, r1t2, r2t1, r2t2, r3t1, r3t2];
        let titled = vec![r1t2, r2t1, r2t2, r3t1, r3t2];
        let cases: Vec<(&str, Vec<&str>)> = vec![
            // A missing title is not matched by a pattern, so it is matched by the negated pattern.
            ("not tracktitle:Track", vec![r1t1]),
            ("not not tracktitle:Track", titled.clone()),
            // The missing title is not `Unknown Title`: that is only how the cache stores it.
            ("'tracktitle:^Unknown Title$'", vec![]),
            ("not 'tracktitle:^Unknown Title$'", all.clone()),
            ("not 'tracktitle:^Unknown Title$' and not tracktitle:Track", vec![r1t1]),
            // A missing title is an empty title.
            ("tracktitle:^$", vec![r1t1]),
            ("not tracktitle:^$", titled),
            ("not not tracktitle:^$", vec![r1t1]),
            // A tag with no values has no value that matches a pattern, not even the empty pattern.
            ("not genre:^Pop$", vec![r1t1, r1t2, r3t1, r3t2]),
            ("not genre:Pop", vec![r1t1, r1t2]),
            ("genre:^$", vec![]),
            ("not genre:^$", all),
            // De Morgan holds for missing tags too.
            ("not (tracktitle:Track or genre:^K-Pop$)", vec![r1t1]),
            ("not tracktitle:Track and not genre:^K-Pop$", vec![r1t1]),
            ("not (tracktitle:Track and genre:Pop)", vec![r1t1, r1t2]),
            ("not tracktitle:Track or not genre:Pop", vec![r1t1, r1t2]),
            // A positive matcher next to the negated one does not change what the negated one
            // matches.
            (
                "not 'tracktitle:^Unknown Title$' and releasetitle:Blackpink",
                vec![r1t1, r1t2],
            ),
            ("releasetitle:Carly or not tracktitle:Track", vec![r1t1, r2t1, r2t2]),
        ];
        for (i, (matcher, expected)) in cases.iter().enumerate() {
            let value = (101 + i).to_string();
            assert_eq!(
                &run_and_list_changed_tracks(&library, matcher, &value),
                expected,
                "{matcher}"
            );
        }

        // A negated matcher matches every track in the fast search, so with a library that is large
        // enough, the matches are filtered with the read cache. The results are the same, since the
        // cached values of the missing tags are not trusted. The tracks of the big release are
        // excluded by their release title, and none of them are written to.
        let big_release = add_big_release(&library);
        update_cache(c, false, false).unwrap();
        let read_big_tags = || -> Vec<AudioTags> {
            [0, READ_CACHE_FILTER_THRESHOLD - 1]
                .iter()
                .map(|i| AudioTags::from_file(&big_release.join(format!("{i:03}.opus"))).unwrap())
                .collect()
        };
        let big_tags = read_big_tags();
        for (i, (matcher, expected)) in cases.iter().enumerate() {
            let value = (201 + i).to_string();
            let matcher = format!("({matcher}) and not 'releasetitle:^A Cool Album$'");
            assert_eq!(
                &run_and_list_changed_tracks(&library, &matcher, &value),
                expected,
                "{matcher}"
            );
        }
        assert_eq!(read_big_tags(), big_tags);
    }

    #[test]
    fn test_rules_execution_de_morgan_and_double_negation() {
        let library = TestLibrary::new();
        let c = &library.config;
        let (r1t1, r1t2) = ("Test Release 1/01.m4a", "Test Release 1/02.m4a");
        let (r2t1, r2t2) = ("Test Release 2/01.m4a", "Test Release 2/02.m4a");
        let (r3t1, r3t2) = ("Test Release 3/01.m4a", "Test Release 3/02.m4a");
        let everything = vec![r1t1, r1t2, r2t1, r2t2, r3t1, r3t2];
        let (a, b) = ("'tracktitle:^Track 1$'", "releaseartist:BLACKPINK");
        let cases: Vec<(String, Vec<&str>)> = vec![
            (format!("not ({a} and {b})"), vec![r1t2, r2t1, r2t2, r3t1, r3t2]),
            (format!("not {a} or not {b}"), vec![r1t2, r2t1, r2t2, r3t1, r3t2]),
            (format!("not ({a} or {b})"), vec![r2t2, r3t2]),
            (format!("not {a} and not {b}"), vec![r2t2, r3t2]),
            (format!("not (not {a} or not {b})"), vec![r1t1]),
            (format!("not (not {a} and not {b})"), vec![r1t1, r1t2, r2t1, r3t1]),
            (format!("not ({a} and not {b})"), vec![r1t1, r1t2, r2t2, r3t2]),
            (format!("not not {a}"), vec![r1t1, r2t1, r3t1]),
            (format!("not not not {a}"), vec![r1t2, r2t2, r3t2]),
            (format!("not not ({a} and {b})"), vec![r1t1]),
            (format!("not (not not {a} or {b})"), vec![r2t2, r3t2]),
            // A contradiction matches nothing and a tautology matches everything.
            (format!("{a} and not {a}"), vec![]),
            (format!("{a} or not {a}"), everything.clone()),
            (format!("not ({a} or not {a})"), vec![]),
        ];
        for (i, (matcher, expected)) in cases.iter().enumerate() {
            let value = (101 + i).to_string();
            assert_eq!(
                &run_and_list_changed_tracks(&library, matcher, &value),
                expected,
                "{matcher}"
            );
            update_cache(c, false, false).unwrap();
        }

        // A matcher that is negated twice matches what the matcher does.
        let matched = |matcher: &str| -> Vec<String> {
            let matcher = crate::rule_parser::Matcher::parse(matcher, "matcher").unwrap();
            let mut paths: Vec<String> = crate::tracks::find_tracks_matching_rule(c, &matcher, None)
                .unwrap()
                .iter()
                .map(|t| {
                    t.source_path
                        .strip_prefix(library.source_dir())
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            paths.sort();
            paths
        };
        assert_eq!(matched(b), [r1t1, r1t2]);
        assert_eq!(matched(&format!("not {b}")), [r2t1, r2t2, r3t1, r3t2]);
        assert_eq!(matched(&format!("not not {b}")), [r1t1, r1t2]);
        assert_eq!(matched(&format!("not not not {b}")), [r2t1, r2t2, r3t1, r3t2]);
        assert_eq!(matched(&format!("not ({b} and releasetitle:Carly)")), everything);
        assert_eq!(matched(&format!("not ({b} or releasetitle:Carly)")), [r3t1, r3t2]);
        assert_eq!(
            matched(&format!("not (not {b} or not releasetitle:Blackpink)")),
            [r1t1, r1t2]
        );
        assert_eq!(
            matched(&format!("not (not {b} and not releasetitle:Carly)")),
            [r1t1, r1t2, r2t1, r2t2]
        );
        assert_eq!(matched(&format!("not {b} and releasetitle:Carly")), [r2t1, r2t2]);
        assert_eq!(
            matched(&format!("not {b} or releasetitle:Carly")),
            [r2t1, r2t2, r3t1, r3t2]
        );
    }

    #[test]
    fn test_run_stored_rules_boolean_expression() {
        let library = TestLibrary::new();
        let mut c = library.config.clone();
        c.stored_metadata_rules = vec![
            rule(
                "(releaseartist:BLACKPINK or releaseartist:NewJeans)\nand not 'tracktitle:^Track 2$'\n",
                &["tracktitle/replace:first"],
            ),
            // The rules run in order: this one matches the tracks that the first rule left alone.
            Rule::parse(
                "not tracktitle:^first$",
                &["tracktitle/replace:second".to_owned()],
                &["releasetitle:Carly and tracknumber:^1$".to_owned()],
            )
            .unwrap(),
        ];
        execute_stored_metadata_rules(&c, &mut ExecuteOptions::default()).unwrap();
        let titles: Vec<String> = ["Test Release 1", "Test Release 2", "Test Release 3"]
            .iter()
            .flat_map(|release| library.tags(release))
            .map(|tags| tags.tracktitle.unwrap())
            .collect();
        assert_eq!(titles, ["first", "second", "Track 1", "second", "first", "second"]);
    }

    fn date(year: i32, month: Option<u8>, day: Option<u8>) -> MusicDateOrRange {
        MusicDateOrRange::Date(MusicDate::new(year, month, day))
    }

    fn years(start: i32, end: i32) -> MusicDateOrRange {
        MusicDateOrRange::Range(MusicDateRange {
            start: MusicDate::new(start, None, None),
            end: MusicDate::new(end, None, None),
        })
    }

    /// The directory names of the releases that the matcher matches.
    fn matched_releases(library: &TestLibrary, matcher: &str) -> Vec<String> {
        let matcher = crate::rule_parser::Matcher::parse(matcher, "matcher").unwrap();
        let mut names: Vec<String> = crate::releases::find_releases_matching_rule(&library.config, &matcher, false)
            .unwrap()
            .iter()
            .map(|r| r.source_path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Walk a date tag that accepts a range through the actions that both such tags share. The
    /// range of years `first`-`last` is set, and its end is changed to `moved`. The release ends
    /// with the date `first`-03-01.
    fn check_date_range_rules(
        library: &TestLibrary,
        tag: &str,
        read: fn(&AudioTags) -> Option<MusicDateOrRange>,
        cached: fn(&crate::cache::Release) -> Option<MusicDateOrRange>,
        (first, last, moved): (i32, i32, i32),
    ) {
        let dates =
            |release: &str| -> Vec<Option<MusicDateOrRange>> { library.tags(release).iter().map(read).collect() };
        let matched = |pattern: &str| matched_releases(library, &format!("{tag}:{pattern}"));
        let span = years(first, last);

        // A replace action writes a range to every track of the matched release, and to no other
        // release.
        execute(
            library,
            "releasetitle:Blackpink",
            &[&format!("{tag}/replace:{first}-{last}")],
        );
        assert_eq!(dates("Test Release 1"), [Some(span.clone()), Some(span.clone())]);
        assert_eq!(dates("Test Release 2"), [None, None]);
        let release = list_releases(&library.config, None, false)
            .unwrap()
            .into_iter()
            .find(|r| r.source_path.ends_with("Test Release 1"))
            .unwrap();
        assert_eq!(cached(&release), Some(span));

        // A matcher sees the range in its string format, so both years and the whole range match.
        for pattern in [
            format!("{first}"),
            format!("{last}"),
            format!("^{first}"),
            format!("{last}$"),
            format!("^{first}-{last}$"),
        ] {
            assert_eq!(matched(&pattern), ["Test Release 1"], "{pattern}");
        }
        for pattern in [format!("^{last}"), format!("^{first}$"), format!("{}", first + 2)] {
            assert!(matched(&pattern).is_empty(), "{pattern}");
        }

        // A sed action edits the string format of the range.
        execute(
            library,
            &format!("{tag}:^{first}-{last}$"),
            &[&format!("{tag}/sed:{last}$:{moved}")],
        );
        let span = Some(years(first, moved));
        assert_eq!(dates("Test Release 1"), [span.clone(), span]);

        // Full dates are separated by a slash, which is the action delimiter and so is doubled.
        execute(
            library,
            &format!("{tag}:^{first}-{moved}$"),
            &[&format!("{tag}/replace:{first}-03-01//{moved}-12-22")],
        );
        let span = Some(MusicDateOrRange::Range(MusicDateRange {
            start: MusicDate::new(first, Some(3), Some(1)),
            end: MusicDate::new(moved, Some(12), Some(22)),
        }));
        assert_eq!(dates("Test Release 1"), [span.clone(), span]);
        assert_eq!(matched(&format!("^{first}-03-01//{moved}-12-22$")), ["Test Release 1"]);

        // A sed action can collapse the range into a single date.
        execute(
            library,
            &format!("{tag}:^{first}-03-01"),
            &[&format!("{tag}/sed://.*$:")],
        );
        let single = Some(date(first, Some(3), Some(1)));
        assert_eq!(dates("Test Release 1"), [single.clone(), single]);
    }

    #[test]
    fn test_rules_compositiondate_range() {
        let library = TestLibrary::new();
        check_date_range_rules(
            &library,
            "compositiondate",
            |tags| tags.compositiondate.clone(),
            |release| release.compositiondate.clone(),
            (1804, 1808, 1810),
        );
        let span = Some(years(1804, 1808));

        // The other dates do not accept a range.
        execute(
            &library,
            "releasetitle:Blackpink",
            &["originaldate/replace:1804-1808", "compositiondate/replace:1804-1808"],
        );
        let tags = library.tags("Test Release 1");
        assert_eq!(tags[0].compositiondate, span);
        assert_eq!(tags[1].compositiondate, span);
        assert_eq!(tags[0].originaldate, None);
        execute(
            &library,
            "releasetitle:Blackpink",
            &[
                "originaldate/replace:1804-03-01//1808",
                "releasedate/replace:1804-03-01//1808",
            ],
        );
        let tags = first_track(&library);
        assert_eq!(tags.originaldate, None);
        assert_eq!(tags.releasedate, None);

        // A delete action clears the range.
        execute(&library, "compositiondate:^1804-1808$", &["compositiondate/delete"]);
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.compositiondate, None);
        }
        assert!(matched_releases(&library, "compositiondate:1804").is_empty());
    }

    #[test]
    fn test_rules_recordingdate() {
        let library = TestLibrary::new();
        check_date_range_rules(
            &library,
            "recordingdate",
            |tags| tags.recordingdate.clone(),
            |release| release.recordingdate.clone(),
            (1955, 1959, 1961),
        );
        let span = Some(years(1955, 1959));

        // The recording date and the composition date are matched and modified separately.
        execute(
            &library,
            "releasetitle:Blackpink",
            &["recordingdate/replace:1955-1959", "compositiondate/replace:1741"],
        );
        let tags = library.tags("Test Release 1");
        assert_eq!(tags[0].recordingdate, span);
        assert_eq!(tags[1].recordingdate, span);
        assert_eq!(tags[0].compositiondate, Some(date(1741, None, None)));
        assert!(matched_releases(&library, "recordingdate:1741").is_empty());
        assert!(matched_releases(&library, "compositiondate:1955").is_empty());
        assert_eq!(
            matched_releases(&library, "compositiondate:1741 and recordingdate:^1955-1959$"),
            ["Test Release 1"]
        );

        // A delete action clears the range.
        execute(&library, "recordingdate:^1955-1959$", &["recordingdate/delete"]);
        for tags in library.tags("Test Release 1") {
            assert_eq!(tags.recordingdate, None);
        }
        assert!(matched_releases(&library, "recordingdate:1955").is_empty());
        assert_eq!(first_track(&library).compositiondate, Some(date(1741, None, None)));
    }

    type CacheRow = Vec<(String, rusqlite::types::Value)>;

    /// Read every row of the cache, apart from the metahashes: the metahash of a row that is
    /// updated hashes the metahash that the row had, so it differs between a cache and its rebuild.
    fn dump_cache(c: &Config) -> Vec<(String, Vec<CacheRow>)> {
        let conn = crate::cache::connect(c).unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|name| name.unwrap())
            .filter(|name: &String| !name.starts_with("rules_engine_fts_") && !name.starts_with('_'))
            .collect();
        tables
            .into_iter()
            .map(|table| {
                let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
                let columns: Vec<String> = stmt.column_names().map(str::to_owned).collect();
                let mut rows: Vec<CacheRow> = stmt
                    .query_map([], |row| {
                        let mut values = Vec::new();
                        for (i, column) in columns.iter().enumerate() {
                            if column != "metahash" {
                                values.push((column.clone(), row.get(i)?));
                            }
                        }
                        Ok(values)
                    })
                    .unwrap()
                    .map(|row| row.unwrap())
                    .collect();
                rows.sort_by_key(|row| format!("{row:?}"));
                (table, rows)
            })
            .collect()
    }

    /// The cache which a rule execution leaves behind, which takes the tags that the rule wrote
    /// without reading the files, is the cache that a scan of the files builds.
    #[test]
    fn test_rules_write_through_cache_matches_scan() {
        let library = TestLibrary::new();
        let c = &library.config;
        // Add a release with every supported filetype, and collect its tracks in a playlist.
        crate::testing::copy_dir(
            &crate::testing::testdata().join("Tagger"),
            &library.source_dir().join("Tagger"),
        );
        update_cache(c, false, false).unwrap();
        crate::playlists::create_playlist(c, "Rules").unwrap();
        for track in list_tracks(c, None).unwrap() {
            crate::playlists::add_track_to_playlist(c, "Rules", &track.id).unwrap();
        }
        let before = dump_cache(c);

        // Track tags, release tags, and tags that change the totals and the datafile.
        execute(&library, "tracktitle:Track", &["tracktitle/sed:Track:Song"]);
        execute(
            &library,
            "releasetitle:o",
            &["genre/add:New Genre", "releaseartist/replace:Them;Us"],
        );
        execute(
            &library,
            "tracknumber:^1$",
            &["discnumber/replace:2", "trackartist/add:Guest"],
        );
        execute(&library, "tracktitle:Song", &["new/replace:false", "label/delete"]);
        let written = dump_cache(c);
        assert_ne!(written, before);
        let tracks = &written.iter().find(|(table, _)| table == "tracks").unwrap().1;
        let song = ("title".to_owned(), rusqlite::types::Value::Text("Song 1".to_owned()));
        assert!(tracks.iter().any(|row| row.contains(&song)));

        // A scan finds nothing to do: the mtimes that the cache took from the writes are those of
        // the files.
        update_cache(c, false, false).unwrap();
        assert_eq!(dump_cache(c), written);
        // And a scan that reads every file again builds the same cache.
        update_cache(c, true, false).unwrap();
        assert_eq!(dump_cache(c), written);

        // Including the search index: the rules find the tracks by their new tags only.
        let found = |matcher: &str| -> usize {
            let matcher = crate::rule_parser::Matcher::parse(matcher, "matcher").unwrap();
            crate::tracks::find_tracks_matching_rule(c, &matcher, None)
                .unwrap()
                .len()
        };
        assert!(found("tracktitle:Song") > 0);
        assert_eq!(found("tracktitle:Track"), 0);
        assert_eq!(found("\"genre:New Genre\""), tracks.len());
    }
}
