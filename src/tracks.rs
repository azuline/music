//! The tracks module provides functions for interacting with tracks.

use std::collections::HashSet;
use std::fmt;

use crate::audiotags::AudioTags;
use crate::cache::{CaseVariantEntity, Track, TrackFilter, filter_tracks, get_track, list_case_variants, list_tracks};
use crate::common::uniq;
use crate::config::Config;
use crate::rule_parser::{ALL_TAGS, Action, Matcher, MatcherExpression, Pattern, Tag};
use crate::rules::{
    ExecuteOptions, RulesError, execute_metadata_actions, fast_search_for_matching_tracks,
    filter_track_false_positives_using_read_cache,
};

#[derive(Debug)]
pub enum TracksError {
    TrackDoesNotExist(String),
    Rules(RulesError),
}

impl fmt::Display for TracksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrackDoesNotExist(m) => f.write_str(m),
            Self::Rules(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for TracksError {}

impl<E: Into<RulesError>> From<E> for TracksError {
    fn from(e: E) -> Self {
        Self::Rules(e.into())
    }
}

type Result<T> = std::result::Result<T, TracksError>;

/// The tags that a tag name or an alias such as `artist` stands for.
pub(crate) fn tags_of_alias(name: &str) -> &'static [Tag] {
    ALL_TAGS
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(&[], |(_, tags)| tags.as_slice())
}

/// Whether the pattern matches the whole value, has a needle, and has the given case sensitivity.
pub(crate) fn is_exact_pattern(pattern: &Pattern, case_insensitive: bool) -> bool {
    pattern.strict_start
        && pattern.strict_end
        && !pattern.needle.is_empty()
        && pattern.case_insensitive == case_insensitive
}

/// Expand an exact case insensitive matcher into one case sensitive matcher per capitalization.
/// Exact matchers on artists, genres, and labels also match through aliases and child genres, which
/// only the case sensitive cache filters support. Returns an empty list if there is nothing to
/// expand.
pub fn expand_case_insensitive_matcher(c: &Config, matcher: &Matcher) -> std::result::Result<Vec<Matcher>, RulesError> {
    if !is_exact_pattern(&matcher.pattern, true) {
        return Ok(vec![]);
    }
    let tags = matcher.tags.as_slice();
    let entity = if ["artist", "trackartist", "releaseartist"]
        .iter()
        .any(|alias| tags == tags_of_alias(alias))
    {
        CaseVariantEntity::Artist
    } else if tags == [Tag::Genre] {
        CaseVariantEntity::Genre
    } else if tags == [Tag::Label] {
        CaseVariantEntity::Label
    } else {
        return Ok(vec![]);
    };
    Ok(list_case_variants(c, entity, &matcher.pattern.needle)?
        .into_iter()
        .map(|needle| Matcher {
            tags: matcher.tags.clone(),
            pattern: Pattern {
                needle,
                strict_start: true,
                strict_end: true,
                case_insensitive: false,
            },
        })
        .collect())
}

/// Find the tracks that match. Leave `track_ids` as None to search all tracks.
pub fn find_tracks_matching_rule(
    c: &Config,
    matcher: &MatcherExpression,
    track_ids: Option<&[String]>,
) -> std::result::Result<Vec<Track>, RulesError> {
    let MatcherExpression::Matcher(matcher) = matcher else {
        let found: Vec<String> = find_track_ids_matching_expression(c, matcher, track_ids)?
            .into_iter()
            .collect();
        return Ok(list_tracks(c, Some(&found))?);
    };

    // Implement optimizations for common lookups. Only applies to strict lookups. The cache filters
    // are case sensitive, and ignore an empty needle (`^$`).
    // TODO: Morning
    if is_exact_pattern(&matcher.pattern, false) {
        let needle = Some(matcher.pattern.needle.as_str());
        let tags = matcher.tags.as_slice();
        let mut filter = TrackFilter {
            track_ids,
            ..Default::default()
        };
        let optimized = if tags == tags_of_alias("artist") {
            filter.all_artist = needle;
            true
        } else if tags == tags_of_alias("trackartist") {
            filter.track_artist = needle;
            true
        } else if tags == tags_of_alias("releaseartist") {
            filter.release_artist = needle;
            true
        } else if tags == [Tag::Genre] {
            filter.genre = needle;
            true
        } else if tags == [Tag::Label] {
            filter.label = needle;
            true
        } else if tags == [Tag::Descriptor] {
            filter.descriptor = needle;
            true
        } else {
            false
        };
        if optimized {
            return Ok(filter_tracks(c, &filter)?);
        }
    }

    let exact_matchers = expand_case_insensitive_matcher(c, matcher)?;
    if !exact_matchers.is_empty() {
        let mut found = vec![];
        for m in exact_matchers {
            let tracks = find_tracks_matching_rule(c, &MatcherExpression::Matcher(m), track_ids)?;
            found.extend(tracks.into_iter().map(|t| t.id));
        }
        return Ok(list_tracks(c, Some(&uniq(found)))?);
    }

    let expression = MatcherExpression::Matcher(matcher.clone());
    let found: Vec<String> = fast_search_for_matching_tracks(c, &expression, track_ids)?
        .into_iter()
        .map(|t| t.id)
        .collect();
    let tracks = list_tracks(c, Some(&found))?;
    filter_track_false_positives_using_read_cache(c, &expression, tracks)
}

/// Find the tracks that match a boolean expression of matchers by combining the tracks that each
/// matcher finds. That way, a matcher finds the same tracks inside of an expression as it does on
/// its own, including the tracks that it only finds through aliases and child genres.
fn find_track_ids_matching_expression(
    c: &Config,
    matcher: &MatcherExpression,
    track_ids: Option<&[String]>,
) -> std::result::Result<HashSet<String>, RulesError> {
    match matcher {
        MatcherExpression::Matcher(_) => Ok(find_tracks_matching_rule(c, matcher, track_ids)?
            .into_iter()
            .map(|t| t.id)
            .collect()),
        MatcherExpression::Not(operand) => {
            let mut searched: HashSet<String> = match track_ids {
                Some(track_ids) => track_ids.iter().cloned().collect(),
                None => list_tracks(c, None)?.into_iter().map(|t| t.id).collect(),
            };
            for found in find_track_ids_matching_expression(c, operand, track_ids)? {
                searched.remove(&found);
            }
            Ok(searched)
        }
        MatcherExpression::And(operands) => {
            // Each operand only searches the tracks that the previous operands found.
            let mut narrowed: Option<Vec<String>> = track_ids.map(<[String]>::to_vec);
            let mut found = HashSet::new();
            for operand in operands {
                found = find_track_ids_matching_expression(c, operand, narrowed.as_deref())?;
                if found.is_empty() {
                    return Ok(found);
                }
                narrowed = Some(found.iter().cloned().collect());
            }
            Ok(found)
        }
        MatcherExpression::Or(operands) => {
            let mut found = HashSet::new();
            for operand in operands {
                found.extend(find_track_ids_matching_expression(c, operand, track_ids)?);
            }
            Ok(found)
        }
    }
}

/// Run rule engine actions on a track.
pub fn run_actions_on_track(
    c: &Config,
    track_id: &str,
    actions: &[Action],
    options: &mut ExecuteOptions<'_>,
) -> Result<()> {
    let Some(track) = get_track(c, track_id)? else {
        return Err(TracksError::TrackDoesNotExist(format!(
            "Track {track_id} does not exist"
        )));
    };
    let audiotag = AudioTags::from_file(&track.source_path)?;
    Ok(execute_metadata_actions(c, actions, vec![audiotag], options)?)
}
