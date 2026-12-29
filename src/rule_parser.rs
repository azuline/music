//! The rule_parser module provides a parser for the rules engine's DSL.
//!
//! This is split out from the rules engine in order to avoid a dependency cycle between the config
//! module and the rules module.
//!
//! The parser indexes characters rather than bytes: the syntax errors point a caret at a character
//! of the rule, and rules routinely contain text outside of ASCII.

use std::fmt;
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::common::{is_whitespace, normalize_unicode, uniq};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidRuleError {
    Syntax(RuleSyntaxError),
    Invalid(String),
}

impl fmt::Display for InvalidRuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidRuleError::Syntax(e) => e.fmt(f),
            InvalidRuleError::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for InvalidRuleError {}

impl From<RuleSyntaxError> for InvalidRuleError {
    fn from(e: RuleSyntaxError) -> Self {
        InvalidRuleError::Syntax(e)
    }
}

type Result<T> = std::result::Result<T, InvalidRuleError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSyntaxError {
    pub rule_name: String,
    pub rule: String,
    /// The character of `rule` that the error is at.
    pub index: usize,
    pub feedback: String,
}

impl fmt::Display for RuleSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let indent = " ".repeat(self.index);
        write!(
            f,
            "Failed to parse {}, invalid syntax:\n\n    {}\n    {indent}^\n    {indent}{}\n",
            self.rule_name, self.rule, self.feedback
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtistRole {
    Main,
    Guest,
    Remixer,
    Producer,
    Composer,
    Conductor,
    Djmixer,
}

impl ArtistRole {
    pub const ALL: [ArtistRole; 7] = [
        ArtistRole::Main,
        ArtistRole::Guest,
        ArtistRole::Remixer,
        ArtistRole::Producer,
        ArtistRole::Composer,
        ArtistRole::Conductor,
        ArtistRole::Djmixer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ArtistRole::Main => "main",
            ArtistRole::Guest => "guest",
            ArtistRole::Remixer => "remixer",
            ArtistRole::Producer => "producer",
            ArtistRole::Composer => "composer",
            ArtistRole::Conductor => "conductor",
            ArtistRole::Djmixer => "djmixer",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tag {
    TrackTitle,
    TrackArtist(ArtistRole),
    TrackNumber,
    TrackTotal,
    DiscNumber,
    DiscTotal,
    ReleaseTitle,
    ReleaseArtist(ArtistRole),
    ReleaseType,
    ReleaseDate,
    OriginalDate,
    CompositionDate,
    RecordingDate,
    CatalogNumber,
    Media,
    Edition,
    Genre,
    SecondaryGenre,
    Descriptor,
    Label,
    New,
    Favorite,
    Rating,
    Collage,
    Playlist,
}

impl Tag {
    pub fn as_str(self) -> &'static str {
        match self {
            Tag::TrackTitle => "tracktitle",
            Tag::TrackArtist(ArtistRole::Main) => "trackartist[main]",
            Tag::TrackArtist(ArtistRole::Guest) => "trackartist[guest]",
            Tag::TrackArtist(ArtistRole::Remixer) => "trackartist[remixer]",
            Tag::TrackArtist(ArtistRole::Producer) => "trackartist[producer]",
            Tag::TrackArtist(ArtistRole::Composer) => "trackartist[composer]",
            Tag::TrackArtist(ArtistRole::Conductor) => "trackartist[conductor]",
            Tag::TrackArtist(ArtistRole::Djmixer) => "trackartist[djmixer]",
            Tag::TrackNumber => "tracknumber",
            Tag::TrackTotal => "tracktotal",
            Tag::DiscNumber => "discnumber",
            Tag::DiscTotal => "disctotal",
            Tag::ReleaseTitle => "releasetitle",
            Tag::ReleaseArtist(ArtistRole::Main) => "releaseartist[main]",
            Tag::ReleaseArtist(ArtistRole::Guest) => "releaseartist[guest]",
            Tag::ReleaseArtist(ArtistRole::Remixer) => "releaseartist[remixer]",
            Tag::ReleaseArtist(ArtistRole::Producer) => "releaseartist[producer]",
            Tag::ReleaseArtist(ArtistRole::Composer) => "releaseartist[composer]",
            Tag::ReleaseArtist(ArtistRole::Conductor) => "releaseartist[conductor]",
            Tag::ReleaseArtist(ArtistRole::Djmixer) => "releaseartist[djmixer]",
            Tag::ReleaseType => "releasetype",
            Tag::ReleaseDate => "releasedate",
            Tag::OriginalDate => "originaldate",
            Tag::CompositionDate => "compositiondate",
            Tag::RecordingDate => "recordingdate",
            Tag::CatalogNumber => "catalognumber",
            Tag::Media => "media",
            Tag::Edition => "edition",
            Tag::Genre => "genre",
            Tag::SecondaryGenre => "secondarygenre",
            Tag::Descriptor => "descriptor",
            Tag::Label => "label",
            Tag::New => "new",
            Tag::Favorite => "favorite",
            Tag::Rating => "rating",
            Tag::Collage => "collage",
            Tag::Playlist => "playlist",
        }
    }

    /// The tag of this name. Aliases such as `artist` are not tags; see `ALL_TAGS`.
    pub fn parse(name: &str) -> Option<Tag> {
        ALL_TAGS
            .iter()
            .find(|(alias, resolved)| *alias == name && resolved.len() == 1)
            .map(|(_, resolved)| resolved[0])
    }

    /// Whether an action can modify the tag.
    pub fn is_modifiable(self) -> bool {
        !matches!(self, Tag::TrackTotal | Tag::DiscTotal | Tag::Collage | Tag::Playlist)
    }

    /// Whether the tag holds one value rather than a list of values.
    pub fn is_single_value(self) -> bool {
        matches!(
            self,
            Tag::TrackTitle
                | Tag::TrackNumber
                | Tag::TrackTotal
                | Tag::DiscNumber
                | Tag::DiscTotal
                | Tag::ReleaseTitle
                | Tag::ReleaseType
                | Tag::ReleaseDate
                | Tag::OriginalDate
                | Tag::CompositionDate
                | Tag::RecordingDate
                | Tag::Edition
                | Tag::CatalogNumber
                | Tag::Media
                | Tag::New
                | Tag::Favorite
                | Tag::Rating
        )
    }

    /// Whether the tag belongs to the release rather than to any one track.
    pub fn is_release_tag(self) -> bool {
        !matches!(
            self,
            Tag::TrackTitle
                | Tag::TrackArtist(_)
                | Tag::TrackNumber
                | Tag::TrackTotal
                | Tag::DiscNumber
                | Tag::Playlist
        )
    }

    /// The collages that a release is in and the playlists that a track is in. They are stored in
    /// the collages and playlists rather than on the release or track, so they can only be matched
    /// on.
    pub fn is_collection_tag(self) -> bool {
        matches!(self, Tag::Collage | Tag::Playlist)
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Map of a tag to its "resolved" tags. Most tags simply resolve to themselves; however, we let
/// certain tags be aliases for multiple other tags, purely for convenience. The parser tries the
/// tags in this order.
pub static ALL_TAGS: LazyLock<Vec<(&'static str, Vec<Tag>)>> = LazyLock::new(|| {
    let trackartists: Vec<Tag> = ArtistRole::ALL.into_iter().map(Tag::TrackArtist).collect();
    let releaseartists: Vec<Tag> = ArtistRole::ALL.into_iter().map(Tag::ReleaseArtist).collect();
    let single = |t: Tag| (t.as_str(), vec![t]);
    let mut all = vec![single(Tag::TrackTitle), ("trackartist", trackartists.clone())];
    all.extend(trackartists.iter().copied().map(single));
    all.extend(
        [
            Tag::TrackNumber,
            Tag::TrackTotal,
            Tag::DiscNumber,
            Tag::DiscTotal,
            Tag::ReleaseTitle,
        ]
        .map(single),
    );
    all.push(("releaseartist", releaseartists.clone()));
    all.extend(releaseartists.iter().copied().map(single));
    all.extend(
        [
            Tag::ReleaseType,
            Tag::ReleaseDate,
            Tag::OriginalDate,
            Tag::CompositionDate,
            Tag::RecordingDate,
            Tag::Edition,
            Tag::CatalogNumber,
            Tag::Media,
            Tag::Genre,
            Tag::SecondaryGenre,
            Tag::Descriptor,
            Tag::Label,
            Tag::New,
            Tag::Favorite,
            Tag::Rating,
            Tag::Collage,
            Tag::Playlist,
        ]
        .map(single),
    );
    all.push(("artist", trackartists.into_iter().chain(releaseartists).collect()));
    all
});

/// Resolve tags and aliases of tags into tags, without duplicates.
pub fn resolve_tags(names: &[&str]) -> Option<Vec<Tag>> {
    let mut tags = vec![];
    for name in names {
        let (_, resolved) = ALL_TAGS.iter().find(|(alias, _)| alias == name)?;
        tags.extend(resolved.iter().copied());
    }
    Some(uniq(tags))
}

/// All concrete (non-alias) tags that are stored on the release or track. These are the tags that
/// may be used as a copy action's source: that includes non-modifiable tags such as `tracktotal`,
/// since we only read from the source tag.
pub static COPYABLE_TAGS: LazyLock<Vec<Tag>> = LazyLock::new(|| {
    uniq(
        ALL_TAGS
            .iter()
            .flat_map(|(_, resolved)| resolved.iter().copied())
            .filter(|t| !t.is_collection_tag()),
    )
});

/// A regex in Python's syntax, which is the syntax that rules are written in.
#[derive(Debug, Clone)]
pub struct SedPattern {
    /// The pattern as it is written.
    pub pattern: String,
    pub regex: Regex,
}

impl SedPattern {
    pub fn compile(pattern: &str) -> std::result::Result<SedPattern, String> {
        Regex::new(&translate_python_regex(pattern))
            .map(|regex| SedPattern {
                pattern: pattern.to_string(),
                regex,
            })
            .map_err(|e| e.to_string())
    }
}

impl PartialEq for SedPattern {
    fn eq(&self, other: &Self) -> bool {
        self.pattern == other.pattern
    }
}

impl Eq for SedPattern {}

/// Rewrite the constructs that Python spells differently from the regex engine: the named
/// backreference `(?P=name)` and the end of string `\Z`.
fn translate_python_regex(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            let mut chars = rest.chars();
            chars.next();
            match chars.next() {
                Some('Z') => out.push_str("\\z"),
                Some(escaped) => {
                    out.push('\\');
                    out.push(escaped);
                }
                None => out.push('\\'),
            }
            rest = chars.as_str();
        } else if let Some(reference) = rest.strip_prefix("(?P=")
            && let Some(end) = reference.find(')')
        {
            out.push_str("\\k<");
            out.push_str(&reference[..end]);
            out.push('>');
            rest = &reference[end + 1..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Replaces the matched tag with `replacement`. For multi-valued tags, `;` is treated as a
/// delimiter between multiple replacement values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceAction {
    pub replacement: String,
}

/// Executes a regex substitution on a tag value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SedAction {
    pub src: SedPattern,
    pub dst: String,
}

/// Splits a tag into multiple tags on the provided delimiter. This action is only allowed on
/// multi-value tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitAction {
    pub delimiter: String,
}

/// Adds a value to the tag. This action is only allowed on multi-value tags. If the value already
/// exists, this action No-Ops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddAction {
    pub value: String,
}

/// Copies the value of the `source` tag into the tag(s) being acted upon. Optionally applies a sed
/// substitution to the copied value before writing it to the destination tag(s).
///
/// Unlike other actions, the copy action overwrites the destination tag(s) wholesale with the
/// source tag's value. When a pattern is set on the action, it filters the source values (the
/// values being copied), since the destination is fully overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyAction {
    pub source: Tag,
    pub sed: Option<SedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionBehavior {
    Replace(ReplaceAction),
    Sed(SedAction),
    Split(SplitAction),
    Add(AddAction),
    /// Deletes the tag value.
    Delete,
    Copy(CopyAction),
}

/// Substring match with support for `^$` strict start / strict end matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub needle: String,
    pub strict_start: bool,
    pub strict_end: bool,
    pub case_insensitive: bool,
}

impl Pattern {
    /// The starting `^` and the trailing `$` of the needle set `strict_start` and `strict_end`.
    /// They can be escaped with backslashes.
    pub fn new(needle: &str, case_insensitive: bool) -> Pattern {
        let mut needle = needle.to_string();
        let mut strict_start = false;
        let mut strict_end = false;
        if needle.starts_with('^') {
            strict_start = true;
            needle.remove(0);
        } else if needle.starts_with("\\^") {
            needle.remove(0);
        }
        if needle.ends_with("\\$") {
            needle.truncate(needle.len() - 2);
            needle.push('$');
        } else if needle.ends_with('$') {
            strict_end = true;
            needle.pop();
        }
        Pattern {
            needle,
            strict_start,
            strict_end,
            case_insensitive,
        }
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut r = escape(&self.needle);
        if self.strict_start {
            r.insert(0, '^');
        } else if self.needle.starts_with('^') {
            r.insert(0, '\\');
        }
        if self.strict_end {
            r.push('$');
        } else if self.needle.ends_with('$') {
            r.pop();
            r.push_str("\\$");
        }
        if self.case_insensitive {
            r.push_str(":i");
        }
        f.write_str(&r)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matcher {
    /// Tags to test against the pattern. If any tags match the pattern, the action will be ran
    /// against the track.
    pub tags: Vec<Tag>,
    /// The pattern to test the tag against.
    pub pattern: Pattern,
}

impl Matcher {
    pub fn new(tags: impl IntoIterator<Item = Tag>, pattern: Pattern) -> Matcher {
        Matcher {
            tags: uniq(tags),
            pattern,
        }
    }

    /// Parse a matcher expression: one or more `tags:pattern` matchers, combined with the `and`,
    /// `or`, and `not` operators and grouped with parentheses. See `MatcherExpressionParser`.
    pub fn parse(raw: &str, rule_name: &str) -> Result<MatcherExpression> {
        let raw = normalize_unicode(raw);
        let matcher = MatcherExpressionParser::new(&raw, rule_name)?.parse()?;
        log::debug!("Parsed rule matcher raw={raw:?} as matcher={matcher:?}");
        Ok(matcher)
    }
}

impl fmt::Display for Matcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = format!("{}:{}", stringify_tags(&self.tags), self.pattern);
        // Quote the matcher if it would otherwise not parse back as a single matcher.
        if r.chars()
            .any(|c| is_whitespace(c) || MATCHER_PARENTHESES.contains(&c) || MATCHER_QUOTES.contains(&c))
        {
            write!(f, "\"{}\"", r.replace('"', "\"\""))
        } else {
            f.write_str(&r)
        }
    }
}

/// A boolean expression of matchers. A lone `Matcher` is the simplest expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatcherExpression {
    Matcher(Matcher),
    /// Matches if every operand matches.
    And(Vec<MatcherExpression>),
    /// Matches if any operand matches.
    Or(Vec<MatcherExpression>),
    /// Matches if the operand does not match.
    Not(Box<MatcherExpression>),
}

impl MatcherExpression {
    /// Evaluate the expression, calling `test` to decide whether each `Matcher` in it matches.
    pub fn evaluate<E>(
        &self,
        test: &mut impl FnMut(&Matcher) -> std::result::Result<bool, E>,
    ) -> std::result::Result<bool, E> {
        match self {
            MatcherExpression::Matcher(m) => test(m),
            MatcherExpression::And(operands) => {
                for x in operands {
                    if !x.evaluate(test)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            MatcherExpression::Or(operands) => {
                for x in operands {
                    if x.evaluate(test)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            MatcherExpression::Not(operand) => Ok(!operand.evaluate(test)?),
        }
    }

    /// List the `Matcher`s of the expression. Unset `include_negated` to leave out the matchers
    /// that select what they do _not_ match: the ones under an odd number of `not`s.
    pub fn list_matchers(&self, include_negated: bool) -> Vec<&Matcher> {
        let mut matchers = vec![];
        self.collect_matchers(include_negated, false, &mut matchers);
        matchers
    }

    fn collect_matchers<'a>(&'a self, include_negated: bool, negated: bool, matchers: &mut Vec<&'a Matcher>) {
        match self {
            MatcherExpression::Matcher(m) => {
                if include_negated || !negated {
                    matchers.push(m);
                }
            }
            MatcherExpression::And(operands) | MatcherExpression::Or(operands) => {
                for x in operands {
                    x.collect_matchers(include_negated, negated, matchers);
                }
            }
            MatcherExpression::Not(operand) => operand.collect_matchers(include_negated, !negated, matchers),
        }
    }

    /// The matcher, if the expression is a lone matcher.
    pub fn as_matcher(&self) -> Option<&Matcher> {
        match self {
            MatcherExpression::Matcher(m) => Some(m),
            _ => None,
        }
    }
}

impl fmt::Display for MatcherExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let write_operands = |f: &mut fmt::Formatter<'_>,
                              operands: &[MatcherExpression],
                              operator: &str,
                              parenthesize: fn(&MatcherExpression) -> bool| {
            for (i, x) in operands.iter().enumerate() {
                if i > 0 {
                    f.write_str(operator)?;
                }
                if parenthesize(x) {
                    write!(f, "({x})")?;
                } else {
                    write!(f, "{x}")?;
                }
            }
            Ok(())
        };
        match self {
            MatcherExpression::Matcher(m) => m.fmt(f),
            MatcherExpression::And(operands) => write_operands(f, operands, " and ", |x| {
                matches!(x, MatcherExpression::And(_) | MatcherExpression::Or(_))
            }),
            MatcherExpression::Or(operands) => {
                write_operands(f, operands, " or ", |x| matches!(x, MatcherExpression::Or(_)))
            }
            MatcherExpression::Not(operand) => match **operand {
                MatcherExpression::And(_) | MatcherExpression::Or(_) => write!(f, "not ({operand})"),
                _ => write!(f, "not {operand}"),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Matcher,
    And,
    Or,
    Not,
    Open,
    Close,
}

#[derive(Debug)]
struct MatcherToken {
    kind: TokenKind,
    /// The text of the token, with the quotes removed.
    text: Vec<char>,
    /// The index in the input that the token starts at.
    start: usize,
    /// The index in the input of each character of `text`, followed by the index that the token
    /// ends at. Quotes shift the text, so syntax errors look up where to point the caret in here.
    positions: Vec<usize>,
}

const MATCHER_QUOTES: [char; 2] = ['"', '\''];
const MATCHER_PARENTHESES: [char; 2] = ['(', ')'];

fn rstrip_len(raw: &[char], strip: impl Fn(char) -> bool) -> usize {
    raw.iter().rposition(|c| !strip(*c)).map_or(0, |i| i + 1)
}

/// A recursive descent parser for matcher expressions. The grammar, from loosest to tightest
/// binding, is:
///
/// ```text
/// or     := and ("or" and)*
/// and    := not ("and" not)*
/// not    := "not" not | primary
/// primary := "(" or ")" | matcher
/// ```
///
/// The input is split into tokens on whitespace and parentheses, like a Unix shell splits words.
/// Quotes may open and close anywhere inside a token, and the whitespace, parentheses, and operators
/// inside of quotes are literal. So `"genre:Dream Pop"`, `genre:"Dream Pop"`, and `genre:Dream" Pop"`
/// are the same matcher. Inside of quotes, a doubled quote is a literal quote, as with `::` and `//`.
struct MatcherExpressionParser<'a> {
    raw: Vec<char>,
    rule_name: &'a str,
    tokens: Vec<MatcherToken>,
    cursor: usize,
}

impl<'a> MatcherExpressionParser<'a> {
    fn new(raw: &str, rule_name: &'a str) -> Result<Self> {
        let mut parser = MatcherExpressionParser {
            raw: raw.chars().collect(),
            rule_name,
            tokens: vec![],
            cursor: 0,
        };
        parser.tokens = parser.tokenize()?;
        Ok(parser)
    }

    fn error(&self, index: usize, feedback: impl Into<String>) -> InvalidRuleError {
        // A matcher can span multiple lines, but the caret can only point into a single line. So
        // display the line that the error is on. An error at the end of the input is displayed at
        // the end of its last line with text.
        let index = index.min(rstrip_len(&self.raw, is_whitespace));
        let line_start = self.raw[..index].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
        let line_end = self.raw[index..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(self.raw.len(), |i| index + i);
        let line = &self.raw[line_start..line_end];
        let line = &line[..rstrip_len(line, |c| c == '\r')];
        RuleSyntaxError {
            rule_name: self.rule_name.to_string(),
            rule: line.iter().collect(),
            index: index - line_start,
            feedback: feedback.into(),
        }
        .into()
    }

    fn tokenize(&self) -> Result<Vec<MatcherToken>> {
        let raw = &self.raw;
        let mut tokens = vec![];
        let mut idx = 0;
        while idx < raw.len() {
            if is_whitespace(raw[idx]) {
                idx += 1;
                continue;
            }
            if MATCHER_PARENTHESES.contains(&raw[idx]) {
                tokens.push(MatcherToken {
                    kind: if raw[idx] == '(' {
                        TokenKind::Open
                    } else {
                        TokenKind::Close
                    },
                    text: vec![raw[idx]],
                    start: idx,
                    positions: vec![idx, idx + 1],
                });
                idx += 1;
                continue;
            }

            let start = idx;
            let mut text = vec![];
            let mut positions = vec![];
            let mut quoted = false;
            while idx < raw.len() && !is_whitespace(raw[idx]) && !MATCHER_PARENTHESES.contains(&raw[idx]) {
                if !MATCHER_QUOTES.contains(&raw[idx]) {
                    text.push(raw[idx]);
                    positions.push(idx);
                    idx += 1;
                    continue;
                }
                // Read until the closing quote.
                quoted = true;
                let quote = raw[idx];
                let quote_idx = idx;
                idx += 1;
                loop {
                    if idx >= raw.len() {
                        return Err(self.error(
                            quote_idx,
                            format!(
                                "Unterminated quote: no closing {quote} found. To match a literal {quote}, double it inside of a quoted section, like {quote}tracktitle:a{quote}{quote}b{quote}."
                            ),
                        ));
                    }
                    if raw[idx] != quote {
                        text.push(raw[idx]);
                        positions.push(idx);
                        idx += 1;
                    } else if raw.get(idx + 1) == Some(&quote) {
                        text.push(quote);
                        positions.push(idx);
                        idx += 2;
                    } else {
                        idx += 1;
                        break;
                    }
                }
            }
            positions.push(idx);

            // A quoted operator is not an operator.
            let kind = match text.iter().collect::<String>().as_str() {
                "and" if !quoted => TokenKind::And,
                "or" if !quoted => TokenKind::Or,
                "not" if !quoted => TokenKind::Not,
                _ => TokenKind::Matcher,
            };
            tokens.push(MatcherToken {
                kind,
                text,
                start,
                positions,
            });
        }
        Ok(tokens)
    }

    fn peek(&self) -> Option<&MatcherToken> {
        self.tokens.get(self.cursor)
    }

    fn parse(mut self) -> Result<MatcherExpression> {
        let matcher = self.parse_or()?;
        if let Some(token) = self.peek() {
            // The only token that ends an expression without being consumed is a closing parenthesis.
            return Err(self.error(
                token.start,
                "Unmatched closing parenthesis: no opening parenthesis found.",
            ));
        }
        // Whitespace used to be part of the pattern. Do not silently change a matcher like
        // `tracktitle:^Intro ` into `tracktitle:^Intro` by dropping it. Whitespace after a closing
        // quote is unambiguous, and trailing newlines are ignored so that a multiline rule can end
        // with one.
        let end = rstrip_len(&self.raw, is_whitespace);
        if end != rstrip_len(&self.raw, |c| c == '\r' || c == '\n')
            && self.tokens.last().is_some_and(|t| t.kind == TokenKind::Matcher)
            && !MATCHER_QUOTES.contains(&self.raw[end - 1])
        {
            return Err(self.error(
                end,
                "Trailing whitespace found. If it is part of the pattern, wrap the matcher in quotes. Otherwise, remove it.",
            ));
        }
        Ok(matcher)
    }

    fn parse_or(&mut self) -> Result<MatcherExpression> {
        let mut operands = vec![self.parse_and()?];
        while self.peek().is_some_and(|t| t.kind == TokenKind::Or) {
            self.cursor += 1;
            operands.push(self.parse_and()?);
        }
        Ok(if operands.len() == 1 {
            operands.remove(0)
        } else {
            MatcherExpression::Or(operands)
        })
    }

    fn parse_and(&mut self) -> Result<MatcherExpression> {
        let mut operands = vec![self.parse_not()?];
        while let Some(token) = self.peek() {
            match token.kind {
                TokenKind::And => {
                    self.cursor += 1;
                    operands.push(self.parse_not()?);
                }
                TokenKind::Or | TokenKind::Close => break,
                _ => {
                    return Err(self.error(
                        token.start,
                        "Expected `and` or `or` between matchers. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.",
                    ));
                }
            }
        }
        Ok(if operands.len() == 1 {
            operands.remove(0)
        } else {
            MatcherExpression::And(operands)
        })
    }

    fn parse_not(&mut self) -> Result<MatcherExpression> {
        if self.peek().is_some_and(|t| t.kind == TokenKind::Not) {
            self.cursor += 1;
            return Ok(MatcherExpression::Not(Box::new(self.parse_not()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<MatcherExpression> {
        if self.tokens.is_empty() {
            // Let the matcher parser explain what a matcher starts with.
            let end = self.raw.len();
            self.cursor += 1;
            return self
                .parse_matcher(&MatcherToken {
                    kind: TokenKind::Matcher,
                    text: vec![],
                    start: end,
                    positions: vec![end],
                })
                .map(MatcherExpression::Matcher);
        }
        let Some(token) = self.peek() else {
            return Err(self.error(self.raw.len(), "Expected a matcher, found end of string."));
        };
        let (kind, start) = (token.kind, token.start);
        self.cursor += 1;
        match kind {
            TokenKind::Matcher => self
                .parse_matcher(&self.tokens[self.cursor - 1])
                .map(MatcherExpression::Matcher),
            TokenKind::Open => {
                let matcher = self.parse_or()?;
                if !self.peek().is_some_and(|t| t.kind == TokenKind::Close) {
                    return Err(self.error(start, "Unclosed parenthesis: no closing parenthesis found."));
                }
                self.cursor += 1;
                Ok(matcher)
            }
            TokenKind::Close => Err(self.error(start, "Expected a matcher, found a closing parenthesis.")),
            TokenKind::And | TokenKind::Or | TokenKind::Not => {
                let operator = match kind {
                    TokenKind::And => "and",
                    TokenKind::Or => "or",
                    _ => "not",
                };
                Err(self.error(
                    start,
                    format!(
                        "Expected a matcher, found the `{operator}` operator. To match on this word, wrap the matcher in quotes."
                    ),
                ))
            }
        }
    }

    /// Parse a single `tags:pattern` matcher out of a token.
    fn parse_matcher(&self, token: &MatcherToken) -> Result<Matcher> {
        let raw = &token.text;
        let mut idx = 0;
        let error = |index: usize, feedback: String| self.error(token.positions[index], feedback);

        // First, parse the tags.
        let mut tags = vec![];
        'tags: loop {
            for (t, resolved) in ALL_TAGS.iter() {
                if !starts_with(&raw[idx..], t) {
                    continue;
                }
                let len = t.chars().count();
                match raw.get(idx + len) {
                    None => {
                        return Err(error(
                            idx + len,
                            "Expected to find ',' or ':', found end of string.".into(),
                        ));
                    }
                    Some(':') | Some(',') => {}
                    Some(_) => continue,
                }
                tags.extend(resolved.iter().copied());
                idx += len + 1;
                if raw[idx - 1] == ':' {
                    break 'tags;
                }
                continue 'tags;
            }
            let mut feedback = format!(
                "Invalid tag: must be one of {{{}}}. The next character after a tag must be ':' or ','.",
                all_tag_names().join(", ")
            );
            if self.tokens.len() > 1 {
                feedback.push_str(" If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.");
            }
            return Err(error(idx, feedback));
        }

        // Then parse the pattern.
        let (pattern, fwd) = take(&raw[idx..], ':', false);
        idx += fwd;

        // If more input is remaining, it should be optional single-character flags.
        let mut case_insensitive = false;
        if idx < raw.len() && take(&raw[idx..], ':', true) == (String::new(), 1) {
            idx += 1;
            let (flags, fwd) = take(&raw[idx..], ':', true);
            if flags.is_empty() {
                return Err(error(
                    idx,
                    "No flags specified: Please remove this section (by deleting the colon) or specify one of the supported flags: `i` (case insensitive).".into(),
                ));
            }
            for (i, flag) in flags.chars().enumerate() {
                if flag == 'i' {
                    case_insensitive = true;
                    continue;
                }
                return Err(error(
                    idx + i,
                    "Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).".into(),
                ));
            }
            idx += fwd;
        }

        if idx < raw.len() {
            return Err(error(
                idx,
                "Extra input found after end of matcher. Perhaps you meant to escape this colon?".into(),
            ));
        }

        Ok(Matcher::new(tags, Pattern::new(&pattern, case_insensitive)))
    }
}

fn starts_with(raw: &[char], prefix: &str) -> bool {
    let mut chars = raw.iter();
    prefix.chars().all(|p| chars.next() == Some(&p))
}

fn all_tag_names() -> Vec<&'static str> {
    ALL_TAGS.iter().map(|(t, _)| *t).collect()
}

fn join_tags(tags: &[Tag]) -> String {
    tags.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// The tags to apply the action on. Defaults to the tag that the pattern matched.
    pub tags: Vec<Tag>,
    /// The behavior of the action, along with behavior-specific parameters.
    pub behavior: ActionBehavior,
    /// Only apply the action on values that match this pattern. None means that all values are
    /// acted upon.
    pub pattern: Option<Pattern>,
}

const VALID_ACTIONS: [&str; 6] = ["replace", "sed", "split", "add", "delete", "copy"];

impl Action {
    pub fn new(tags: impl IntoIterator<Item = Tag>, behavior: ActionBehavior, pattern: Option<Pattern>) -> Action {
        Action {
            tags: uniq(tags),
            behavior,
            pattern,
        }
    }

    /// Parse an action. If there is a matcher for the action, pass it to set the defaults. Only a
    /// single matcher has tags and a pattern to default to: an action of a rule whose matcher
    /// combines several matchers must specify its own tags.
    pub fn parse(raw: &str, action_number: Option<usize>, matcher: Option<&MatcherExpression>) -> Result<Action> {
        let normalized = normalize_unicode(raw);
        let raw: Vec<char> = normalized.chars().collect();
        let mut idx = 0;
        let rule_name = match action_number {
            Some(n) if n != 0 => format!("action {n}"),
            _ => "action".to_string(),
        };
        let err = |index: usize, feedback: String| -> InvalidRuleError {
            RuleSyntaxError {
                rule_name: rule_name.clone(),
                rule: normalized.to_string(),
                index,
                feedback,
            }
            .into()
        };
        let single_matcher = matcher.and_then(MatcherExpression::as_matcher);
        let modifiable_matcher_tags =
            |m: &Matcher| -> Vec<Tag> { m.tags.iter().copied().filter(|t| t.is_modifiable()).collect() };

        // First, determine whether we have a matcher section or not. The matcher section is
        // optional, but present if there is an unescaped `/`.
        let (_, action_idx) = take(&raw, '/', true);
        let has_tags_pattern_section = action_idx != raw.len();

        // Parse the (optional) tags+pattern section.
        let tags: Vec<Tag>;
        let mut pattern: Option<Pattern>;
        if !has_tags_pattern_section {
            let Some(matcher) = matcher else {
                return Err(err(
                    idx,
                    "Tags/pattern section not found. Must specify tags to modify, since there is no matcher to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where `:{pattern}` is optional)".into(),
                ));
            };
            let Some(matcher) = matcher.as_matcher() else {
                return Err(err(
                    idx,
                    "Tags/pattern section not found. Must specify tags to modify, since the matcher combines multiple matchers and has no single set of tags to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where `:{pattern}` is optional)".into(),
                ));
            };
            tags = modifiable_matcher_tags(matcher);
            pattern = Some(matcher.pattern.clone());
        } else {
            // First, parse the tags. If the tag is matched, keep going, otherwise employ the list
            // parsing logic.
            if starts_with(&raw[idx..], "matched:") {
                let Some(matcher) = matcher else {
                    return Err(err(
                        idx,
                        "Cannot use `matched` in this context: there is no matcher to default to.".into(),
                    ));
                };
                let Some(matcher) = matcher.as_matcher() else {
                    return Err(err(
                        idx,
                        "Cannot use `matched` in this context: the matcher combines multiple matchers and has no single set of tags to default to.".into(),
                    ));
                };
                idx += "matched:".len();
                tags = modifiable_matcher_tags(matcher);
            } else {
                let mut parsed_tags = vec![];
                'tags: loop {
                    for (t, resolved) in ALL_TAGS.iter() {
                        if !starts_with(&raw[idx..], t) {
                            continue;
                        }
                        let len = t.chars().count();
                        if !matches!(raw.get(idx + len), Some(':') | Some(',') | Some('/')) {
                            continue;
                        }
                        for resolvedtag in resolved {
                            if !resolvedtag.is_modifiable() {
                                return Err(err(idx, format!("Invalid tag: {t} is not modifiable.")));
                            }
                            parsed_tags.push(*resolvedtag);
                        }
                        idx += len + 1;
                        if raw[idx - 1] == ':' || raw[idx - 1] == '/' {
                            break 'tags;
                        }
                        continue 'tags;
                    }
                    let tags_to_print = ALL_TAGS
                        .iter()
                        .filter(|(_, resolved)| resolved.iter().all(|r| r.is_modifiable()))
                        .map(|(t, _)| *t)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let feedback = if matcher.is_some() {
                        format!(
                            "Invalid tag: must be one of matched, {{{tags_to_print}}}. (And if the value is matched, it must be alone.) The next character after a tag must be ':' or ','."
                        )
                    } else {
                        format!(
                            "Invalid tag: must be one of {{{tags_to_print}}}. The next character after a tag must be ':' or ','."
                        )
                    };
                    return Err(err(idx, feedback));
                }
                tags = parsed_tags;
            }

            // And now parse the optional pattern. If the next character is a `/`, then we have an
            // explicitly empty pattern, after which we reach the end of the tags+pattern section.
            pattern = None;
            // It's possible for us to have both `tracktitle:/` (explicitly empty pattern) or
            // `tracktitle/` (inherit pattern), which we handle in the following two cases:
            if take(&raw[idx - 1..], '/', true) == (String::new(), 1) {
                if let Some(m) = single_matcher
                    && tags == m.tags
                {
                    pattern = Some(m.pattern.clone());
                }
            } else if take(&raw[idx..], '/', true) == (String::new(), 1) {
                idx += 1;
            } else {
                // And otherwise, parse the pattern! Take the earliest of a colon or slash.
                let (colon_pattern, colon_fwd) = take(&raw[idx..], ':', true);
                let (slash_pattern, slash_fwd) = take(&raw[idx..], '/', true);
                let (needle, fwd, has_flags) = if colon_fwd < slash_fwd {
                    (colon_pattern, colon_fwd, true)
                } else {
                    (slash_pattern, slash_fwd, false)
                };
                idx += fwd;

                if !needle.is_empty() {
                    // If we don't see the second colon here, that means we are looking at
                    // single-character flags. Only check this if pattern is not null though.
                    let mut case_insensitive = false;
                    if has_flags {
                        let (flags, fwd) = take(&raw[idx..], '/', true);
                        if flags.is_empty() {
                            return Err(err(
                                idx,
                                "No flags specified: Please remove this section (by deleting the colon) or specify one of the supported flags: `i` (case insensitive).".into(),
                            ));
                        }
                        for (i, flag) in flags.chars().enumerate() {
                            if flag == 'i' {
                                case_insensitive = true;
                                continue;
                            }
                            return Err(err(
                                idx + i,
                                "Unrecognized flag: Either you forgot a colon here (to end the matcher), or this is an invalid matcher flag. The only supported flag is `i` (case insensitive).".into(),
                            ));
                        }
                        idx += fwd;
                    }
                    pattern = Some(Pattern::new(&needle, case_insensitive));
                }
            }
        }

        if let Some(m) = single_matcher
            && tags.is_empty()
        {
            return Err(err(
                0,
                format!(
                    "No tags to modify: {} can only be matched on. Specify the tags to modify, like {{tags}}/{{kind}}:{{args}}.",
                    join_tags(&m.tags)
                ),
            ));
        }

        // Then let's start parsing the action!
        let rest: String = raw[idx..].iter().collect();
        let Some(action_kind) = VALID_ACTIONS
            .into_iter()
            .find(|va| rest == *va || rest.strip_prefix(va).is_some_and(|after| after.starts_with(':')))
        else {
            let mut feedback = format!("Invalid action kind: must be one of {{{}}}.", VALID_ACTIONS.join(", "));
            if idx == 0 && raw.contains(&':') {
                feedback.push_str(" If this is pointing at your pattern, you forgot to put a `/` between the matcher section and the action section.");
            }
            return Err(err(idx, feedback));
        };
        idx = (idx + action_kind.len() + 1).min(raw.len());

        // Validate that the action type is supported for the given tags.
        let single_valued_tags: Vec<Tag> = tags.iter().copied().filter(|t| t.is_single_value()).collect();
        if (action_kind == "split" || action_kind == "add") && !single_valued_tags.is_empty() {
            return Err(InvalidRuleError::Invalid(format!(
                "Single valued tags {} cannot be modified by multi-value action {action_kind}",
                join_tags(&single_valued_tags)
            )));
        }

        // The last section of an action: read it, and fail if another section follows it.
        let last_section = |idx: &mut usize, empty: &str, trailing: &str| -> Result<String> {
            let (value, fwd) = take(&raw[*idx..], ':', false);
            *idx += fwd;
            if value.is_empty() {
                return Err(err(*idx, empty.to_string()));
            }
            if *idx < raw.len() {
                return Err(err(*idx, trailing.to_string()));
            }
            Ok(value)
        };
        // The pattern and replacement sections of a sed.
        let parse_sed = |idx: &mut usize| -> Result<SedAction> {
            let (src_str, fwd) = take(&raw[*idx..], ':', false);
            if src_str.is_empty() {
                return Err(err(
                    *idx,
                    format!(
                        "Empty sed pattern found: must specify a non-empty pattern. Example: {normalized}:pattern:replacement"
                    ),
                ));
            }
            let src = SedPattern::compile(&src_str).map_err(|e| {
                err(
                    *idx,
                    format!("Failed to compile the sed pattern regex: invalid pattern: {e}"),
                )
            })?;
            *idx += fwd;

            if raw.get(*idx) != Some(&':') {
                return Err(err(
                    *idx,
                    format!(
                        "Sed replacement not found: must specify a sed replacement section. Example: {normalized}:replacement."
                    ),
                ));
            }
            *idx += 1;

            let (dst, fwd) = take(&raw[*idx..], ':', false);
            *idx += fwd;
            if *idx < raw.len() {
                return Err(err(
                    *idx,
                    "Found another section after the sed replacement, but the sed replacement must be the last section. Perhaps you meant to escape this colon?".into(),
                ));
            }
            Ok(SedAction { src, dst })
        };

        // And then parse each action kind separately.
        let behavior = match action_kind {
            "replace" => ActionBehavior::Replace(ReplaceAction {
                replacement: last_section(
                    &mut idx,
                    "Replacement not found: must specify a non-empty replacement. Use the delete action to remove a value.",
                    "Found another section after the replacement, but the replacement must be the last section. Perhaps you meant to escape this colon?",
                )?,
            }),
            "sed" => ActionBehavior::Sed(parse_sed(&mut idx)?),
            "split" => ActionBehavior::Split(SplitAction {
                delimiter: last_section(
                    &mut idx,
                    "Delimiter not found: must specify a non-empty delimiter to split on.",
                    "Found another section after the delimiter, but the delimiter must be the last section. Perhaps you meant to escape this colon?",
                )?,
            }),
            "add" => ActionBehavior::Add(AddAction {
                value: last_section(
                    &mut idx,
                    "Value not found: must specify a non-empty value to add.",
                    "Found another section after the value, but the value must be the last section. Perhaps you meant to escape this colon?",
                )?,
            }),
            "delete" => {
                if idx < raw.len() {
                    return Err(err(
                        idx,
                        "Found another section after the action kind, but the delete action has no parameters. Please remove this section.".into(),
                    ));
                }
                ActionBehavior::Delete
            }
            _ => {
                let (source_str, fwd) = take(&raw[idx..], ':', false);
                idx += fwd;
                if source_str.is_empty() {
                    return Err(err(
                        idx,
                        "Source tag not found: must specify a tag to copy from. Example: copy:tracktitle".into(),
                    ));
                }
                let Some(source) = COPYABLE_TAGS.iter().copied().find(|t| t.as_str() == source_str) else {
                    return Err(err(
                        idx,
                        format!("Invalid source tag: must be one of {{{}}}.", join_tags(&COPYABLE_TAGS)),
                    ));
                };
                // Parse the optional sed transform, which mirrors the sed action's grammar.
                let mut sed = None;
                if idx < raw.len() {
                    // There is more input; it must be a sed section. The character at idx is the
                    // colon that terminated the source tag.
                    idx += 1;
                    if !starts_with(&raw[idx..], "sed:") {
                        return Err(err(
                            idx,
                            "Unsupported transform: the only transform supported after the source tag is `sed`. Example: copy:tracktitle:sed:pattern:replacement".into(),
                        ));
                    }
                    idx += "sed:".len();
                    sed = Some(parse_sed(&mut idx)?);
                }
                // Copying a multi-valued source into a single-valued destination would corrupt
                // data, so reject it with a helpful error.
                if !source.is_single_value() && !single_valued_tags.is_empty() {
                    return Err(InvalidRuleError::Invalid(format!(
                        "Cannot copy multi-valued source tag {source} into single-valued tag(s) {}",
                        join_tags(&single_valued_tags)
                    )));
                }
                ActionBehavior::Copy(CopyAction { source, sed })
            }
        };

        let action = Action::new(tags, behavior, pattern);
        log::debug!("Parsed rule action raw={normalized:?} matcher={matcher:?} as action={action:?}");
        Ok(action)
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut r = stringify_tags(&self.tags);
        if let Some(pattern) = &self.pattern {
            r.push(':');
            r.push_str(&pattern.to_string());
        }
        if !r.is_empty() {
            r.push('/');
        }
        let push_sed = |r: &mut String, sed: &SedAction| {
            r.push(':');
            r.push_str(&escape(&sed.src.pattern));
            r.push(':');
            r.push_str(&escape(&sed.dst));
        };
        match &self.behavior {
            ActionBehavior::Replace(x) => {
                r.push_str("replace:");
                r.push_str(&x.replacement);
            }
            ActionBehavior::Sed(x) => {
                r.push_str("sed");
                push_sed(&mut r, x);
            }
            ActionBehavior::Split(x) => {
                r.push_str("split:");
                r.push_str(&x.delimiter);
            }
            ActionBehavior::Add(_) => r.push_str("add"),
            ActionBehavior::Delete => r.push_str("delete"),
            ActionBehavior::Copy(x) => {
                r.push_str("copy:");
                r.push_str(x.source.as_str());
                if let Some(sed) = &x.sed {
                    r.push_str(":sed");
                    push_sed(&mut r, sed);
                }
            }
        }
        f.write_str(&r)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub matcher: MatcherExpression,
    pub actions: Vec<Action>,
    pub ignore: Vec<MatcherExpression>,
}

impl Rule {
    pub fn parse(matcher: &str, actions: &[String], ignore: &[String]) -> Result<Rule> {
        let parsed_matcher = Matcher::parse(matcher, "matcher")?;
        let actions = actions
            .iter()
            .enumerate()
            .map(|(i, a)| Action::parse(a, Some(i + 1), Some(&parsed_matcher)))
            .collect::<Result<Vec<_>>>()?;
        let ignore = ignore
            .iter()
            .map(|v| Matcher::parse(v, "ignore"))
            .collect::<Result<Vec<_>>>()?;
        Ok(Rule {
            matcher: parsed_matcher,
            actions,
            ignore,
        })
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "matcher={}", shell_quote(&self.matcher.to_string()))?;
        for action in &self.actions {
            write!(f, " action={}", shell_quote(&action.to_string()))?;
        }
        Ok(())
    }
}

/// Quote a string so that a Unix shell reads it as one word, like Python's `shlex.quote`.
pub fn shell_quote(x: &str) -> String {
    if !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
        return x.to_string();
    }
    format!("'{}'", x.replace('\'', "'\"'\"'"))
}

/// Reads until the next unescaped `until` or end of string is found. Returns the read string and
/// the number of characters consumed from the input. `until` is counted (in the returned count) as
/// consumed if `consume_until` is true, though it is never included in the returned string.
///
/// The returned string is unescaped; that is, `//` become `/` and `::` become `:`.
pub fn take(x: &[char], until: char, consume_until: bool) -> (String, usize) {
    // Loop until we find an unescaped `until`.
    let mut matched = String::new();
    let mut fwd = 0;
    loop {
        let (m, f) = take_escaped(&x[fwd..], until, consume_until);
        matched.push_str(&m.replace("::", ":").replace("//", "/"));
        fwd += f;

        let next_idx = fwd + usize::from(!consume_until);
        if x.get(next_idx) != Some(&until) {
            break;
        }
        matched.push(until);
        fwd = next_idx + 1;
    }
    (matched, fwd)
}

/// Do not use this function directly: use `take`.
fn take_escaped(x: &[char], until: char, consume_until: bool) -> (String, usize) {
    let mut r = String::new();
    let mut escaped: Option<char> = None;
    let mut seen_idx = 0;
    for &c in x {
        if c == until {
            if consume_until {
                seen_idx += 1;
            }
            break;
        }
        // We have a potential escape here. Store the escaped character to verify it in the next
        // iteration.
        if (c == ':' || c == '/') && escaped.is_none() {
            escaped = Some(c);
            seen_idx += 1;
            continue;
        }
        // If this is true, then nothing was actually escaped. Write the first character and the
        // second character to the output.
        if let Some(e) = escaped
            && c != e
        {
            r.push(e);
            escaped = None;
        }
        r.push(c);
        seen_idx += 1;
    }
    (r, seen_idx)
}

/// Escape the special characters in a string.
pub fn escape(x: &str) -> String {
    x.replace(':', "::").replace('/', "//")
}

/// Basically a `tags.join(",")`, except we collapse aliases down to their shorthand form.
pub fn stringify_tags(tags_input: &[Tag]) -> String {
    let mut tags: Vec<&str> = tags_input.iter().map(|t| t.as_str()).collect();
    for alias in ["artist", "trackartist", "releaseartist"] {
        let resolved: Vec<&str> = ALL_TAGS
            .iter()
            .find(|(t, _)| *t == alias)
            .map(|(_, resolved)| resolved.iter().map(|t| t.as_str()).collect())
            .unwrap_or_default();
        if resolved.iter().all(|x| tags.contains(x)) {
            let idx = tags.iter().position(|x| *x == resolved[0]).unwrap_or(0);
            // Python's list.remove drops the first occurrence of each, which shifts the index
            // only for the occurrences before it; the first resolved tag is at or after `idx`.
            let before = tags[..idx].iter().filter(|x| resolved.contains(x)).count();
            for x in &resolved {
                if let Some(i) = tags.iter().position(|t| t == x) {
                    tags.remove(i);
                }
            }
            tags.insert((idx - before).min(tags.len()), alias);
        }
    }
    tags.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MISSING_OPERATOR: &str = "Expected `and` or `or` between matchers. If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted.";

    fn syntax_error<T: fmt::Debug>(result: Result<T>) -> (usize, String) {
        match result {
            Err(InvalidRuleError::Syntax(e)) => (e.index, e.feedback),
            other => panic!("expected a syntax error, got {other:?}"),
        }
    }

    #[test]
    fn test_take() {
        let take = |x: &str, until: char| take(&x.chars().collect::<Vec<_>>(), until, true);
        assert_eq!(take("hello", ':'), ("hello".to_string(), 5));
        assert_eq!(take("hello:hi", ':'), ("hello".to_string(), 6));
        assert_eq!(take("h::lo:hi", ':'), ("h:lo".to_string(), 6));
        assert_eq!(take("h:://lo:hi", ':'), ("h:/lo".to_string(), 8));
        assert_eq!(take("h::lo/hi", '/'), ("h:lo".to_string(), 6));
        assert_eq!(take("h:://lo/hi", '/'), ("h:/lo".to_string(), 8));
    }

    #[test]
    fn test_matcher_parse_round_trips() {
        let cases = [
            ("tracktitle:Track", "tracktitle:Track"),
            ("'tracktitle:^Track 1$'", "\"tracktitle:^Track 1$\""),
            ("artist:foo:i", "artist:foo:i"),
            ("genre:a and genre:b or genre:c", "genre:a and genre:b or genre:c"),
            ("genre:a and (genre:b or genre:c)", "genre:a and (genre:b or genre:c)"),
            ("not genre:a", "not genre:a"),
            ("not (genre:a or not label:b)", "not (genre:a or not label:b)"),
            ("tracktitle:a::b", "tracktitle:a::b"),
            ("tracktitle:a//b", "tracktitle:a//b"),
            ("\"tracktitle:say \"\"hi\"\"\"", "\"tracktitle:say \"\"hi\"\"\""),
            ("'tracktitle:it''s'", "\"tracktitle:it's\""),
            ("tracktitle:é and genre:ポップ", "tracktitle:é and genre:ポップ"),
            ("tracktitle,releasetitle:x", "tracktitle,releasetitle:x"),
            ("trackartist[main]:x", "trackartist[main]:x"),
            ("genre:AND", "genre:AND"),
            ("releasetitle:^$", "releasetitle:^$"),
        ];
        for (raw, expected) in cases {
            let parsed = Matcher::parse(raw, "matcher").unwrap_or_else(|e| panic!("{raw}: {e}"));
            assert_eq!(parsed.to_string(), expected, "{raw}");
            // The string of a matcher parses back to the same matcher.
            assert_eq!(Matcher::parse(expected, "matcher").unwrap(), parsed, "{raw}");
        }
    }

    #[test]
    fn test_matcher_parse_structure() {
        // `and` binds tighter than `or`, and `not` binds tighter than both.
        let parsed = Matcher::parse("genre:a or not genre:b and 'label:c d':i", "matcher").unwrap();
        let matcher = |tag, needle: &str, case_insensitive| {
            MatcherExpression::Matcher(Matcher::new([tag], Pattern::new(needle, case_insensitive)))
        };
        assert_eq!(
            parsed,
            MatcherExpression::Or(vec![
                matcher(Tag::Genre, "a", false),
                MatcherExpression::And(vec![
                    MatcherExpression::Not(Box::new(matcher(Tag::Genre, "b", false))),
                    matcher(Tag::Label, "c d", true),
                ]),
            ])
        );
        assert_eq!(parsed.list_matchers(false).len(), 2);
        assert_eq!(parsed.list_matchers(true).len(), 3);

        // The escapes are resolved in the pattern, and the anchors are taken out of it.
        let parsed = Matcher::parse("tracktitle:^a::b//c$", "matcher").unwrap();
        let pattern = &parsed.as_matcher().unwrap().pattern;
        assert_eq!(pattern.needle, "a:b/c");
        assert!(pattern.strict_start && pattern.strict_end);
    }

    #[test]
    fn test_matcher_parse_errors() {
        // The index of an error counts characters, not bytes.
        let cases = [
            ("tracktitle:^Track 1$", 18, MISSING_OPERATOR),
            ("tracktitle", 10, "Expected to find ',' or ':', found end of string."),
            (
                "tracktitle:Track:x",
                17,
                "Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).",
            ),
            ("genre:a and", 11, "Expected a matcher, found end of string."),
            (
                "and genre:a",
                0,
                "Expected a matcher, found the `and` operator. To match on this word, wrap the matcher in quotes.",
            ),
            ("genre:a genre:b", 8, MISSING_OPERATOR),
            ("(genre:a", 0, "Unclosed parenthesis: no closing parenthesis found."),
            (
                "genre:a)",
                7,
                "Unmatched closing parenthesis: no opening parenthesis found.",
            ),
            ("()", 1, "Expected a matcher, found a closing parenthesis."),
            (
                "genre:\"abc",
                6,
                "Unterminated quote: no closing \" found. To match a literal \", double it inside of a quoted section, like \"tracktitle:a\"\"b\".",
            ),
            ("tracktitle:é and", 16, "Expected a matcher, found end of string."),
            (
                "tracktitle:日本語 and (genre:ポップ",
                19,
                "Unclosed parenthesis: no closing parenthesis found.",
            ),
        ];
        for (raw, index, feedback) in cases {
            assert_eq!(
                syntax_error(Matcher::parse(raw, "matcher")),
                (index, feedback.to_string()),
                "{raw}"
            );
        }
        for raw in ["", "nope:Track"] {
            let (index, feedback) = syntax_error(Matcher::parse(raw, "matcher"));
            assert_eq!(index, 0, "{raw}");
            assert!(
                feedback.starts_with("Invalid tag: must be one of {tracktitle, "),
                "{raw}"
            );
        }
    }

    #[test]
    fn test_syntax_error_points_at_the_character() {
        let Err(InvalidRuleError::Syntax(e)) = Matcher::parse("genre:a)", "matcher") else {
            panic!("expected a syntax error");
        };
        assert_eq!(
            e.to_string(),
            "Failed to parse matcher, invalid syntax:\n\n    genre:a)\n           ^\n           Unmatched closing parenthesis: no opening parenthesis found.\n"
        );
    }

    #[test]
    fn test_action_parse_round_trips() {
        let matcher = Matcher::parse("tracktitle:Track", "matcher").unwrap();
        let cases = [
            // An action without tags acts on the tags of the matcher.
            ("replace:x", "tracktitle:Track/replace:x"),
            ("tracktitle/replace:a;b", "tracktitle:Track/replace:a;b"),
            ("genre/replace:a;b", "genre/replace:a;b"),
            (
                "sed:(\\d+)\\. (.*):\\2 \\1",
                "tracktitle:Track/sed:(\\d+)\\. (.*):\\2 \\1",
            ),
            ("tracktitle/sed:a::b:c", "tracktitle:Track/sed:a::b:c"),
            ("genre/split: / ", "genre/split: / "),
            ("delete", "tracktitle:Track/delete"),
            ("genre/delete", "genre/delete"),
            ("tracktitle:x/replace:y", "tracktitle:x/replace:y"),
            ("genre:^a$:i/delete", "genre:^a$:i/delete"),
            ("copy:releasetitle", "tracktitle:Track/copy:releasetitle"),
            ("genre/copy:label", "genre/copy:label"),
            ("genre/copy:tracktitle", "genre/copy:tracktitle"),
            ("media/replace:CD", "media/replace:CD"),
            ("releasetitle/sed:é:日本", "releasetitle/sed:é:日本"),
        ];
        for (raw, expected) in cases {
            let parsed = Action::parse(raw, Some(1), Some(&matcher)).unwrap_or_else(|e| panic!("{raw}: {e}"));
            assert_eq!(parsed.to_string(), expected, "{raw}");
        }

        let rule = Rule::parse(
            "tracktitle:Track",
            &["replace:x".to_string(), "genre/delete".to_string()],
            &["genre:z".to_string()],
        )
        .unwrap();
        assert_eq!(rule.actions.len(), 2);
        assert_eq!(rule.ignore.len(), 1);
        assert_eq!(
            rule.to_string(),
            "matcher=tracktitle:Track action=tracktitle:Track/replace:x action=genre/delete"
        );
    }

    #[test]
    fn test_action_parse_errors() {
        let matcher = Matcher::parse("tracktitle:Track", "matcher").unwrap();
        let cases = [
            (
                "",
                0,
                "Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.",
            ),
            (
                "foo",
                0,
                "Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.",
            ),
            (
                "tracktitle/hello:x",
                11,
                "Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.",
            ),
            (
                "sed:invalid",
                11,
                "Sed replacement not found: must specify a sed replacement section. Example: sed:invalid:replacement.",
            ),
            (
                "replace",
                7,
                "Replacement not found: must specify a non-empty replacement. Use the delete action to remove a value.",
            ),
            (
                "delete:x",
                7,
                "Found another section after the action kind, but the delete action has no parameters. Please remove this section.",
            ),
            (
                "copy",
                4,
                "Source tag not found: must specify a tag to copy from. Example: copy:tracktitle",
            ),
            (
                "tracktitle/sed:a:b:c",
                18,
                "Found another section after the sed replacement, but the sed replacement must be the last section. Perhaps you meant to escape this colon?",
            ),
        ];
        for (raw, index, feedback) in cases {
            assert_eq!(
                syntax_error(Action::parse(raw, Some(1), Some(&matcher))),
                (index, feedback.to_string()),
                "{raw}"
            );
        }
        let (index, feedback) = syntax_error(Action::parse("tracktitle/copy:nope", Some(1), Some(&matcher)));
        assert_eq!(index, 20);
        assert!(feedback.starts_with("Invalid source tag: must be one of {tracktitle, "));

        // A multi-value action cannot act on a single-valued tag.
        for raw in ["split:x", "add:x", "tracktitle/add:x"] {
            match Action::parse(raw, Some(1), Some(&matcher)) {
                Err(InvalidRuleError::Invalid(message)) => assert_eq!(
                    message,
                    format!(
                        "Single valued tags tracktitle cannot be modified by multi-value action {}",
                        if raw.contains("split") { "split" } else { "add" }
                    )
                ),
                other => panic!("{raw}: expected an invalid rule, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_translate_python_regex() {
        assert_eq!(translate_python_regex(r"(?P<x>a)(?P=x)\Z"), r"(?P<x>a)\k<x>\z");
        assert_eq!(translate_python_regex(r"\\Z é(?P="), r"\\Z é(?P=");
        assert!(SedPattern::compile("invalid[").is_err());
    }

    const INVALID_TAG: &str = "Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, tracktotal, discnumber, disctotal, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, recordingdate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, collage, playlist, artist}. The next character after a tag must be ':' or ','.";

    fn parse(raw: &str) -> MatcherExpression {
        Matcher::parse(raw, "matcher").unwrap_or_else(|e| panic!("{raw}: {e}"))
    }

    /// A matcher of the pattern on the tags, as an expression.
    fn m<const N: usize>(tags: [Tag; N], needle: &str) -> MatcherExpression {
        MatcherExpression::Matcher(Matcher::new(tags, Pattern::new(needle, false)))
    }

    fn and<const N: usize>(operands: [MatcherExpression; N]) -> MatcherExpression {
        MatcherExpression::And(operands.to_vec())
    }

    fn or<const N: usize>(operands: [MatcherExpression; N]) -> MatcherExpression {
        MatcherExpression::Or(operands.to_vec())
    }

    fn not(operand: MatcherExpression) -> MatcherExpression {
        MatcherExpression::Not(Box::new(operand))
    }

    /// Assert that the matcher fails to parse, with the caret under the character at `index` of
    /// the matcher and the feedback under the caret.
    #[track_caller]
    fn assert_matcher_error(raw: &str, index: usize, feedback: &str) {
        let Err(InvalidRuleError::Syntax(e)) = Matcher::parse(raw, "matcher") else {
            panic!("expected a syntax error for {raw}");
        };
        let indent = " ".repeat(index);
        assert_eq!(
            e.to_string(),
            format!("Failed to parse matcher, invalid syntax:\n\n    {raw}\n    {indent}^\n    {indent}{feedback}\n")
        );
    }

    #[test]
    fn test_rule_str() {
        let rule = |matcher: &str, action: &str| Rule::parse(matcher, &[action.to_string()], &[]).unwrap().to_string();
        assert_eq!(
            rule("tracktitle:Track", "releaseartist,genre/replace:lalala"),
            "matcher=tracktitle:Track action=releaseartist,genre/replace:lalala"
        );
        // Rules are quoted properly.
        assert_eq!(
            rule("'tracktitle,releaseartist,genre::: '", "sed::::; "),
            r#"matcher='"tracktitle,releaseartist,genre::: "' action='tracktitle,releaseartist,genre::: /sed::::; '"#
        );
        // The matcher of an action is printed when it is not the matcher of the rule.
        assert_eq!(
            rule("tracktitle:Track", "genre:lala/replace:lalala"),
            "matcher=tracktitle:Track action=genre:lala/replace:lalala"
        );
        assert_eq!(
            rule("genre:b", "genre:h/replace:hi"),
            "matcher=genre:b action=genre:h/replace:hi"
        );
    }

    #[test]
    fn test_rule_parse_matcher() {
        let pattern = |needle: &str, strict_start, strict_end, case_insensitive| Pattern {
            needle: needle.to_string(),
            strict_start,
            strict_end,
            case_insensitive,
        };
        let matcher = |tags: &[Tag], pattern: Pattern| MatcherExpression::Matcher(Matcher::new(tags.to_vec(), pattern));
        let title = [Tag::TrackTitle];
        let both = [Tag::TrackTitle, Tag::TrackNumber];
        assert_eq!(
            parse("tracktitle:Track"),
            matcher(&title, pattern("Track", false, false, false))
        );
        assert_eq!(
            parse("tracktitle,tracknumber:Track"),
            matcher(&both, pattern("Track", false, false, false))
        );
        assert_eq!(
            parse("tracktitle,tracknumber:Tr::ck"),
            matcher(&both, pattern("Tr:ck", false, false, false))
        );
        assert_eq!(
            parse("tracktitle,tracknumber:Track:i"),
            matcher(&both, pattern("Track", false, false, true))
        );
        assert_eq!(parse("tracktitle:"), matcher(&title, pattern("", false, false, false)));

        assert_eq!(
            parse("tracktitle:^Track"),
            matcher(&title, pattern("Track", true, false, false))
        );
        assert_eq!(
            parse("tracktitle:Track$"),
            matcher(&title, pattern("Track", false, true, false))
        );
        // An escaped anchor is part of the needle.
        assert_eq!(
            parse(r"tracktitle:\^Track"),
            matcher(&title, pattern("^Track", false, false, false))
        );
        assert_eq!(
            parse(r"tracktitle:Track\$"),
            matcher(&title, pattern("Track$", false, false, false))
        );
        assert_eq!(
            parse(r"tracktitle:\^Track\$"),
            matcher(&title, pattern("^Track$", false, false, false))
        );
        for raw in [r"tracktitle:\^Track", r"tracktitle:Track\$", r"tracktitle:\^Track\$"] {
            assert_eq!(parse(raw).to_string(), raw);
        }

        assert_matcher_error("tracknumber^Track$", 0, INVALID_TAG);
        assert_matcher_error("tracknumber", 11, "Expected to find ',' or ':', found end of string.");
        assert_matcher_error(
            "tracktitle:Tr:ck",
            14,
            "Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).",
        );
        assert_matcher_error(
            "tracktitle:hi:i:hihi",
            16,
            "Extra input found after end of matcher. Perhaps you meant to escape this colon?",
        );
    }

    #[test]
    fn test_rule_parse_matcher_expression() {
        let a = m([Tag::Genre], "a");
        let b = m([Tag::Genre], "b");
        let c = m([Tag::Label], "c");

        assert_eq!(parse("genre:a and genre:b"), and([a.clone(), b.clone()]));
        assert_eq!(parse("genre:a or genre:b"), or([a.clone(), b.clone()]));
        assert_eq!(parse("not genre:a"), not(a.clone()));
        assert_eq!(parse("not not genre:a"), not(not(a.clone())));
        assert_eq!(
            parse("genre:a and genre:b and label:c"),
            and([a.clone(), b.clone(), c.clone()])
        );
        // `not` binds tighter than `and`, which binds tighter than `or`.
        assert_eq!(
            parse("genre:a or genre:b and not label:c"),
            or([a.clone(), and([b.clone(), not(c.clone())])])
        );
        assert_eq!(
            parse("not genre:a and genre:b or label:c"),
            or([and([not(a.clone()), b.clone()]), c.clone()])
        );
        // Parentheses group, and do not need spaces around them.
        assert_eq!(
            parse("(genre:a or genre:b) and label:c"),
            and([or([a.clone(), b.clone()]), c.clone()])
        );
        assert_eq!(
            parse("not(genre:a or genre:b)and label:c"),
            and([not(or([a.clone(), b.clone()])), c.clone()])
        );
        assert_eq!(parse("((genre:a))"), a);
        assert_eq!(parse("  genre:a \t and\ngenre:b\n"), and([a.clone(), b.clone()]));
        assert_eq!(parse("genre:a and \"genre:b\"  "), and([a.clone(), b.clone()]));
        assert_eq!(parse("genre:a and\n\"genre:b\"\n"), and([a.clone(), b.clone()]));

        // Quotes can open and close anywhere inside of a matcher, and both kinds of quotes work.
        let dream_pop = m([Tag::Genre], "Dream Pop");
        for raw in [
            "\"genre:Dream Pop\"",
            "genre:\"Dream Pop\"",
            "genre:Dream\" Pop\"",
            "genre:Dream' 'Pop",
        ] {
            assert_eq!(parse(raw), dream_pop, "{raw}");
        }
        assert_eq!(
            parse("gen\"re:Dream \"Pop and not \"label:c\""),
            and([dream_pop.clone(), not(c.clone())])
        );
        assert_eq!(
            parse("\"genre:^Dream Pop$:i\""),
            MatcherExpression::Matcher(Matcher::new(
                [Tag::Genre],
                Pattern {
                    needle: "Dream Pop".to_string(),
                    strict_start: true,
                    strict_end: true,
                    case_insensitive: true,
                }
            ))
        );
        // Parentheses and operators inside of quotes are literal.
        let title = |needle: &str| m([Tag::TrackTitle], needle);
        assert_eq!(parse("tracktitle:\"Track (Live)\""), title("Track (Live)"));
        assert_eq!(parse("tracktitle:\"and\""), title("and"));
        assert_eq!(
            parse("tracktitle:and and tracktitle:not"),
            and([title("and"), title("not")])
        );
        // A doubled quote is a literal quote inside quotes of the same kind. The other kind is literal.
        assert_eq!(parse("tracktitle:\"say \"\"hi\"\"\""), title("say \"hi\""));
        assert_eq!(parse("tracktitle:'it''s'"), title("it's"));
        assert_eq!(parse("tracktitle:\"it's\""), title("it's"));
        assert_eq!(parse("tracktitle:'say \"hi\"'"), title("say \"hi\""));
        assert_eq!(parse("tracktitle:\"\""), title(""));
        // The other escapes still apply inside of quotes.
        assert_eq!(parse("\"tracktitle:a :: b\""), title("a : b"));

        // Expressions print back as an equivalent expression.
        for (raw, printed) in [
            ("genre:a and (genre:b or label:c)", "genre:a and (genre:b or label:c)"),
            ("(genre:a and genre:b) or label:c", "genre:a and genre:b or label:c"),
            ("not (genre:a and genre:b)", "not (genre:a and genre:b)"),
            ("genre:Dream' Pop' or not label:c", "\"genre:Dream Pop\" or not label:c"),
            ("tracktitle:'say \"hi\"'", "\"tracktitle:say \"\"hi\"\"\""),
            ("tracktitle:'(a)'", "\"tracktitle:(a)\""),
        ] {
            assert_eq!(parse(raw).to_string(), printed, "{raw}");
            assert_eq!(parse(printed), parse(raw), "{raw}");
        }

        assert_matcher_error("genre:Dream Pop", 12, MISSING_OPERATOR);
        assert_matcher_error("genre:a and", 11, "Expected a matcher, found end of string.");
        assert_matcher_error(
            "genre:a or and genre:b",
            11,
            "Expected a matcher, found the `and` operator. To match on this word, wrap the matcher in quotes.",
        );
        assert_matcher_error(
            "genre:a and (genre:b or label:c",
            12,
            "Unclosed parenthesis: no closing parenthesis found.",
        );
        assert_matcher_error(
            "genre:a or genre:b)",
            18,
            "Unmatched closing parenthesis: no opening parenthesis found.",
        );
        assert_matcher_error("genre:a and ()", 13, "Expected a matcher, found a closing parenthesis.");
        assert_matcher_error(
            "genre:a and tracktitle:Don't",
            26,
            "Unterminated quote: no closing ' found. To match a literal ', double it inside of a quoted section, like 'tracktitle:a''b'.",
        );
        // Whitespace was part of the pattern before matchers were quoted, so it is not silently dropped.
        assert_matcher_error(
            "tracktitle:^Intro ",
            17,
            "Trailing whitespace found. If it is part of the pattern, wrap the matcher in quotes. Otherwise, remove it.",
        );
        // The caret points at the right character of the input even when quotes shift the matcher.
        assert_matcher_error(
            "genre:a and \"genre\":\"Dream Pop\":z",
            32,
            "Unrecognized flag: Please specify one of the supported flags: `i` (case insensitive).",
        );
        assert_matcher_error(
            "genre:a and \"Dream Pop\"",
            13,
            &format!(
                "{INVALID_TAG} If this is part of a pattern, wrap the matcher in quotes: matchers with spaces or parentheses must be quoted."
            ),
        );
    }

    #[test]
    fn test_rule_parse_matcher_expression_negation() {
        let a = m([Tag::Genre], "a");
        let b = m([Tag::Genre], "b");
        let c = m([Tag::Label], "c");
        let d = m([Tag::Label], "d");

        // `not` applies to the matcher or the parenthesized group right after it, and nothing more.
        assert_eq!(parse("not (genre:a and genre:b)"), not(and([a.clone(), b.clone()])));
        assert_eq!(parse("not (genre:a or genre:b)"), not(or([a.clone(), b.clone()])));
        assert_eq!(parse("not genre:a and genre:b"), and([not(a.clone()), b.clone()]));
        assert_eq!(parse("not genre:a or genre:b"), or([not(a.clone()), b.clone()]));
        assert_eq!(
            parse("not genre:a and not genre:b"),
            and([not(a.clone()), not(b.clone())])
        );
        assert_eq!(
            parse("not genre:a or not genre:b"),
            or([not(a.clone()), not(b.clone())])
        );
        // Negations are kept as written: they are neither collapsed nor distributed.
        assert_eq!(parse("not not genre:a"), not(not(a.clone())));
        assert_eq!(parse("not not not genre:a"), not(not(not(a.clone()))));
        assert_eq!(parse("not(not(genre:a))"), not(not(a.clone())));
        assert_eq!(parse("not\ngenre:a"), not(a.clone()));
        let nested = parse("genre:a and not (genre:b or not (label:c and not label:d))");
        assert_eq!(
            nested,
            and([a.clone(), not(or([b.clone(), not(and([c.clone(), not(d.clone())]))]))])
        );
        assert_eq!(
            nested.to_string(),
            "genre:a and not (genre:b or not (label:c and not label:d))"
        );
        assert_eq!(parse("not(not(genre:a))").to_string(), "not not genre:a");
        assert_eq!(
            parse("not (genre:a or genre:b) and label:c").to_string(),
            "not (genre:a or genre:b) and label:c"
        );
        assert_eq!(parse("not ((genre:a))").to_string(), "not genre:a");

        // The matchers of an expression are listed in order. A matcher is negated if it is under an
        // odd number of `not`s, however deeply those are nested.
        let listed = |expression: &MatcherExpression, include_negated: bool| -> Vec<MatcherExpression> {
            expression
                .list_matchers(include_negated)
                .into_iter()
                .map(|x| MatcherExpression::Matcher(x.clone()))
                .collect()
        };
        let positive = |raw: &str| listed(&parse(raw), false);
        assert_eq!(listed(&nested, true), [a.clone(), b.clone(), c.clone(), d.clone()]);
        assert_eq!(listed(&nested, false), [a.clone(), c.clone()]);
        assert_eq!(listed(&a, false), std::slice::from_ref(&a));
        assert_eq!(positive("not genre:a"), []);
        assert_eq!(positive("not not genre:a"), std::slice::from_ref(&a));
        assert_eq!(positive("not not not genre:a"), []);
        assert_eq!(positive("not (genre:a and genre:b)"), []);
        assert_eq!(
            positive("not (genre:a or not genre:b) or label:c"),
            [b.clone(), c.clone()]
        );
        // The same matcher written twice is two matchers, one of which may be negated.
        assert_eq!(positive("genre:a and not genre:a"), std::slice::from_ref(&a));

        // Expressions that are logically equivalent evaluate the same for every combination of
        // matches of the needles a, b, and c.
        fn evaluate(expression: &MatcherExpression, matching: &[&str]) -> bool {
            match expression {
                MatcherExpression::Matcher(x) => matching.contains(&x.pattern.needle.as_str()),
                MatcherExpression::And(operands) => operands.iter().all(|x| evaluate(x, matching)),
                MatcherExpression::Or(operands) => operands.iter().any(|x| evaluate(x, matching)),
                MatcherExpression::Not(operand) => !evaluate(operand, matching),
            }
        }
        let truth_table = |raw: &str| -> Vec<bool> {
            let expression = parse(raw);
            (0..8)
                .map(|bits| {
                    let matching: Vec<&str> = ["a", "b", "c"]
                        .into_iter()
                        .enumerate()
                        .filter(|(i, _)| bits & (1 << i) != 0)
                        .map(|(_, needle)| needle)
                        .collect();
                    evaluate(&expression, &matching)
                })
                .collect()
        };
        for (left, right) in [
            // De Morgan.
            ("not (genre:a and genre:b)", "not genre:a or not genre:b"),
            ("not (genre:a or genre:b)", "not genre:a and not genre:b"),
            (
                "not (genre:a and genre:b and label:c)",
                "not genre:a or not genre:b or not label:c",
            ),
            (
                "not (genre:a or genre:b or label:c)",
                "not genre:a and not genre:b and not label:c",
            ),
            ("not (genre:a and not genre:b)", "not genre:a or genre:b"),
            ("not (not genre:a or not genre:b)", "genre:a and genre:b"),
            (
                "not (genre:a or genre:b and label:c)",
                "not genre:a and (not genre:b or not label:c)",
            ),
            // Double negation.
            ("not not genre:a", "genre:a"),
            ("not not not genre:a", "not genre:a"),
            ("not not (genre:a or genre:b)", "genre:a or genre:b"),
            // Precedence: `not` binds tighter than `and`, which binds tighter than `or`.
            (
                "not genre:a and genre:b or label:c",
                "((not genre:a) and genre:b) or label:c",
            ),
            (
                "genre:a or genre:b and not label:c",
                "genre:a or (genre:b and (not label:c))",
            ),
        ] {
            assert_eq!(truth_table(left), truth_table(right), "{left} and {right}");
        }
        assert_eq!(truth_table("genre:a and not genre:a"), [false; 8]);
        assert_eq!(truth_table("genre:a or not genre:a"), [true; 8]);
        // And the ones that are not equivalent do not.
        assert_ne!(
            truth_table("not (genre:a and genre:b)"),
            truth_table("not genre:a and not genre:b")
        );
        assert_ne!(
            truth_table("not genre:a and genre:b"),
            truth_table("not (genre:a and genre:b)")
        );
        assert_ne!(
            truth_table("(genre:a or genre:b) and label:c"),
            truth_table("genre:a or genre:b and label:c")
        );
    }

    #[test]
    fn test_rule_parse_matcher_expression_errors() {
        // The displayed line, the index of the caret in it, and the start of the feedback.
        fn err(raw: &str) -> String {
            let Err(InvalidRuleError::Syntax(e)) = Matcher::parse(raw, "matcher") else {
                panic!("expected a syntax error for {raw:?}");
            };
            let text = e.to_string();
            let lines: Vec<&str> = text.split('\n').collect();
            assert_eq!(lines[0], "Failed to parse matcher, invalid syntax:");
            assert_eq!(lines[2], format!("    {}", e.rule));
            // The caret is under the character at its index of the displayed line.
            assert_eq!(lines[3].chars().position(|c| c == '^'), Some(e.index + 4));
            let feedback = e.feedback.split('.').next().unwrap().split(':').next().unwrap();
            format!("{}|{}|{feedback}", e.rule, e.index)
        }
        const BETWEEN: &str = "Expected `and` or `or` between matchers";

        // Operators are lowercase words on their own: anything else is a matcher.
        assert_eq!(err("genre:a AND genre:b"), format!("genre:a AND genre:b|8|{BETWEEN}"));
        assert_eq!(err("genre:a andgenre:b"), format!("genre:a andgenre:b|8|{BETWEEN}"));
        assert_eq!(err("notgenre:a"), "notgenre:a|0|Invalid tag");
        assert_eq!(err("no't' genre:a"), "no't' genre:a|0|Invalid tag");
        assert_eq!(err("'and'"), "'and'|1|Invalid tag");
        assert_eq!(parse("genre:and"), m([Tag::Genre], "and"));
        assert_eq!(parse("genre:a\tor\tgenre:b"), parse("genre:a or genre:b"));
        // Operators need their operands.
        assert_eq!(err("not"), "not|3|Expected a matcher, found end of string");
        assert_eq!(
            err("genre:a and not"),
            "genre:a and not|15|Expected a matcher, found end of string"
        );
        assert_eq!(
            err("genre:a or"),
            "genre:a or|10|Expected a matcher, found end of string"
        );
        assert_eq!(
            err("or genre:a"),
            "or genre:a|0|Expected a matcher, found the `or` operator"
        );
        assert_eq!(
            err("not and genre:a"),
            "not and genre:a|4|Expected a matcher, found the `and` operator"
        );
        assert_eq!(
            err("genre:a and not or genre:b"),
            "genre:a and not or genre:b|16|Expected a matcher, found the `or` operator"
        );
        // `not` is not a binary operator, and matchers do not combine without an operator.
        assert_eq!(err("genre:a not genre:b"), format!("genre:a not genre:b|8|{BETWEEN}"));
        assert_eq!(err("genre:a (genre:b)"), format!("genre:a (genre:b)|8|{BETWEEN}"));
        assert_eq!(err("(genre:a) genre:b"), format!("(genre:a) genre:b|10|{BETWEEN}"));
        // Parentheses are balanced, and unquoted parentheses are never part of a pattern.
        assert_eq!(err("((genre:a)"), "((genre:a)|0|Unclosed parenthesis");
        assert_eq!(
            err("not (genre:a and (genre:b or label:c)"),
            "not (genre:a and (genre:b or label:c)|4|Unclosed parenthesis"
        );
        assert_eq!(err("(genre:a))"), "(genre:a))|9|Unmatched closing parenthesis");
        assert_eq!(err("tracktitle:a)b"), "tracktitle:a)b|12|Unmatched closing parenthesis");
        assert_eq!(err("tracktitle:a(b"), format!("tracktitle:a(b|12|{BETWEEN}"));
        assert_eq!(err("()"), "()|1|Expected a matcher, found a closing parenthesis");
        // Empty input and empty quotes are not matchers.
        assert_eq!(err(""), "|0|Invalid tag");
        assert_eq!(err("   "), "   |0|Invalid tag");
        assert_eq!(err("genre:a and ''"), "genre:a and ''|14|Invalid tag");
        assert_eq!(err("genre:a \""), "genre:a \"|8|Unterminated quote");
        assert_eq!(
            err("genre:a and 'label:b"),
            "genre:a and 'label:b|12|Unterminated quote"
        );
        // A quote of one kind does not close a quote of the other kind.
        assert_eq!(err("genre:\"a'"), "genre:\"a'|6|Unterminated quote");
        // Trailing whitespace is only an error on the last line, after an unquoted matcher.
        assert_eq!(
            err("genre:a and genre:b\t"),
            "genre:a and genre:b\t|19|Trailing whitespace found"
        );
        assert_eq!(
            err("genre:a and genre:b \n"),
            "genre:a and genre:b |19|Trailing whitespace found"
        );
        assert_eq!(parse("genre:a \nand genre:b\n"), parse("genre:a and genre:b"));
        assert_eq!(parse("(genre:a and genre:b) "), parse("genre:a and genre:b"));

        // In a matcher that spans multiple lines, the line with the error is displayed.
        assert_eq!(
            err("genre:a and\n\n"),
            "genre:a and|11|Expected a matcher, found end of string"
        );
        assert_eq!(
            err("genre:a\nand (label:b\nor label:c\n"),
            "and (label:b|4|Unclosed parenthesis"
        );
        assert_eq!(
            err("genre:a and\n  genres:b or\nlabel:c"),
            "  genres:b or|2|Invalid tag"
        );
        assert_eq!(
            err("genre:a and\r\n\"genre:Dream Pop\":z\r\nor label:c"),
            "\"genre:Dream Pop\":z|18|Unrecognized flag"
        );
        let e = Matcher::parse("genre:a and\n(label:b or\nlabel:c label:d)\n", "matcher").unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "Failed to parse matcher, invalid syntax:\n\n    label:c label:d)\n            ^\n            {MISSING_OPERATOR}\n"
            )
        );
    }

    #[test]
    fn test_rule_parse_matcher_expression_action_defaults() {
        let rule = |matcher: &str, actions: &[&str], ignore: &[&str]| {
            let strings = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
            Rule::parse(matcher, &strings(actions), &strings(ignore))
        };
        // A lone matcher is still the default of the actions, even in parentheses.
        assert_eq!(
            rule("(genre:a)", &["replace:b"], &[]).unwrap().to_string(),
            "matcher=genre:a action=genre:a/replace:b"
        );
        // An expression has no single matcher to default to, so its actions name their tags.
        let parsed = rule("genre:a or label:b", &["genre/replace:c"], &["not genre:d"]).unwrap();
        assert_eq!(
            parsed.to_string(),
            "matcher='genre:a or label:b' action=genre/replace:c"
        );
        assert_eq!(parsed.ignore, [not(m([Tag::Genre], "d"))]);
        let e = rule("genre:a or label:b", &["replace:c"], &[]).unwrap_err();
        assert_eq!(
            e.to_string(),
            "Failed to parse action 1, invalid syntax:\n\n    replace:c\n    ^\n    Tags/pattern section not found. \
             Must specify tags to modify, since the matcher combines multiple matchers and has no single set of tags \
             to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where \
             `:{pattern}` is optional)\n"
        );
        let e = rule("genre:a or label:b", &["matched:^x/replace:c"], &[]).unwrap_err();
        assert!(e.to_string().contains("Cannot use `matched` in this context"), "{e}");
    }

    const INVALID_ACTION_TAG: &str = "Invalid tag: must be one of {tracktitle, trackartist, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, discnumber, releasetitle, releaseartist, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, recordingdate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating, artist}. The next character after a tag must be ':' or ','.";
    const INVALID_ACTION_KIND: &str = "Invalid action kind: must be one of {replace, sed, split, add, delete, copy}.";

    fn pattern(needle: &str) -> Pattern {
        Pattern {
            needle: needle.to_string(),
            strict_start: false,
            strict_end: false,
            case_insensitive: false,
        }
    }

    fn replace(replacement: &str) -> ActionBehavior {
        ActionBehavior::Replace(ReplaceAction {
            replacement: replacement.to_string(),
        })
    }

    fn sed(src: &str, dst: &str) -> SedAction {
        SedAction {
            src: SedPattern::compile(src).unwrap(),
            dst: dst.to_string(),
        }
    }

    /// Assert that the action fails to parse, with the caret under the character at `index` of the
    /// action and the feedback under the caret.
    #[track_caller]
    fn assert_action_error(raw: &str, matcher: Option<&MatcherExpression>, index: usize, feedback: &str) {
        let Err(InvalidRuleError::Syntax(e)) = Action::parse(raw, Some(1), matcher) else {
            panic!("expected a syntax error for {raw}");
        };
        let indent = " ".repeat(index);
        assert_eq!(
            e.to_string(),
            format!("Failed to parse action 1, invalid syntax:\n\n    {raw}\n    {indent}^\n    {indent}{feedback}\n")
        );
    }

    #[test]
    fn test_rule_parse_action() {
        let title_haha = m([Tag::TrackTitle], "haha");
        let genre_haha = m([Tag::Genre], "haha");
        let action = |raw: &str, matcher: Option<&MatcherExpression>| {
            Action::parse(raw, None, matcher).unwrap_or_else(|e| panic!("{raw}: {e}"))
        };
        let expected = |tags: &[Tag], behavior: ActionBehavior, pattern: Option<Pattern>| Action {
            tags: tags.to_vec(),
            behavior,
            pattern,
        };

        assert_eq!(
            action("replace:lalala", Some(&title_haha)),
            expected(&[Tag::TrackTitle], replace("lalala"), Some(pattern("haha")))
        );
        assert_eq!(
            action("genre/replace:lalala", None),
            expected(&[Tag::Genre], replace("lalala"), None)
        );
        assert_eq!(
            action("tracknumber,genre/replace:lalala", None),
            expected(&[Tag::TrackNumber, Tag::Genre], replace("lalala"), None)
        );
        assert_eq!(
            action("genre:lala/replace:lalala", None),
            expected(&[Tag::Genre], replace("lalala"), Some(pattern("lala")))
        );
        assert_eq!(
            action("genre:lala:i/replace:lalala", None),
            expected(
                &[Tag::Genre],
                replace("lalala"),
                Some(Pattern {
                    case_insensitive: true,
                    ..pattern("lala")
                })
            )
        );
        // `matched` stands for the tags of the matcher, with a pattern of the action's own.
        assert_eq!(
            action("matched:^x/replace:lalala", Some(&title_haha)),
            expected(
                &[Tag::TrackTitle],
                replace("lalala"),
                Some(Pattern {
                    strict_start: true,
                    ..pattern("x")
                })
            )
        );
        // Case insensitivity is inherited from the matcher.
        let insensitive = MatcherExpression::Matcher(Matcher::new([Tag::TrackTitle], Pattern::new("haha", true)));
        assert_eq!(
            action("replace:lalala", Some(&insensitive)),
            expected(
                &[Tag::TrackTitle],
                replace("lalala"),
                Some(Pattern {
                    case_insensitive: true,
                    ..pattern("haha")
                })
            )
        );
        // The action excludes the immutable *total tags.
        let numbers = m(
            [Tag::TrackNumber, Tag::TrackTotal, Tag::DiscNumber, Tag::DiscTotal],
            "1",
        );
        assert_eq!(
            action("replace:5", Some(&numbers)),
            expected(&[Tag::TrackNumber, Tag::DiscNumber], replace("5"), Some(pattern("1")))
        );

        assert_eq!(
            action("sed:lalala:hahaha", Some(&genre_haha)),
            expected(
                &[Tag::Genre],
                ActionBehavior::Sed(sed("lalala", "hahaha")),
                Some(pattern("haha"))
            )
        );
        assert_eq!(
            action("split:::", Some(&genre_haha)),
            expected(
                &[Tag::Genre],
                ActionBehavior::Split(SplitAction {
                    delimiter: ":".to_string()
                }),
                Some(pattern("haha"))
            )
        );
        assert_eq!(
            action("add:cute", Some(&genre_haha)),
            expected(
                &[Tag::Genre],
                ActionBehavior::Add(AddAction {
                    value: "cute".to_string()
                }),
                Some(pattern("haha"))
            )
        );
        assert_eq!(
            action("delete:", Some(&genre_haha)),
            expected(&[Tag::Genre], ActionBehavior::Delete, Some(pattern("haha")))
        );

        // Copy action: source only.
        let copy = |source, sed| ActionBehavior::Copy(CopyAction { source, sed });
        assert_eq!(
            action("edition/copy:releasetitle", None),
            expected(&[Tag::Edition], copy(Tag::ReleaseTitle, None), None)
        );
        // Copy action: source with sed transform.
        assert_eq!(
            action("genre/copy:label:sed:lala:haha", None),
            expected(&[Tag::Genre], copy(Tag::Label, Some(sed("lala", "haha"))), None)
        );
        // Copy action: inherits the matched tags and pattern.
        assert_eq!(
            action("copy:releasetitle", Some(&m([Tag::Edition], "haha"))),
            expected(&[Tag::Edition], copy(Tag::ReleaseTitle, None), Some(pattern("haha")))
        );
        // Copy action: source may be a non-modifiable tag, since we only read it.
        assert_eq!(
            action("edition/copy:tracktotal", None),
            expected(&[Tag::Edition], copy(Tag::TrackTotal, None), None)
        );

        let g = Some(&genre_haha);
        assert_action_error("tracktitle:hello/:delete", None, 17, INVALID_ACTION_KIND);
        assert_action_error("haha/delete", None, 0, INVALID_ACTION_TAG);
        assert_action_error("tracktitler/delete", None, 0, INVALID_ACTION_TAG);
        assert_action_error(
            "tracktitle:haha:delete",
            g,
            0,
            &format!(
                "{INVALID_ACTION_KIND} If this is pointing at your pattern, you forgot to put a `/` between the matcher section and the action section."
            ),
        );
        assert_action_error(
            "tracktitle:haha:sed/hi:bye",
            None,
            16,
            "Unrecognized flag: Either you forgot a colon here (to end the matcher), or this is an invalid matcher flag. The only supported flag is `i` (case insensitive).",
        );
        assert_action_error("hahaha", g, 0, INVALID_ACTION_KIND);
        assert_action_error(
            "replace",
            g,
            7,
            "Replacement not found: must specify a non-empty replacement. Use the delete action to remove a value.",
        );
        assert_action_error(
            "replace:haha:",
            g,
            12,
            "Found another section after the replacement, but the replacement must be the last section. Perhaps you meant to escape this colon?",
        );
        assert_action_error(
            "sed",
            g,
            3,
            "Empty sed pattern found: must specify a non-empty pattern. Example: sed:pattern:replacement",
        );
        assert_action_error(
            "sed:hihi",
            g,
            8,
            "Sed replacement not found: must specify a sed replacement section. Example: sed:hihi:replacement.",
        );
        // The reason that a regex is invalid is worded by the regex engine.
        let Err(InvalidRuleError::Syntax(e)) = Action::parse("sed:invalid[", Some(1), g) else {
            panic!("expected a syntax error");
        };
        assert_eq!(
            (e.rule_name.as_str(), e.rule.as_str(), e.index),
            ("action 1", "sed:invalid[", 4)
        );
        assert!(
            e.feedback
                .starts_with("Failed to compile the sed pattern regex: invalid pattern: "),
            "{}",
            e.feedback
        );
        assert_action_error(
            "sed:hihi:byebye:",
            g,
            15,
            "Found another section after the sed replacement, but the sed replacement must be the last section. Perhaps you meant to escape this colon?",
        );
        const NO_DELIMITER: &str = "Delimiter not found: must specify a non-empty delimiter to split on.";
        assert_action_error("split", g, 5, NO_DELIMITER);
        assert_action_error(
            "split:hi:",
            g,
            8,
            "Found another section after the delimiter, but the delimiter must be the last section. Perhaps you meant to escape this colon?",
        );
        assert_action_error("split:", g, 6, NO_DELIMITER);
        const NO_VALUE: &str = "Value not found: must specify a non-empty value to add.";
        assert_action_error("add", g, 3, NO_VALUE);
        assert_action_error(
            "add:hi:",
            g,
            6,
            "Found another section after the value, but the value must be the last section. Perhaps you meant to escape this colon?",
        );
        assert_action_error("add:", g, 4, NO_VALUE);
        assert_action_error(
            "delete:h",
            g,
            7,
            "Found another section after the action kind, but the delete action has no parameters. Please remove this section.",
        );
        assert_action_error(
            "delete",
            None,
            0,
            "Tags/pattern section not found. Must specify tags to modify, since there is no matcher to default to. Make sure you are formatting your action like {tags}:{pattern}/{kind}:{args} (where `:{pattern}` is optional)",
        );
        assert_action_error(
            "genre/copy",
            None,
            10,
            "Source tag not found: must specify a tag to copy from. Example: copy:tracktitle",
        );
        assert_action_error(
            "genre/copy:bogus",
            None,
            16,
            "Invalid source tag: must be one of {tracktitle, trackartist[main], trackartist[guest], trackartist[remixer], trackartist[producer], trackartist[composer], trackartist[conductor], trackartist[djmixer], tracknumber, tracktotal, discnumber, disctotal, releasetitle, releaseartist[main], releaseartist[guest], releaseartist[remixer], releaseartist[producer], releaseartist[composer], releaseartist[conductor], releaseartist[djmixer], releasetype, releasedate, originaldate, compositiondate, recordingdate, edition, catalognumber, media, genre, secondarygenre, descriptor, label, new, favorite, rating}.",
        );
        assert_action_error(
            "genre/copy:label:foo",
            None,
            17,
            "Unsupported transform: the only transform supported after the source tag is `sed`. Example: copy:tracktitle:sed:pattern:replacement",
        );
        assert_action_error(
            "genre/copy:label:sed:foo",
            None,
            24,
            "Sed replacement not found: must specify a sed replacement section. Example: genre/copy:label:sed:foo:replacement.",
        );
        assert_action_error(
            "tracktotal/replace:1",
            None,
            0,
            "Invalid tag: tracktotal is not modifiable.",
        );
        assert_action_error(
            "disctotal/replace:1",
            None,
            0,
            "Invalid tag: disctotal is not modifiable.",
        );
    }

    fn rule(matcher: &str, actions: &[&str]) -> Result<Rule> {
        let actions: Vec<String> = actions.iter().map(|x| x.to_string()).collect();
        Rule::parse(matcher, &actions, &[])
    }

    #[test]
    fn test_rule_parsing_end_to_end() {
        let printed = |matcher: &str, action: &str| rule(matcher, &[action]).unwrap().to_string();
        // An action without tags prints with the matcher that it defaulted to.
        assert_eq!(
            printed("tracktitle:Track", "delete"),
            "matcher=tracktitle:Track action=tracktitle:Track/delete"
        );
        // Escaped anchors are printed back escaped, and quoted for the shell.
        for matcher in [r"tracktitle:\^Track", r"tracktitle:Track\$", r"tracktitle:\^Track\$"] {
            assert_eq!(
                printed(matcher, "delete"),
                format!("matcher='{matcher}' action='{matcher}/delete'")
            );
        }
        // An action with tags prints as it was written.
        for (matcher, action) in [
            ("tracktitle:Track", "genre:lala/replace:lalala"),
            ("tracktitle,genre,trackartist:Track", "tracktitle,genre,artist/delete"),
            ("tracktitle:Track", "edition/copy:releasetitle"),
            ("tracktitle:Track", "genre/copy:label:sed:lala:haha"),
            ("tracktitle:Track", "genre/copy:label:sed:l//a:h::a"),
        ] {
            assert_eq!(printed(matcher, action), format!("matcher={matcher} action={action}"));
        }
    }

    #[test]
    fn test_rule_parsing_validation() {
        let error = |matcher: &str, actions: &[&str]| rule(matcher, actions).unwrap_err().to_string();

        // A multi-value action cannot act on a single-valued tag, wherever the tag comes from.
        for (matcher, actions) in [
            ("tracktitle:h", &["split:x"][..]),
            ("genre:h", &["tracktitle/split:x"]),
            ("genre:h", &["split:y", "tracktitle/split:x"]),
        ] {
            assert_eq!(
                error(matcher, actions),
                "Single valued tags tracktitle cannot be modified by multi-value action split"
            );
        }

        // A multi-valued source cannot be copied into a single-valued destination.
        assert_eq!(
            error("edition:h", &["copy:genre"]),
            "Cannot copy multi-valued source tag genre into single-valued tag(s) edition"
        );
        assert_eq!(
            error("genre:h", &["edition/copy:label"]),
            "Cannot copy multi-valued source tag label into single-valued tag(s) edition"
        );
        // A single-valued source may be copied into a multi-valued destination.
        rule("genre:h", &["copy:releasetitle"]).unwrap();

        // Collages and playlists can be matched on, but not acted on.
        assert_eq!(parse("collage,playlist:x"), m([Tag::Collage, Tag::Playlist], "x"));
        assert!(error("genre:x", &["collage/replace:y"]).contains("Invalid tag: collage is not modifiable"));
        assert!(error("genre:x", &["genre/copy:playlist"]).contains("Invalid source tag"));
        for action in ["replace:y", "matched:/replace:y"] {
            let e = error("collage,playlist:x", &[action]);
            assert!(
                e.contains("No tags to modify: collage, playlist can only be matched on"),
                "{e}"
            );
        }
    }

    #[test]
    fn test_rule_parsing_defaults() {
        let needle = |action: &str| {
            let rule = rule("tracktitle:Track", &[action]).unwrap();
            rule.actions[0].pattern.clone().unwrap().needle
        };
        assert_eq!(needle("replace:hi"), "Track");
        assert_eq!(needle("tracktitle/replace:hi"), "Track");
        assert_eq!(needle("tracktitle:Lack/replace:hi"), "Lack");
    }

    /// A doubled delimiter is an escaped delimiter, which is part of the section that it is in.
    #[test]
    fn test_parser_escapes() {
        let needle = |raw: &str| parse(raw).as_matcher().unwrap().pattern.needle.clone();
        assert_eq!(needle("tracktitle:hello"), "hello");
        assert_eq!(needle("tracktitle:hello:i"), "hello");
        assert_eq!(needle("tracktitle:h::lo:i"), "h:lo");
        assert_eq!(needle("tracktitle:h:://lo:i"), "h:/lo");

        let action_needle = |raw: &str| Action::parse(raw, None, None).unwrap().pattern.unwrap().needle;
        assert_eq!(action_needle("tracktitle:h::lo/replace:hi"), "h:lo");
        assert_eq!(action_needle("tracktitle:h:://lo/replace:hi"), "h:/lo");
    }
}
