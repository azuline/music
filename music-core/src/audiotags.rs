//! The audiotags module abstracts over tag reading and writing for five different audio formats,
//! exposing a single standard interface for all audio files.
//!
//! The audiotags module also handles Music-specific tagging semantics, such as multi-valued tags,
//! normalization, artist formatting, and enum validation.
//!
//! Only the date types are ported so far.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use crate::common::{parse_int, strip};

static DATE_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})").unwrap());
// The dash may also be an en dash, which is how a range of years is typeset.
static YEAR_RANGE_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{4})[\s\x1c-\x1f]*[-–][\s\x1c-\x1f]*(\d{4})$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MusicDate {
    pub year: i32,
    pub month: Option<u8>,
    pub day: Option<u8>,
}

impl MusicDate {
    pub fn new(year: i32, month: Option<u8>, day: Option<u8>) -> Self {
        Self { year, month, day }
    }

    pub fn from_year(year: i32) -> Self {
        Self::new(year, None, None)
    }

    /// Parse a year or a date. Returns None for a value that is neither.
    pub fn parse(value: &str) -> Option<MusicDate> {
        if let Some(year) = parse_int(value) {
            return i32::try_from(year).ok().map(MusicDate::from_year);
        }
        // There may be a time value after the date... allow that and other crap.
        let m = DATE_REGEX.captures(value)?;
        // The regex only matches digits, which always fit.
        let part = |i: usize| parse_int(&m[i]).expect("the regex only matches digits");
        Some(MusicDate::new(part(1) as i32, Some(part(2) as u8), Some(part(3) as u8)))
    }

    /// The order of dates: a year sorts before its months, and a month before its days.
    pub fn sort_key(&self) -> (i32, u8, u8) {
        (self.year, self.month.unwrap_or(0), self.day.unwrap_or(0))
    }
}

impl fmt::Display for MusicDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.month.is_none() && self.day.is_none() {
            return write!(f, "{:04}", self.year);
        }
        // A missing or zero month or day is written as the first one.
        let nonzero = |x: Option<u8>| x.filter(|x| *x != 0).unwrap_or(1);
        write!(
            f,
            "{:04}-{:02}-{:02}",
            self.year,
            nonzero(self.month),
            nonzero(self.day)
        )
    }
}

/// A span between two dates, for works that were composed over several years. The string format is
/// `YYYY-YYYY` if both dates are years, and otherwise the two dates separated by a slash, as in ISO
/// 8601 (`YYYY-MM-DD/YYYY-MM-DD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MusicDateRange {
    pub start: MusicDate,
    pub end: MusicDate,
}

impl MusicDateRange {
    /// Parse a tag that holds either a date or a date range. A range that starts and ends on the
    /// same date is that date. A range that ends before it starts is not a range.
    pub fn parse(value: &str) -> Option<MusicDateOrRange> {
        let (start, end) = if let Some(m) = YEAR_RANGE_REGEX.captures(strip(value)) {
            (MusicDate::parse(&m[1])?, MusicDate::parse(&m[2])?)
        } else if let Some((start, end)) = value.split_once('/') {
            (MusicDate::parse(strip(start))?, MusicDate::parse(strip(end))?)
        } else {
            return MusicDate::parse(value).map(MusicDateOrRange::Date);
        };
        if start == end {
            return Some(MusicDateOrRange::Date(start));
        }
        if start.sort_key() > end.sort_key() {
            return None;
        }
        Some(MusicDateOrRange::Range(MusicDateRange { start, end }))
    }
}

impl fmt::Display for MusicDateRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let is_year = |d: &MusicDate| d.month.is_none() && d.day.is_none();
        let separator = if is_year(&self.start) && is_year(&self.end) {
            "-"
        } else {
            "/"
        };
        write!(f, "{}{separator}{}", self.start, self.end)
    }
}

/// The value of a tag that holds either a date or a date range, which is the composition date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MusicDateOrRange {
    Date(MusicDate),
    Range(MusicDateRange),
}

impl MusicDateOrRange {
    /// The date, or the start date of the range. This is what a date range is sorted and grouped by.
    pub fn start(&self) -> MusicDate {
        match self {
            MusicDateOrRange::Date(date) => *date,
            MusicDateOrRange::Range(range) => range.start,
        }
    }
}

impl fmt::Display for MusicDateOrRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MusicDateOrRange::Date(date) => date.fmt(f),
            MusicDateOrRange::Range(range) => range.fmt(f),
        }
    }
}

impl From<MusicDate> for MusicDateOrRange {
    fn from(date: MusicDate) -> Self {
        MusicDateOrRange::Date(date)
    }
}

impl From<MusicDateRange> for MusicDateOrRange {
    fn from(range: MusicDateRange) -> Self {
        MusicDateOrRange::Range(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u8, day: u8) -> MusicDate {
        MusicDate::new(year, Some(month), Some(day))
    }

    #[test]
    fn test_music_date_parse() {
        let cases = [
            ("2021", Some(MusicDate::from_year(2021))),
            (" 2021\n", Some(MusicDate::from_year(2021))),
            ("+2021", Some(MusicDate::from_year(2021))),
            ("2_021", Some(MusicDate::from_year(2021))),
            ("90", Some(MusicDate::from_year(90))),
            ("-5", Some(MusicDate::from_year(-5))),
            // Digits of other scripts are digits.
            ("２０２１", Some(MusicDate::from_year(2021))),
            ("2021-07-08", Some(date(2021, 7, 8))),
            ("2021-07-08T12:34:56Z", Some(date(2021, 7, 8))),
            ("2021-07-08 and other crap", Some(date(2021, 7, 8))),
            // The values of the month and the day are not validated.
            ("2021-00-00", Some(date(2021, 0, 0))),
            ("2021-13-99", Some(date(2021, 13, 99))),
            ("", None),
            ("   ", None),
            ("hello", None),
            ("2021-07", None),
            ("2021-7-8", None),
            ("21-07-08", None),
            (" 2021-07-08", None),
            ("2021.5", None),
            ("2021/2022", None),
            // A year that does not fit in an i32 is not a date.
            ("99999999999", None),
        ];
        for (input, expected) in cases {
            assert_eq!(MusicDate::parse(input), expected, "parsing {input:?}");
        }
    }

    #[test]
    fn test_music_date_display() {
        let cases = [
            (MusicDate::from_year(2021), "2021"),
            (MusicDate::from_year(90), "0090"),
            (MusicDate::from_year(12345), "12345"),
            (date(2021, 7, 8), "2021-07-08"),
            // A missing or zero month or day is written as the first one.
            (MusicDate::new(2021, Some(7), None), "2021-07-01"),
            (MusicDate::new(2021, None, Some(8)), "2021-01-08"),
            (date(2021, 0, 0), "2021-01-01"),
        ];
        for (input, expected) in cases {
            assert_eq!(input.to_string(), expected, "formatting {input:?}");
        }
    }

    #[test]
    fn test_music_date_range_parse() {
        let range = |start, end| Some(MusicDateOrRange::Range(MusicDateRange { start, end }));
        let single = |date| Some(MusicDateOrRange::Date(date));
        let year = MusicDate::from_year;
        let cases = [
            // A single date is a date.
            ("1907", single(year(1907))),
            ("1907-05-06", single(date(1907, 5, 6))),
            // Ranges of years.
            ("1905-1912", range(year(1905), year(1912))),
            ("1905–1912", range(year(1905), year(1912))),
            (" 1905 - 1912 ", range(year(1905), year(1912))),
            ("1905/1912", range(year(1905), year(1912))),
            // Ranges of dates.
            ("1905-10-01/1912-03-04", range(date(1905, 10, 1), date(1912, 3, 4))),
            ("1905-10-01 / 1912", range(date(1905, 10, 1), year(1912))),
            ("1905/1912-03-04", range(year(1905), date(1912, 3, 4))),
            // A range within one year: a year sorts before its days.
            ("1905/1905-03-04", range(year(1905), date(1905, 3, 4))),
            // A range that starts and ends on the same date is that date.
            ("1905-1905", single(year(1905))),
            ("1905-10-01/1905-10-01", single(date(1905, 10, 1))),
            // A range that ends before it starts is not a range.
            ("1912-1905", None),
            ("1912-03-04/1905-10-01", None),
            ("1905-03-04/1905", None),
            // Neither side may be missing or invalid.
            ("1905-", None),
            ("-1912", single(year(-1912))),
            ("1905/", None),
            ("/1912", None),
            ("1905/hello", None),
            ("1905/1908/1912", None),
            ("190-1912", None),
            ("1905-10-01-1912-03-04", single(date(1905, 10, 1))),
            ("", None),
            ("hello", None),
        ];
        for (input, expected) in cases {
            assert_eq!(MusicDateRange::parse(input), expected, "parsing {input:?}");
        }
    }

    #[test]
    fn test_music_date_range_display_roundtrips() {
        for text in [
            "1905-1912",
            "1905-10-01/1912-03-04",
            "1905-10-01/1912",
            "1905/1912-03-04",
            "1907",
            "1907-05-06",
        ] {
            let parsed = MusicDateRange::parse(text).unwrap();
            assert_eq!(parsed.to_string(), text);
            assert_eq!(MusicDateRange::parse(&parsed.to_string()), Some(parsed));
        }
    }

    #[test]
    fn test_music_date_or_range_start() {
        let start = date(1905, 10, 1);
        let range = MusicDateRange {
            start,
            end: MusicDate::from_year(1912),
        };
        assert_eq!(MusicDateOrRange::from(range).start(), start);
        assert_eq!(MusicDateOrRange::from(start).start(), start);
    }
}
