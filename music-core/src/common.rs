//! The common module is our ugly grab bag of common toys. Though a fully generalized common module is
//! _typically_ a bad idea, we have few enough things in it that it's OK for now.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::hash::Hash;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::{UnicodeNormalization, is_nfc};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Normalize to NFC. Unicode can encode the same text in multiple ways: "é" is one codepoint in NFC
/// and an "e" plus a combining accent in NFD. They look identical but compare unequal, so normalize
/// all text that is compared against metadata.
///
/// Text that is already normalized is returned without a copy.
pub fn normalize_unicode(x: &str) -> Cow<'_, str> {
    if is_nfc(x) {
        Cow::Borrowed(x)
    } else {
        Cow::Owned(x.nfc().collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Artist {
    pub name: String,
    pub alias: bool,
}

impl Artist {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            alias: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ArtistMapping {
    pub main: Vec<Artist>,
    pub guest: Vec<Artist>,
    pub remixer: Vec<Artist>,
    pub producer: Vec<Artist>,
    pub composer: Vec<Artist>,
    pub conductor: Vec<Artist>,
    pub djmixer: Vec<Artist>,
}

impl ArtistMapping {
    /// The artists of every role, without duplicates.
    pub fn all(&self) -> Vec<Artist> {
        uniq(
            self.items()
                .into_iter()
                .flat_map(|(_, artists)| artists.iter().cloned()),
        )
    }

    /// The roles and their artists, in the order that they are displayed and stored in.
    pub fn items(&self) -> [(&'static str, &[Artist]); 7] {
        [
            ("main", &self.main),
            ("guest", &self.guest),
            ("remixer", &self.remixer),
            ("producer", &self.producer),
            ("composer", &self.composer),
            ("conductor", &self.conductor),
            ("djmixer", &self.djmixer),
        ]
    }
}

/// Remove the duplicates, keeping the first occurrence of each value.
pub fn uniq<T: Clone + Eq + Hash>(xs: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    xs.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

/// Whether Python considers the character to be whitespace (`str.isspace`), which is what `\s`
/// matches and what `str.strip` strips. This is Unicode whitespace and the four ASCII separator
/// control characters. Tags, templates, and the files that users edit were always processed with this
/// definition, so we keep it.
pub fn is_whitespace(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Strip the leading and trailing whitespace, as defined by `is_whitespace`.
pub fn strip(x: &str) -> &str {
    x.trim_matches(is_whitespace)
}

// The characters that Python escapes in the repr of a string: everything that `str.isprintable`
// rejects, which is the control, format, surrogate, private use, and unassigned characters, and the
// separators other than the ASCII space.
static UNPRINTABLE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Zs}--\x20]$").unwrap());

/// Quote a string the way that Python's `repr` does. Error messages and rendered templates show
/// values in this format, and they keep doing so.
pub fn repr_str(x: &str) -> String {
    // Python prefers single quotes, and only switches if that avoids escaping.
    let quote = if x.contains('\'') && !x.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut repr = String::with_capacity(x.len() + 2);
    repr.push(quote);
    for c in x.chars() {
        match c {
            '\\' => repr.push_str("\\\\"),
            '\n' => repr.push_str("\\n"),
            '\r' => repr.push_str("\\r"),
            '\t' => repr.push_str("\\t"),
            c if c == quote => {
                repr.push('\\');
                repr.push(c);
            }
            ' '..='~' => repr.push(c),
            c if c.is_ascii() || UNPRINTABLE_REGEX.is_match(c.encode_utf8(&mut [0; 4])) => match c as u32 {
                n @ ..=0xff => repr.push_str(&format!("\\x{n:02x}")),
                n @ ..=0xffff => repr.push_str(&format!("\\u{n:04x}")),
                n => repr.push_str(&format!("\\U{n:08x}")),
            },
            c => repr.push(c),
        }
    }
    repr.push(quote);
    repr
}

/// Format a float the way that Python's `repr` does: the shortest digits that round-trip, always
/// with a decimal point or an exponent.
pub fn repr_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    // Rust and Python both print the shortest digits that round-trip. They differ in when they
    // switch to an exponent and in how they write it.
    let scientific = format!("{x:e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("{:e} always has an exponent");
    let exponent: i32 = exponent.parse().expect("{:e} always has an integer exponent");
    if (-4..16).contains(&exponent) {
        let positional = format!("{x}");
        return if positional.contains('.') {
            positional
        } else {
            positional + ".0"
        };
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.abs())
}

static DECIMAL_DIGIT_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{Nd}$").unwrap());

/// The value of a decimal digit of any script, such as `٣` (Arabic-Indic) or `３` (fullwidth).
pub fn decimal_digit_value(c: char) -> Option<u32> {
    if c.is_ascii() {
        return c.to_digit(10);
    }
    let is_decimal_digit = |c: char| DECIMAL_DIGIT_REGEX.is_match(c.encode_utf8(&mut [0; 4]));
    if !is_decimal_digit(c) {
        return None;
    }
    // Unicode encodes the digits of a script as ten consecutive code points, from zero to nine. A
    // run of digits can be several scripts long, so count from the start of the run.
    let mut start = c as u32;
    while char::from_u32(start - 1).is_some_and(is_decimal_digit) {
        start -= 1;
    }
    Some((c as u32 - start) % 10)
}

/// Parse an integer the way that Python's `int` parses a string, which is how the values of numeric
/// tags and of options have always been read: surrounded by whitespace, signed, in the digits of any
/// script, and with single underscores between the digits.
///
/// Returns None if the string is not an integer, or if the integer does not fit into an i64.
pub fn parse_int(x: &str) -> Option<i64> {
    let x = strip(x);
    let (negative, digits) = match x.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, x.strip_prefix('+').unwrap_or(x)),
    };
    let mut value: i64 = 0;
    // An underscore must have a digit on both sides.
    let mut after_digit = false;
    for c in digits.chars() {
        if c == '_' {
            if !after_digit {
                return None;
            }
            after_digit = false;
            continue;
        }
        let digit = i64::from(decimal_digit_value(c)?);
        // Accumulate negatively so that i64::MIN parses.
        value = value.checked_mul(10)?;
        value = if negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
        after_digit = true;
    }
    after_digit.then_some(value)
}

/// Whether a file (e.g. cover art) belongs to the collage/playlist file at source_path, meaning that
/// they have the same stem after Unicode normalization. If another collage/playlist file has the
/// exact stem of the file, then the file belongs to that one instead.
pub fn is_adjacent_file(f: &Path, source_path: &Path) -> bool {
    let stem = |p: &Path| {
        p.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if normalize_unicode(&stem(f)) != normalize_unicode(&stem(source_path)) {
        return false;
    }
    let owner = f.with_extension(source_path.extension().unwrap_or_default());
    // Whether the owner is missing, or is the same file as source_path.
    match (fs::metadata(&owner), fs::metadata(source_path)) {
        (Err(_), _) => true,
        (Ok(owner), Ok(source_path)) => owner.dev() == source_path.dev() && owner.ino() == source_path.ino(),
        (Ok(_), Err(_)) => false,
    }
}

// The datafiles, collages, and playlists are TOML files that users also edit by hand. They were
// always written in the layout of Python's `tomli_w`, which we keep so that a cache update does not
// reformat the files of an existing library.

const TOML_MAX_LINE_LENGTH: usize = 100;
const TOML_INDENT: &str = "    ";

/// Serialize a table to TOML.
pub fn toml_dumps(table: &toml::Table) -> String {
    let mut out = String::new();
    toml_write_table(&mut out, table, "", false);
    out
}

fn toml_write_table(out: &mut String, table: &toml::Table, name: &str, inside_aot: bool) {
    let mut literals: Vec<(&String, &toml::Value)> = Vec::new();
    // (key, table, whether the table is an element of an array of tables)
    let mut tables: Vec<(&String, &toml::Table, bool)> = Vec::new();
    for (k, v) in table {
        match v {
            toml::Value::Table(t) => tables.push((k, t, false)),
            // An array of tables is written inline if every table fits on a line.
            toml::Value::Array(xs) if toml_is_array_of_tables(xs) && !xs.iter().all(toml_is_suitable_inline_table) => {
                tables.extend(xs.iter().filter_map(toml::Value::as_table).map(|t| (k, t, true)));
            }
            _ => literals.push((k, v)),
        }
    }

    let mut written = false;
    if inside_aot || (!name.is_empty() && (!literals.is_empty() || tables.is_empty())) {
        written = true;
        out.push_str(&if inside_aot {
            format!("[[{name}]]\n")
        } else {
            format!("[{name}]\n")
        });
    }
    for (k, v) in &literals {
        written = true;
        out.push_str(&format!("{} = {}\n", toml_format_key(k), toml_format_literal(v, 0)));
    }
    for (k, t, in_aot) in tables {
        if written {
            out.push('\n');
        }
        written = true;
        let key = toml_format_key(k);
        let display_name = if name.is_empty() { key } else { format!("{name}.{key}") };
        toml_write_table(out, t, &display_name, in_aot);
    }
}

fn toml_is_array_of_tables(xs: &[toml::Value]) -> bool {
    !xs.is_empty() && xs.iter().all(toml::Value::is_table)
}

fn toml_is_suitable_inline_table(x: &toml::Value) -> bool {
    let rendered = format!("{TOML_INDENT}{},", toml_format_literal(x, 0));
    rendered.chars().count() <= TOML_MAX_LINE_LENGTH && !rendered.contains('\n')
}

fn toml_format_literal(x: &toml::Value, nest_level: usize) -> String {
    match x {
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => repr_float(*f),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::String(s) => toml_format_string(s),
        toml::Value::Array(xs) if xs.is_empty() => "[]".to_owned(),
        toml::Value::Array(xs) => {
            let item_indent = TOML_INDENT.repeat(1 + nest_level);
            let items: Vec<String> = xs
                .iter()
                .map(|item| format!("{item_indent}{}", toml_format_literal(item, nest_level + 1)))
                .collect();
            format!("[\n{},\n{}]", items.join(",\n"), TOML_INDENT.repeat(nest_level))
        }
        toml::Value::Table(t) if t.is_empty() => "{}".to_owned(),
        toml::Value::Table(t) => {
            let items: Vec<String> = t
                .iter()
                .map(|(k, v)| format!("{} = {}", toml_format_key(k), toml_format_literal(v, 0)))
                .collect();
            format!("{{ {} }}", items.join(", "))
        }
    }
}

fn toml_format_key(key: &str) -> String {
    let bare = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if bare { key.to_owned() } else { toml_format_string(key) }
}

fn toml_format_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push(c),
            c if c.is_ascii_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_matches_python_package() {
        assert_eq!(VERSION, include_str!("../../music-py/music/.version").trim());
    }

    #[test]
    fn test_normalize_unicode_composes() {
        // Latin: e + combining acute.
        assert_eq!(normalize_unicode("Pre\u{301}ludes"), "Préludes");
        // Several combining marks on one base are reordered canonically and then composed.
        assert_eq!(normalize_unicode("a\u{323}\u{302}"), "\u{1ead}");
        assert_eq!(normalize_unicode("a\u{302}\u{323}"), "\u{1ead}");
        // Hangul: conjoining jamo compose algorithmically into a syllable.
        assert_eq!(normalize_unicode("\u{1112}\u{1161}\u{11ab}"), "한");
        // Kana: base + combining voiced sound mark.
        assert_eq!(normalize_unicode("\u{30ab}\u{3099}"), "ガ");
        // Singletons decompose and do not recompose: the Angstrom sign becomes A with ring.
        assert_eq!(normalize_unicode("\u{212b}"), "\u{c5}");
        // Composition exclusions stay decomposed.
        assert_eq!(normalize_unicode("\u{958}"), "\u{915}\u{93c}");
    }

    #[test]
    fn test_normalize_unicode_is_canonical_not_compatibility() {
        // NFC must not fold compatibility characters, unlike NFKC.
        for x in ["ﬁ", "①", "Ｆｕｌｌｗｉｄｔｈ", "™", "x²"] {
            assert_eq!(normalize_unicode(x), x);
        }
    }

    #[test]
    fn test_normalize_unicode_borrows_normalized_text() {
        for x in ["", "ascii", "Préludes", "한국어", "ガ", "🎵", "a\u{0}b"] {
            assert!(matches!(normalize_unicode(x), Cow::Borrowed(_)), "{x:?} was copied");
            assert_eq!(normalize_unicode(x), x);
        }
        assert!(matches!(normalize_unicode("e\u{301}"), Cow::Owned(_)));
    }

    #[test]
    fn test_normalize_unicode_is_idempotent() {
        for x in [
            "e\u{301}",
            "a\u{302}\u{323}",
            "\u{1112}\u{1161}\u{11ab}",
            "\u{212b}",
            "\u{958}",
            "\u{301}",
        ] {
            let once = normalize_unicode(x).into_owned();
            assert_eq!(normalize_unicode(&once), once);
        }
    }

    #[test]
    fn test_artist_mapping_all() {
        let a = |name: &str| Artist::new(name);
        let alias = Artist {
            name: "A".to_owned(),
            alias: true,
        };
        let mapping = ArtistMapping {
            main: vec![a("A"), a("B")],
            guest: vec![a("B"), a("C"), alias.clone()],
            djmixer: vec![a("A"), a("D")],
            ..Default::default()
        };
        // Deduplicated in role order. An alias is a different artist than the name it aliases.
        assert_eq!(mapping.all(), vec![a("A"), a("B"), a("C"), alias, a("D")]);
        assert_eq!(ArtistMapping::default().all(), vec![]);
    }

    #[test]
    fn test_artist_mapping_items() {
        let mapping = ArtistMapping {
            conductor: vec![Artist::new("C")],
            ..Default::default()
        };
        let roles: Vec<_> = mapping
            .items()
            .iter()
            .map(|(role, artists)| (*role, artists.len()))
            .collect();
        assert_eq!(
            roles,
            vec![
                ("main", 0),
                ("guest", 0),
                ("remixer", 0),
                ("producer", 0),
                ("composer", 0),
                ("conductor", 1),
                ("djmixer", 0)
            ]
        );
    }

    #[test]
    fn test_uniq() {
        assert_eq!(uniq([3, 1, 3, 2, 1]), vec![3, 1, 2]);
        assert_eq!(uniq(Vec::<i32>::new()), Vec::<i32>::new());
    }

    #[test]
    fn test_is_whitespace() {
        for c in " \t\n\r\x0b\x0c\x1c\x1d\x1e\x1f\u{85}\u{a0}\u{1680}\u{2000}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
            .chars()
        {
            assert!(is_whitespace(c), "{c:?} is whitespace");
        }
        // Zero-width characters and the other control characters are not whitespace.
        for c in "a0_\0\x1b\x7f\u{200b}\u{200d}\u{2060}\u{feff}".chars() {
            assert!(!is_whitespace(c), "{c:?} is not whitespace");
        }
        assert_eq!(strip("\x1f\u{3000} a b \n\x1c"), "a b");
        assert_eq!(strip(" \t"), "");
    }

    #[test]
    fn test_decimal_digit_value() {
        for (digits, name) in [
            ("0123456789", "ASCII"),
            ("٠١٢٣٤٥٦٧٨٩", "Arabic-Indic"),
            ("०१२३४५६७८९", "Devanagari"),
            ("０１２３４５６７８９", "fullwidth"),
            // The mathematical digits are five scripts in one run of fifty code points.
            ("𝟎𝟏𝟐𝟑𝟒𝟓𝟔𝟕𝟖𝟗", "mathematical bold"),
            ("𝟘𝟙𝟚𝟛𝟜𝟝𝟞𝟟𝟠𝟡", "mathematical double-struck"),
            ("𝟶𝟷𝟸𝟹𝟺𝟻𝟼𝟽𝟾𝟿", "mathematical monospace"),
        ] {
            let values: Vec<_> = digits.chars().map(decimal_digit_value).collect();
            assert_eq!(values, (0..10).map(Some).collect::<Vec<_>>(), "{name}");
        }
        // Numeric characters that are not decimal digits.
        for c in "²½Ⅷ一①a ".chars() {
            assert_eq!(decimal_digit_value(c), None, "{c:?}");
        }
    }

    #[test]
    fn test_parse_int() {
        for (x, expected) in [
            ("0", 0),
            ("2021", 2021),
            ("0007", 7),
            ("+12", 12),
            ("-12", -12),
            ("-0", 0),
            (" 12\n", 12),
            ("\x1f12\u{3000}", 12),
            ("1_000", 1000),
            ("1_0_0", 100),
            ("２０２１", 2021),
            ("٢٠٢١", 2021),
            ("2０2１", 2021),
            ("9223372036854775807", i64::MAX),
            ("-9223372036854775808", i64::MIN),
        ] {
            assert_eq!(parse_int(x), Some(expected), "{x:?}");
        }
        for x in [
            "",
            " ",
            "+",
            "-",
            "+-1",
            "--1",
            "- 1",
            "1 2",
            "_1",
            "1_",
            "1__0",
            "-_1",
            "1.0",
            "1e3",
            "0x10",
            "A1",
            "²",
            "2021-01-01",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            assert_eq!(parse_int(x), None, "{x:?}");
        }
    }

    #[test]
    fn test_repr_str() {
        for (x, expected) in [
            ("", "''"),
            ("abc", "'abc'"),
            ("it's", "\"it's\""),
            ("say \"hi\"", "'say \"hi\"'"),
            ("it's \"both\"", "'it\\'s \"both\"'"),
            ("a\\b", "'a\\\\b'"),
            ("a\nb\rc\td", "'a\\nb\\rc\\td'"),
            ("\0\x1b\x7f", "'\\x00\\x1b\\x7f'"),
            // Printable non-ASCII characters are kept.
            ("Préludes 花樣年華 🎵", "'Préludes 花樣年華 🎵'"),
            // Unprintable ones are escaped: C1 controls, separators, format and private use
            // characters, and unassigned code points.
            ("\u{85}\u{a0}\u{ad}", "'\\x85\\xa0\\xad'"),
            ("\u{2028}\u{200b}\u{3000}\u{feff}", "'\\u2028\\u200b\\u3000\\ufeff'"),
            ("\u{e000}\u{378}", "'\\ue000\\u0378'"),
            ("\u{e0001}\u{10ffff}", "'\\U000e0001\\U0010ffff'"),
        ] {
            assert_eq!(repr_str(x), expected, "{x:?}");
        }
    }

    #[test]
    fn test_repr_float() {
        for (x, expected) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (1.0 / 3.0, "0.3333333333333333"),
            (123456789.125, "123456789.125"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e300, "1.5e+300"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.25e-7, "1.25e-07"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"),
        ] {
            assert_eq!(repr_float(x), expected);
        }
    }
}
