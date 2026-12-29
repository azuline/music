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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::testing::TestLibrary;

    fn ids(found: &[&str]) -> BTreeSet<String> {
        found.iter().map(|x| x.to_string()).collect()
    }

    /// The IDs of the tracks that a matcher finds, optionally among only some of the tracks.
    fn find(c: &Config, matcher: &str, track_ids: Option<&[&str]>) -> BTreeSet<String> {
        let matcher = Matcher::parse(matcher, "matcher").unwrap();
        let track_ids: Option<Vec<String>> = track_ids.map(|ids| ids.iter().map(|x| x.to_string()).collect());
        find_tracks_matching_rule(c, &matcher, track_ids.as_deref())
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    fn aliases(pairs: &[(&str, &str)]) -> indexmap::IndexMap<String, Vec<String>> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), vec![v.to_string()]))
            .collect()
    }

    #[test]
    fn test_run_action_on_track() {
        let library = TestLibrary::new();
        let c = &library.config;
        let action = Action::parse("tracktitle/replace:Bop", None, None).unwrap();
        let id = library.tags("Test Release 2")[0].id.clone().unwrap();
        run_actions_on_track(c, &id, std::slice::from_ref(&action), &mut ExecuteOptions::default()).unwrap();
        assert_eq!(library.tags("Test Release 2")[0].tracktitle.as_deref(), Some("Bop"));
        assert_eq!(get_track(c, &id).unwrap().unwrap().tracktitle, "Bop");

        assert!(matches!(
            run_actions_on_track(c, "nope", &[action], &mut ExecuteOptions::default()),
            Err(TracksError::TrackDoesNotExist(_))
        ));
    }

    #[test]
    fn test_find_matching_tracks() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        assert_eq!(find(c, "'releasetitle:Release 2'", None), ids(&["t3"]));
        assert_eq!(find(c, "'tracktitle:Track 2'", None), ids(&["t2"]));
        assert_eq!(find(c, "'artist:^Techno Man$'", None), ids(&["t1", "t2"]));
        assert_eq!(find(c, "'artist:Techno Man'", None), ids(&["t1", "t2"]));
        assert_eq!(find(c, "'genre:^Deep House$'", None), ids(&["t1", "t2"]));
        assert_eq!(find(c, "'genre:Deep House'", None), ids(&["t1", "t2"]));
        assert_eq!(find(c, "descriptor:^Wet$", None), ids(&["t3"]));
        assert_eq!(find(c, "descriptor:Wet", None), ids(&["t3"]));
        assert_eq!(find(c, "'label:^Native State$'", None), ids(&["t3"]));
        assert_eq!(find(c, "'label:Native State'", None), ids(&["t3"]));
        assert_eq!(find(c, "'releaseartist:^Techno Man$'", None), ids(&["t1", "t2"]));
        // The search can be limited to some of the tracks.
        for matcher in [
            "'releaseartist:^Techno Man$'",
            "'releaseartist:Techno Man'",
            "edition:^$",
        ] {
            assert_eq!(find(c, matcher, Some(&["t2", "t3"])), ids(&["t2"]), "{matcher}");
        }
        // Limiting the search does not find more: other matchers do not match aliases.
        let mut aliased = c.clone();
        aliased.artist_aliases_map = aliases(&[("Abakus", "Techno Man")]);
        aliased.artist_aliases_parents_map = aliases(&[("Techno Man", "Abakus")]);
        assert_eq!(find(&aliased, "artist:Abak", None), ids(&[]));
        assert_eq!(find(&aliased, "artist:Abak", Some(&["t1", "t2"])), ids(&[]));
        // Strict matchers respect case insensitivity, and do not treat an empty needle as no filter.
        assert_eq!(find(c, "'label:^native state$:i'", None), ids(&["t3"]));
        // They also match child genres and aliases, like the case sensitive ones do.
        let mut aliased = c.clone();
        aliased.artist_aliases_map = aliases(&[("Abakus", "Techno Man")]);
        aliased.label_aliases_map = aliases(&[("Group", "Native State")]);
        for (matcher, found) in [
            ("genre:^electronic$", ["t1", "t2"].as_slice()),
            ("artist:^abakus$", &["t1", "t2"]),
            ("trackartist:^abakus$", &["t1", "t2"]),
            ("releaseartist:^abakus$", &["t1", "t2"]),
            ("label:^group$", &["t3"]),
        ] {
            assert_eq!(find(&aliased, matcher, None), ids(&[]), "{matcher}");
            assert_eq!(find(&aliased, &format!("{matcher}:i"), None), ids(found), "{matcher}");
        }
        assert_eq!(find(c, "genre:^electronic$:i", Some(&["t2", "t3"])), ids(&["t2"]));
        assert_eq!(find(c, "'label:^native state$'", None), ids(&[]));
        assert_eq!(find(c, "label:^$", None), ids(&[]));
    }

    #[test]
    fn test_find_matching_tracks_boolean_expression() {
        let library = TestLibrary::seeded();
        let c = &library.config;
        let find_all = |matcher: &str| find(c, matcher, None);
        let everything: BTreeSet<String> = list_tracks(c, None).unwrap().into_iter().map(|t| t.id).collect();
        let except = |excluded: &[&str]| -> BTreeSet<String> {
            everything
                .iter()
                .filter(|id| !excluded.contains(&id.as_str()))
                .cloned()
                .collect()
        };
        assert_eq!(everything, ids(&["t1", "t2", "t3", "t4", "t5"]));
        assert_eq!(find_all("'artist:^Techno Man$'"), ids(&["t1", "t2"]));
        assert_eq!(find_all("descriptor:^Wet$"), ids(&["t3"]));

        assert_eq!(find_all("'artist:^Techno Man$' and 'tracktitle:Track 2'"), ids(&["t2"]));
        assert_eq!(find_all("'artist:^Techno Man$' and descriptor:^Wet$"), ids(&[]));
        assert_eq!(find_all("'tracktitle:Track 2' or descriptor:^Wet$"), ids(&["t2", "t3"]));
        assert_eq!(find_all("not 'artist:^Techno Man$'"), except(&["t1", "t2"]));
        assert_eq!(
            find_all("not ('artist:^Techno Man$' or descriptor:^Wet$)"),
            except(&["t1", "t2", "t3"])
        );
        assert_eq!(
            find_all("'artist:^Techno Man$' and not 'tracktitle:Track 2'"),
            ids(&["t1"])
        );
        assert_eq!(find_all("not not descriptor:^Wet$"), ids(&["t3"]));
        assert_eq!(find_all("not not not descriptor:^Wet$"), except(&["t3"]));
        // De Morgan: negating a group is the same as negating its matchers and swapping the operator.
        assert_eq!(
            find_all("not ('artist:^Techno Man$' and 'tracktitle:Track 2')"),
            except(&["t2"])
        );
        assert_eq!(
            find_all("not 'artist:^Techno Man$' or not 'tracktitle:Track 2'"),
            except(&["t2"])
        );
        assert_eq!(
            find_all("not 'artist:^Techno Man$' and not descriptor:^Wet$"),
            except(&["t1", "t2", "t3"])
        );
        assert_eq!(
            find_all("not (not 'artist:^Techno Man$' or not 'tracktitle:Track 2')"),
            ids(&["t2"])
        );
        assert_eq!(
            find_all("not (not 'artist:^Techno Man$' and not descriptor:^Wet$)"),
            ids(&["t1", "t2", "t3"])
        );
        assert_eq!(
            find_all("not ('artist:^Techno Man$' and not 'tracktitle:Track 2')"),
            except(&["t1"])
        );
        // A contradiction matches nothing and a tautology matches everything.
        assert_eq!(find_all("descriptor:^Wet$ and not descriptor:^Wet$"), ids(&[]));
        assert_eq!(find_all("descriptor:^Wet$ or not descriptor:^Wet$"), everything);
        assert_eq!(find_all("not tracktitle:lalala"), everything);
        assert_eq!(find_all("not tracktitle:"), ids(&[]));
        // `and` binds tighter than `or`, unless parentheses say otherwise.
        assert_eq!(
            find_all("descriptor:Wet or 'artist:Techno Man' and 'tracktitle:Track 2'"),
            ids(&["t2", "t3"])
        );
        assert_eq!(
            find_all("(descriptor:Wet or 'artist:Techno Man') and 'tracktitle:Track 2'"),
            ids(&["t2"])
        );
        // The search can be limited to some of the tracks.
        let limited: &[&str] = &["t2", "t3"];
        assert_eq!(
            find(c, "'artist:^Techno Man$' or descriptor:^Wet$", Some(limited)),
            ids(&["t2", "t3"])
        );
        assert_eq!(find(c, "not descriptor:^Wet$", Some(limited)), ids(&["t2"]));
        assert_eq!(
            find(c, "not ('artist:^Techno Man$' and 'tracktitle:Track 2')", Some(limited)),
            ids(&["t3"])
        );
        assert_eq!(
            find(c, "not ('artist:^Techno Man$' or descriptor:^Wet$)", Some(limited)),
            ids(&[])
        );
        assert_eq!(find(c, "not not descriptor:^Wet$", Some(&["t1", "t2"])), ids(&[]));
        assert_eq!(find(c, "not tracktitle:lalala", Some(&[])), ids(&[]));
        assert_eq!(
            find(c, "'artist:^Techno Man$' and not 'tracktitle:Track 2'", Some(limited)),
            ids(&[])
        );
        // A matcher matches the same aliases inside of an expression as it does on its own.
        let mut aliased = c.clone();
        aliased.artist_aliases_map = aliases(&[("Abakus", "Techno Man")]);
        aliased.artist_aliases_parents_map = aliases(&[("Techno Man", "Abakus")]);
        assert_eq!(
            find(&aliased, "artist:^Abakus$ and not 'tracktitle:Track 2'", None),
            ids(&["t1"])
        );
    }
}
